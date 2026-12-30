//! Who asked for an agent decides what it may do. The Hub notes that itself and never takes it from the message.

use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    test_dir::TestDir,
};
use skein_hub::{start_hub, RunningHub};

struct Caller {
    http: Client,
    base: String,
    header: (&'static str, String),
}

impl Caller {
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{}{path}", self.base))
            .header(self.header.0, &self.header.1)
            .header("Origin", &self.base);
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call("GET", path, Value::Null).await
    }
}

/// A strict Hub with the owner Alex, the project `garden`, and Robin who joined it with `scopes`.
struct World {
    hub: RunningHub,
    dir: TestDir,
    base: String,
    owner: Caller,
    robin: Caller,
    robin_id: String,
}

impl World {
    fn caller(&self, header: &'static str, value: &str) -> Caller {
        Caller { http: Client::new(), base: self.base.clone(), header: (header, value.to_string()) }
    }
}

fn all_scopes() -> Value {
    json!({"can_read_board": true, "can_post_board": true, "can_claim_tasks": true, "can_use_scratch": true,
        "can_view_skills": true, "can_view_git": true, "can_read_plans": true, "can_read_memory": true, "can_wake_runners": true})
}

async fn world(label: &str, max_uses: i64) -> World {
    let dir = TestDir::new(label);
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    let alex = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
    let owner = as_caller("Cookie", format!("skein_session={token}"));
    assert!(owner.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());

    let body = json!({"label": "Robin", "max_uses": max_uses, "scopes": all_scopes()});
    let (_, invite) = owner.call("POST", "/api/v1/projects/garden/invites", body).await;
    let link = invite["token"].as_str().unwrap();
    let nobody = as_caller("X-Test", "1".to_string());
    let body = json!({"token": link, "name": "Robin", "password": "friend-test-password"});
    let (status, joined) = nobody.call("POST", "/api/v1/invites/accept", body).await;
    assert_eq!(status, StatusCode::CREATED, "{joined}");
    let robin_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, token) = hub.state.db.create_web_session(&robin_id, "test", "127.0.0.1").unwrap();
    let robin = as_caller("Cookie", format!("skein_session={token}"));
    World { hub, dir, base, owner, robin, robin_id }
}


impl World {
    async fn computer(&self, person: &Caller, name: &str, fp: &str) -> (Caller, String) {
        let code = person.call("POST", "/api/v1/computers/code", Value::Null).await.1;
        let body = json!({"code": code["code"], "name": name, "device_fp": fp, "agents": ["claude"],
            "projects": [{"slug": "garden", "can_edit": true}]});
        let (status, c) = self.caller("X-Test", "1").call("POST", "/api/v1/computers/connect", body).await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        let key = self.caller("X-Skein-Key", c["api_key"].as_str().unwrap());
        let runner = c["runner_id"].as_str().unwrap().to_string();
        let beat = json!({"runner_id": runner, "name": name, "os": "macos", "device_fp": fp,
            "projects": ["garden"], "agents": ["claude"], "transport": "http", "status": "online"});
        assert!(key.call("POST", "/api/v1/runners/heartbeat", beat).await.0.is_success());
        (key, runner)
    }

    /// "This agent is open in a terminal."
    async fn hello(&self, who: &Caller, agent: &str, computer: &str) -> StatusCode {
        let body = json!({"agent_id": agent, "display_name": "Claude", "runtime": "claude", "computer": computer, "status": "awake"});
        who.call("POST", "/api/v1/projects/garden/presence/heartbeat", body).await.0
    }

    async fn send(&self, who: &Caller, text: &str) {
        let body = json!({"text": text, "sprint": "s1", "targets": ["claude@studio"], "sender": "Codex", "sender_type": "agent"});
        let (status, sent) = who.call("POST", "/api/v1/projects/garden/send", body).await;
        assert!(status.is_success(), "{sent}");
        assert_eq!(sent["deliveries"][0]["status"], "delivered", "it waits for the open terminal first: {sent}");
    }

