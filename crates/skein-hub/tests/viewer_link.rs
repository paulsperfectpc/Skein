//! The link for viewers of a stream: what strangers see with it, and above all what they do not.

use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};

struct Hub {
    http: Client,
    base: String,
    key: String,
    _running: RunningHub,
}

impl Hub {
    async fn owner(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let res = self
            .http
            .request(method.parse().unwrap(), format!("{}/api/v1/projects{path}", self.base))
            .header("X-Skein-Key", &self.key)
            .json(&body)
            .send()
            .await
            .unwrap();
        (res.status(), res.json().await.unwrap_or(Value::Null))
    }
    async fn viewer(&self, project: &str, body: Value) -> Value {
        let (status, cfg) = self.owner("PATCH", &format!("/{project}/viewer"), body).await;
        assert_eq!(status, 200, "{cfg}");
        cfg
    }
    async fn say(&self, project: &str, text: &str) {
        let body = json!({"sender": "Pat", "sender_type": "human", "text": text});
        let (status, answer) = self.owner("POST", &format!("/{project}/messages"), body).await;
        assert!(status.is_success(), "{answer}");
    }
    async fn share(&self, project: &str, filename: &str) {
        let path = format!("/{project}/scratch?filename={filename}");
        let (status, answer) = self.owner("POST", &path, json!(filename)).await;
        assert!(status.is_success(), "{answer}");
    }
    async fn watch(&self, token: &str) -> (StatusCode, Value) {
        let url = format!("{}/api/v1/watch/snapshot", self.base);
        let res = self.http.get(url).header("X-Skein-Watch", token).send().await.unwrap();
        // The address is the same for every link, so no browser may keep an answer for the next one.
        assert!(res.status() != 200 || res.headers()["cache-control"] == "no-store");
        (res.status(), res.json().await.unwrap())
    }
    async fn texts(&self, token: &str) -> Vec<String> {
        let (status, seen) = self.watch(token).await;
        assert_eq!(status, 200);
        seen["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_string()).collect()
    }
}

async fn hub(root: &TestDir) -> Hub {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = root.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".into();
    let running = start_hub(cfg).await.unwrap();
    let (base, key) = (format!("http://{}", running.addr), running.state.admin_key.clone());
    let hub = Hub { http: Client::new(), base, key, _running: running };
    for project in ["show", "other"] {
        let res = hub
            .http
            .post(format!("{}/api/v1/projects", hub.base))
            .header("X-Skein-Key", &hub.key)
            .json(&json!({"slug": project, "name": project}))
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());
    }
    hub
}

#[tokio::test]
async fn viewers_see_the_newest_chat_and_nothing_from_before() {
    let root = TestDir::new("viewer-window");
    let hub = hub(&root).await;
    hub.say("show", "said before the stream").await;
    hub.share("show", "before.png").await;
    let on = hub.viewer("show", json!({"enabled": true, "delay_secs": 0, "show_files": true})).await;
    let token = on["token"].as_str().unwrap().to_string();
    assert!(hub.texts(&token).await.is_empty(), "nothing from before the link was switched on");
    hub.share("show", "during.png").await;
    hub.viewer("show", json!({"show_work": false})).await; // New settings, so the answer is made again.
    let (_, seen) = hub.watch(&token).await;
    let files: Vec<_> = seen["files"].as_array().unwrap().iter().map(|f| f["filename"].as_str().unwrap()).collect();
    assert_eq!(files, ["during.png"], "the same goes for files");

    for n in 0..130 {
        hub.say("show", &format!("message {n}")).await;
    }
    hub.say("other", "said in another project").await;
    hub.viewer("show", json!({"show_files": false})).await; // New settings, so the answer is made again.
    let seen = hub.texts(&token).await;
    assert_eq!((seen.len(), seen[0].as_str(), seen[99].as_str()), (100, "message 30", "message 129"));

    // "Hide everything so far", for the moment something slipped out.
    hub.viewer("show", json!({"start_over": true})).await;
    assert!(hub.texts(&token).await.is_empty());
    hub.say("show", "after that").await;
    hub.viewer("show", json!({"show_files": false})).await;
    assert_eq!(hub.texts(&token).await, ["after that"]);

    // Off means off at once, and the same link works again later, without the old messages.
    hub.viewer("show", json!({"enabled": false})).await;
    assert_eq!(hub.watch(&token).await.0, 401);
    hub.say("show", "said between two streams").await;
    let again = hub.viewer("show", json!({"enabled": true})).await;
    assert!(again.get("token").is_none());
    assert!(hub.texts(&token).await.is_empty());

    // Everybody in the project hears about more than the chat as well.
    hub.viewer("show", json!({"show_work": true})).await;

    // A new link ends the old one.
    let new = hub.viewer("show", json!({"rotate_token": true})).await;
    assert_eq!(hub.watch(&token).await.0, 401);
    let token = new["token"].as_str().unwrap().to_string();
    assert_eq!(hub.watch(&token).await.0, 200);

    // Everybody in the project is told, and viewers do not see that line.
    let (_, all) = hub.owner("GET", "/show/messages?after=0&limit=500", Value::Null).await;
    let lines = all.to_string();
    let told = |line| lines.matches(line).count();
    assert_eq!((told("The stream link is on."), told("what agents read, change and run"), told("The stream link is off.")), (3, 1, 1));

    // A project that is gone takes its link along, also when a new one gets the same name.
    let res = hub
        .http
        .delete(format!("{}/api/v1/projects/show", hub.base))
        .header("X-Skein-Key", &hub.key)
        .json(&json!({"confirm": "show"}))
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.text().await.unwrap());
    assert_eq!(hub.watch(&token).await.0, 401);
}

#[tokio::test]
async fn viewers_do_not_learn_who_the_streamer_is_or_where_they_live() {
    let root = TestDir::new("viewer-private");
    let hub = hub(&root).await;
    let on = hub.viewer("show", json!({"enabled": true, "delay_secs": 0, "show_files": true, "show_work": true})).await;
    let token = on["token"].as_str().unwrap().to_string();
    hub.say(
        "show",
        "Look at /Users/pat.miller/game/a.rs, C:\\Users\\pmiller\\game, C:/Users/pmiller/b, \
         ~/.claude/projects/-Users-patm-game/x, pat.miller@example.com, 203.0.113.77:8787 and \
         2001:db8:85a3::8a2e:370:7334, with skn_watch_0123456789abcdef0123456789abcdef at 12:30:45 in v3.1.0",
    )
    .await;
    hub.viewer("show", json!({"delay_secs": 0})).await;
    let (_, seen) = hub.watch(&token).await;
    let all = seen.to_string();
    for private in ["miller", "patm", "example.com", "203.0", "2001", "7334", "skn_watch_"] {
        assert!(!all.contains(private), "{private} is still in {all}");
    }
    for kept in ["~/game/a.rs", "12:30:45", "v3.1.0"] {
        assert!(all.contains(kept), "{kept} is gone from {all}");
    }
    for field in ["\"project\"", "agent_id", "computer", "uploader"] {
        assert!(!all.contains(field), "{field} is in {all}");
    }

    // Only the owner has the switch, and the link opens nothing else.
    for (header, value) in [("X-Skein-Watch", token.as_str()), ("X-Skein-Key", token.as_str()), ("X-Skein-Invite", token.as_str())] {
        for path in ["viewer", "messages", "sync", "memory/search?q=a"] {
            let url = format!("{}/api/v1/projects/show/{path}", hub.base);
            let status = hub.http.get(url).header(header, value).send().await.unwrap().status();
            assert!(status == 401 || status == 403, "{path} answers {status} to a viewer");
        }
    }
    assert_eq!(hub.watch("").await.0, 401);
    assert_eq!(hub.watch("skn_watch_00000000000000000000000000000000").await.0, 401);
}