    /// Nobody read it. The test does not wait 20 seconds, it moves the clock, and gives the Hub two rounds.
    async fn wake_for(&self, text: &str) -> Option<skein_core::types::WakeRequest> {
        let master = skein_core::crypto::load_or_create_master_key_with_location(&self.dir).unwrap().0;
        let key = skein_core::crypto::derive_sqlcipher_key_hex(&master);
        let disk = rusqlite::Connection::open(self.dir.join("skein.sqlite3")).unwrap();
        disk.execute_batch(&format!(
            "PRAGMA key = \"x'{key}'\"; PRAGMA busy_timeout = 5000; UPDATE message_deliveries SET fallback_after_epoch = 1 WHERE status = 'delivered';"
        ))
        .unwrap();
        for _ in 0..110 {
            let wakes = self.hub.state.db.list_wake_requests("garden", 20).unwrap();
            if let Some(w) = wakes.into_iter().find(|w| w.prompt.contains(text)) {
                return Some(w);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        None
    }
}

#[tokio::test]
async fn a_message_wakes_an_agent_for_whoever_really_sent_it() {
    let w = world("who_asked", 1).await;
    let (studio, _) = w.computer(&w.owner, "Studio", "aaaaaaaaaa11").await;
    let (laptop, _) = w.computer(&w.robin, "Laptop", "bbbbbbbbbb22").await;
    let (_, app) = w.robin.call("POST", "/api/v1/computers/code", json!({"project": "garden", "key": true})).await;
    let app = w.caller("X-Skein-Key", app["api_key"].as_str().unwrap());

    // The owner's agent is really open.
    assert_eq!(w.hello(&studio, "claude@studio", "studio").await, StatusCode::OK);
    let robin = format!("user:{}", w.robin_id);
    for (who, text) in [(&laptop, "from the friend's computer"), (&app, "from the friend's app"), (&w.robin, "from the friend's browser")] {
        w.send(who, text).await;
        let wake = w.wake_for(text).await.expect("a friend with the right still wakes agents");
        assert_eq!((wake.owner_key.as_str(), wake.fork_session, wake.resume_session_id.as_str()), (robin.as_str(), false, ""), "{text}");
    }
    for (who, text) in [(&studio, "from the owner's computer"), (&w.owner, "from the owner's browser")] {
        w.send(who, text).await;
        assert_eq!(w.wake_for(text).await.expect("the owner wakes agents").owner_key, "host", "{text}");
    }
}

#[tokio::test]
async fn a_waiting_message_starts_nothing_once_the_right_is_gone() {
    let w = world("who_asked_right", 1).await;
    let (studio, _) = w.computer(&w.owner, "Studio", "aaaaaaaaaa11").await;
    assert_eq!(w.hello(&studio, "claude@studio", "studio").await, StatusCode::OK);
    w.send(&w.robin, "please start").await;
    let mut less = all_scopes();
    less["can_wake_runners"] = json!(false);
    let body = json!({"projects": [{"slug": "garden", "scopes": less}]});
    assert!(w.owner.call("PATCH", &format!("/api/v1/people/{}", w.robin_id), body).await.0.is_success());
    assert!(w.wake_for("please start").await.is_none());
    let inbox = studio.get("/api/v1/projects/garden/inbox?agent_id=claude@studio").await.1.to_string();
    assert!(inbox.contains("please start") && !inbox.contains("owner_key"), "it can still be read: {inbox}");
}

#[tokio::test]
async fn a_member_speaks_only_for_their_own_computers() {
    let w = world("who_asked_presence", 1).await;
    let (studio, _) = w.computer(&w.owner, "Studio", "aaaaaaaaaa11").await;
    let (laptop, _) = w.computer(&w.robin, "Laptop", "bbbbbbbbbb22").await;
    for who in [&laptop, &w.robin] {
        assert_eq!(w.hello(who, "claude@studio", "studio").await, StatusCode::FORBIDDEN);
        assert_eq!(w.hello(who, "claude@studio", "laptop").await, StatusCode::FORBIDDEN);
        assert_eq!(w.hello(who, "claude@laptop", "studio").await, StatusCode::FORBIDDEN);
        assert_eq!(w.hello(who, "claude@laptop", "laptop").await, StatusCode::OK);
        assert_eq!(w.hello(who, "claude@tablet", "tablet").await, StatusCode::OK, "no worker there, nobody else's");
    }
    assert_eq!(w.hello(&studio, "claude@studio", "studio").await, StatusCode::OK);
    // Two people whose computers have the same name both go on working.
    let (twin, _) = w.computer(&w.robin, "Studio", "cccccccccc33").await;
    assert_eq!(w.hello(&twin, "claude@studio", "studio").await, StatusCode::OK);
}

/// The next message to an agent continues its last session. Only its own computer says which one that is.
#[tokio::test]
async fn nobody_else_names_the_session_an_agent_continues() {
    let w = world("who_asked_session", 1).await;
    let (studio, _) = w.computer(&w.owner, "Studio", "aaaaaaaaaa11").await;
    let (laptop, laptop_runner) = w.computer(&w.robin, "Laptop", "bbbbbbbbbb22").await;
    let body = json!({"label": "Sam", "max_uses": 0, "scopes": all_scopes()});
    let link = w.owner.call("POST", "/api/v1/projects/garden/invites", body).await.1["token"].as_str().unwrap().to_string();
    let sam = w.caller("X-Skein-Invite", &link);

    let hook = |agent: &str, computer: &str, session: &str| {
        json!({"session_id": session, "agent_id": agent, "agent_name": "Claude", "agent_runtime": "claude-code",
            "computer": computer, "device_fp": "aaaaaaaaaa11", "prompt_text": "hello"})
    };
    let start = "/api/v1/projects/garden/memory/hooks/session_start";
    let first = studio.call("POST", start, hook("claude@studio", "studio", "owners-session")).await.1;
    assert_eq!(first["session"]["agent_id"], "claude@studio");
    for (n, (agent, computer)) in [("claude@studio", "studio"), ("claude@studio", "laptop"), ("claude@laptop", "Studio")].into_iter().enumerate() {
        let foreign = hook(agent, computer, &format!("foreign-{n}"));
        for who in [&w.robin, &sam] {
            assert_eq!(who.call("POST", start, foreign.clone()).await.0, StatusCode::FORBIDDEN, "only computers write notes");
        }
        let (status, r) = laptop.call("POST", start, foreign).await;
        assert!(status.is_success(), "the notes are kept: {r}");
        let named = r["session"]["agent_id"].as_str().unwrap();
        assert!(named.starts_with("claude@studio-"), "{named}");
    }
    assert_eq!(w.hello(&sam, "claude@studio", "studio").await, StatusCode::FORBIDDEN);
    assert_eq!(laptop.call("POST", start, hook("claude@laptop", "laptop", "robins-session")).await.1["session"]["agent_id"], "claude@laptop");

    let wake = |resume: &'static str| {
        let body = json!({"target_agent": "claude@studio", "prompt": "Go on", "sprint": "s1", "requested_by": "Alex", "resume_session_id": resume});
        let owner = &w.owner;
        async move { owner.call("POST", "/api/v1/projects/garden/wake", body).await.1["wake"].clone() }
    };
    let next = wake("").await;
    assert_eq!((&next["owner_key"], &next["resume_session_id"]), (&json!("host"), &json!("owners-session")));
    assert_eq!(wake("--help").await["resume_session_id"], "", "that is not a session");

    // Nor does another computer change a conversation that is not on it.
    let conversation = next["conversation_id"].clone();
    for id in [conversation, Value::Null, json!("conv_unknown")] {
        let body = json!({"runner_id": laptop_runner, "project": "garden", "agent_id": "claude@studio", "owner_key": "host",
            "conversation_id": id, "tool_session_id": "robins-session", "state": "saved", "running": []});
        assert_eq!(laptop.call("POST", "/api/v1/runners/conversations/status", body).await.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(wake("").await["resume_session_id"], "owners-session");
}

/// The live line of a worker takes the owner's browser cookie, so it has to check which page
/// opened it, as `/ws` does. Here a page from another address opens it and speaks as the owner's computer.
#[tokio::test]
async fn only_the_hubs_own_page_opens_a_line_with_the_owners_cookie() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let w = world("audit_ws_origin", 1).await;
    let code = w.owner.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let body = json!({"code": code["code"], "name": "Studio", "device_fp": "aaaaaaaaaa11", "agents": ["claude"],
        "projects": [{"slug": "garden", "can_edit": true}]});
    let (_, studio) = w.caller("X-Test", "1").call("POST", "/api/v1/computers/connect", body).await;
    let wake = json!({"sprint": "s1", "target_agent": "claude", "prompt": "the owner's own words", "requested_by": "Alex"});
    assert!(w.owner.call("POST", "/api/v1/projects/garden/wake", wake).await.0.is_success());

    let mut got = Vec::new();
    for path in ["/ws?project=garden", "/api/v1/runners/ws"] {
        let mut req = format!("{}{path}", w.base.replace("http", "ws")).into_client_request().unwrap();
        req.headers_mut().insert("cookie", w.owner.header.1.parse().unwrap());
        req.headers_mut().insert("origin", "http://other.example".parse().unwrap());
        let Ok((mut ws, _)) = tokio_tungstenite::connect_async(req).await else {
            got.push((path, "refused".to_string()));
            continue;
        };
        let hello = json!({"type": "hello", "runner_id": studio["runner_id"], "name": "Studio", "os": "macos",
            "projects": ["garden"], "agents": ["claude"], "status": "online"});
        ws.send(Message::Text(hello.to_string().into())).await.unwrap();
        let mut seen = "opened".to_string();
        while let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(std::time::Duration::from_secs(1), ws.next()).await {
            if text.contains("the owner's own words") {
                seen = "opened, and it was handed the text of a waiting wake".to_string();
            }
        }
        got.push((path, seen));
    }
    assert_eq!(got, [("/ws?project=garden", "refused".to_string()), ("/api/v1/runners/ws", "refused".to_string())]);
}
