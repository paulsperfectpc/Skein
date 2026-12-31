//! What viewers of a stream get, and what they never get: the filter, the delay, the size of an answer, and that the
//! link opens nothing else of the Hub.

use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    test_dir::TestDir,
};
use skein_hub::{start_hub, RunningHub};
use std::time::Duration;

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
}

/// A strict Hub with the owner Alex and the projects `garden` and `other`.
struct World {
    hub: RunningHub,
    _dir: TestDir,
    base: String,
    owner: Caller,
}

impl World {
    fn caller(&self, header: &'static str, value: &str) -> Caller {
        Caller { http: Client::new(), base: self.base.clone(), header: (header, value.to_string()) }
    }
    /// Changes the link's settings and gives back the answer. Every change makes the Hub build the page anew.
    async fn link(&self, change: Value) -> Value {
        let (status, cfg) = self.owner.call("PATCH", "/api/v1/projects/garden/viewer", change).await;
        assert_eq!(status, 200, "{cfg}");
        cfg
    }
    async fn say(&self, project: &str, text: &str) {
        let body = json!({"sender": "Alex", "sender_type": "human", "text": text});
        let (status, answer) = self.owner.call("POST", &format!("/api/v1/projects/{project}/messages"), body).await;
        assert!(status.is_success(), "{answer}");
    }
    /// What a viewer gets, as text.
    async fn watch(&self, token: &str) -> String {
        let res = Client::new().get(format!("{}/api/v1/watch/snapshot", self.base)).header("X-Skein-Watch", token).send().await.unwrap();
        assert_eq!(res.status(), 200);
        res.text().await.unwrap()
    }
}

async fn world(label: &str) -> World {
    let dir = TestDir::new(label);
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let pw = hash_password("owner-test-password").unwrap();
    let alex = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
    let owner = Caller { http: Client::new(), base: base.clone(), header: ("Cookie", format!("skein_session={token}")) };
    for project in ["garden", "other"] {
        assert!(owner.call("POST", "/api/v1/projects", json!({"slug": project, "name": project})).await.0.is_success());
    }
    World { hub, _dir: dir, base, owner }
}

/// Connects the owner's computer the way `skein login` does, lets its worker check in, and wakes its agent once.
/// Gives back the worker's key and the address for the steps of that wake.
async fn working_agent(w: &World, name: &str) -> (Caller, String) {
    let code = w.owner.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let body = json!({"code": code["code"], "name": name, "device_fp": "aaaaaaaaaa11", "agents": ["claude"],
        "projects": [{"slug": "garden", "can_edit": true}]});
    let (status, made) = w.caller("X-Test", "1").call("POST", "/api/v1/computers/connect", body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let key = w.caller("X-Skein-Key", made["api_key"].as_str().unwrap());
    let beat = json!({"runner_id": made["runner_id"], "name": name, "os": "macos", "device_fp": "aaaaaaaaaa11",
        "projects": ["garden"], "agents": ["claude"], "transport": "http", "status": "online"});
    assert!(key.call("POST", "/api/v1/runners/heartbeat", beat).await.0.is_success());
    let agent = format!("claude@{}", name.to_lowercase());
    let body = json!({"text": "please look at the tests", "sprint": "s1", "targets": [agent]});
    let (status, sent) = w.owner.call("POST", "/api/v1/projects/garden/send", body).await;
    assert!(status.is_success(), "{sent}");
    let wake = w.hub.state.db.list_wake_requests("garden", 5).unwrap().pop().expect("a wake");
    (key, format!("/api/v1/projects/garden/wakes/{}/activity", wake.id))
}

/// The page and the website say: home folders, email and IP addresses and known kinds of keys are
/// taken out, and so are the names of this Hub's computers. Every line here is one of those, in a common spelling.
#[tokio::test]
async fn what_the_page_promises_to_take_out_is_taken_out() {
    let w = world("viewer_filter").await;
    let (worker, steps) = working_agent(&w, "Pats-MacBook-Pro").await;
    // Another computer of this Hub. It works in another project, and its worker has not checked in yet.
    let code = w.owner.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let body = json!({"code": code["code"], "name": "Kitchen-PC", "device_fp": "bbbbbbbbbb22", "agents": ["claude"],
        "projects": [{"slug": "other", "can_edit": false}]});
    assert_eq!(w.caller("X-Test", "1").call("POST", "/api/v1/computers/connect", body).await.0, StatusCode::CREATED);
    let on = w.link(json!({"enabled": true, "delay_secs": 0, "show_work": true})).await;
    let token = on["token"].as_str().unwrap().to_string();

    // (what it is, the text, the part that must not be seen)
    let promised = [
        ("home folder, Windows name with a space", r"Open C:\Users\Pat Miller\game\main.rs", "Miller"),
        ("home folder, seen from Windows into Linux", r"It is in \\wsl$\Ubuntu\home\patm\game", "patm"),
        ("home folder, in an address", "Fetched https://docs.example/?file=%2FUsers%2Fpatq%2Fgame%2Fa.rs", "patq"),
        ("home folder, Claude's own folder for a name with a dot", "See ~/.claude/projects/-Users-pat-millar-game/x.jsonl", "millar"),
        ("name of a computer of this Hub, as people address an agent", "@claude@pats-macbook-pro please run the tests", "pats-macbook"),
        ("name of the person and of the computer, in a pasted prompt", "patz@Pats-MacBook-Pro game % cargo test", "Pats-MacBook"),
        ("name of a computer that works in another project", "The other half is still on kitchen-pc", "kitchen"),
        ("IP address, short IPv6", "The server is 2001:db8::1 now", "2001:db8"),
        ("Skein's own key of a computer", "claude mcp add skein --header 'X-Skein-Key: skn_0123456789abcdef0123456789abcdef0123456789abcdef'", "skn_0123456789"),
        ("Skein's own recovery key", "My recovery key is SKN-RK-AB12-CD34-EF56-GH78-JK90-MN12", "AB12-CD34"),
    ];
    let other_services = [
        ("a bearer token", "curl -H 'Authorization: Bearer 9f8e7d6c5b4a39281706f5e4d3c2b1a0ffeeddcc' https://api.example", "9f8e7d6c5b4a"),
        ("a secret in a variable with a longer name", "export STRIPE_SECRET_KEY=sk_live_AUDITFAKE00000000000000", "AUDITFAKE0000"),
        ("a password in a variable with a longer name", "DB_PASSWORD=hunter2hunter2hunter2 ./start", "hunter2hunter2"),
        ("a password in JSON", r#"{"password": "correct-horse-battery"}"#, "correct-horse"),
        ("a password in a database address", "psql postgres://app:Sup3rS3cretPw@db.internal:5432/prod", "Sup3rS3cretPw"),
        ("a newer GitHub token", "git push with github_pat_11AUDITFAKE00000000000000_abcdefghijklmnop", "11AUDITFAKE"),
        ("a Slack token", "SLACK=xoxb-000000000000-AUDITFAKEAUDITFAKE", "AUDITFAKEAUDIT"),
    ];
    // Controls: the filter does catch these, so a pass here would not be an accident.
    let caught = [
        ("home folder", "Look at /Users/patx/game/a.rs", "patx"),
        ("email address", "Write to pat.miller+skein@example.co.uk", "example.co"),
        ("IPv4 address", "ssh 203.0.113.77", "203.0"),
        ("an OpenAI key", "OPENAI=sk-proj-zyxwvutsrqponmlkjihgfedcba654321", "zyxwvutsrqpon"),
    ];
    let all: Vec<_> = promised.iter().chain(&other_services).chain(&caught).collect();
    for (n, (_, text, _)) in all.iter().enumerate() {
        w.say("garden", text).await;
        // The same texts as what an agent runs, which viewers see as a step.
        let step = json!({"steps": [{"n": n as i64 + 1, "kind": "tool", "tool": "Bash", "text": text, "done": true}]});
        let (status, answer) = worker.call("POST", &steps, step).await;
        assert!(status.is_success(), "{answer}");
    }
    w.link(json!({"show_work": true})).await;
    let seen = w.watch(&token).await;
    assert!(seen.contains("\"activity\""), "{seen}");

    let leaks = |list: &[(&str, &str, &str)]| list.iter().filter(|(_, _, private)| seen.contains(private)).map(|(what, ..)| what.to_string()).collect::<Vec<_>>();
    assert!(leaks(&caught).is_empty(), "the controls leak: {:?}", leaks(&caught));
    let (a, b) = (leaks(&promised), leaks(&other_services));
    assert!(
        a.is_empty() && b.is_empty(),
        "viewers of the stream can read {} of {} things the page says are taken out: {a:?}. And {} of {} secrets of other services: {b:?}",
        a.len(), promised.len(), b.len(), other_services.len()
    );
}

/// The website: viewers see what agents read, change and run "with the same delay", and never anything
/// from before the link was turned on. "Hide everything so far" is for the moment something slipped out.
/// So the time of a step is the Hub's own, not the one the worker's computer wrote into it.
#[tokio::test]
async fn a_step_of_an_agent_is_shown_when_the_hubs_clock_says_so() {
    let w = world("viewer_clock").await;
    let (worker, steps) = working_agent(&w, "Studio").await;
    let step = |n: i64, text: &str, clock_off_by: i64| {
        let at = (chrono::Utc::now() + chrono::Duration::milliseconds(clock_off_by)).to_rfc3339();
        json!({"steps": [{"n": n, "kind": "text", "text": text, "done": true, "at": at}]})
    };
    let on = w.link(json!({"enabled": true, "delay_secs": 2, "show_work": true})).await;
    let token = on["token"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(2600)).await;

    // The worker's clock is 2.3 seconds slow. The step is written now, and viewers are 2 seconds behind.
    assert!(worker.call("POST", &steps, step(1, "written this very moment", -2300)).await.0.is_success());
    w.link(json!({"show_work": true})).await;
    let early = w.watch(&token).await.contains("written this very moment");

    // The worker's clock is 2 seconds fast. The step is written, and right after it the streamer hides everything.
    w.link(json!({"delay_secs": 0})).await;
    assert!(worker.call("POST", &steps, step(2, "slipped out before the button", 2000)).await.0.is_success());
    w.link(json!({"start_over": true})).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    w.link(json!({"show_work": true})).await;
    let back = w.watch(&token).await.contains("slipped out before the button");

    assert!(
        !early && !back,
        "a worker whose clock is slow: its step was shown before the delay was over: {early}. \
         A worker whose clock is fast: its step from before 'Hide everything so far' was shown afterwards: {back}"
    );
}

/// The page of every viewer asks again every ten seconds, and anybody who has the link can ask as often
/// as they like. So what one look costs the Hub decides how many viewers a small Hub can carry.
#[tokio::test]
async fn a_viewer_who_looks_again_does_not_get_everything_again() {
    let w = world("viewer_size").await;
    let on = w.link(json!({"enabled": true, "delay_secs": 0})).await;
    let token = on["token"].as_str().unwrap().to_string();
    // The longest message the chat takes, a hundred times. Anybody who may write here can do this.
    let long = "all work and no play ".repeat(65_000 / 21);
    for _ in 0..100 {
        w.say("garden", &long).await;
    }
    w.link(json!({"delay_secs": 0})).await;
    let url = format!("{}/api/v1/watch/snapshot", w.base);
    let first = Client::new().get(&url).header("X-Skein-Watch", &token).send().await.unwrap();
    let tag = first.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or("\"none\"").to_string();
    let size = first.bytes().await.unwrap().len();

    // Ten seconds later nothing has changed. The viewer's browser says what it has, and that it takes gzip.
    let again = Client::new()
        .get(&url)
        .header("X-Skein-Watch", &token)
        .header("If-None-Match", tag)
        .header("Accept-Encoding", "gzip")
        .send()
        .await
        .unwrap();
    let (status, packed) = (again.status(), again.headers().contains_key("content-encoding"));
    let cost = again.bytes().await.unwrap().len();
    assert!(
        cost < 500_000,
        "one look is {size} bytes. Looking again, with nothing new, answered {status} with {cost} bytes (packed: {packed}). \
         A thousand viewers are {} MB every ten seconds",
        cost / 1000
    );
}

/// The link opens its own page and nothing else of the Hub.
#[tokio::test]
async fn holds_the_link_opens_nothing_but_what_viewers_may_see() {
    let w = world("viewer_only").await;
    let on = w.link(json!({"enabled": true, "delay_secs": 0, "show_files": true, "show_work": true})).await;
    let token = on["token"].as_str().unwrap().to_string();
    w.say("garden", "for the viewers").await;
    w.say("other", "said in the other project").await;
    w.link(json!({"delay_secs": 0})).await;
    let seen = w.watch(&token).await;
    assert!(seen.contains("for the viewers") && !seen.contains("the other project"), "{seen}");
    // The Hub counts the messages of all its projects with one number. Viewers do not get it: from one message to the
    // next they could read how much was written elsewhere.
    let first: Value = serde_json::from_str(&seen).unwrap();
    w.say("other", "more in the other project").await;
    w.say("garden", "one more for the viewers").await;
    w.link(json!({"delay_secs": 0})).await;
    let both: Value = serde_json::from_str(&w.watch(&token).await).unwrap();
    let ids: Vec<&str> = both["messages"].as_array().unwrap().iter().map(|m| m["id"].as_str().expect("an id that is no number")).collect();
    assert_eq!(ids.len(), 2, "{both}");
    assert!(ids[0] == first["messages"][0]["id"] && ids[0] != ids[1], "an entry keeps its id from one look to the next: {ids:?}");
    assert!(ids.iter().all(|id| id.parse::<i64>().is_err()), "{ids:?}");

    // The token in every place where the Hub takes a key, on routes that read or write. GET /mcp is left out:
    // it answers everybody with the same few words about the Hub (name, version) and no data.
    let gets = [
        "/api/v1/projects", "/api/v1/projects/garden/messages", "/api/v1/projects/garden/sync", "/api/v1/projects/garden/events",
        "/api/v1/projects/garden/scratch", "/api/v1/projects/garden/viewer", "/api/v1/projects/garden/wakes",
        "/api/v1/projects/garden/memory/search?q=a", "/api/v1/projects/garden/tasks", "/api/v1/projects/garden/plans",
        "/api/v1/guest/session", "/api/v1/handshake", "/api/v1/metrics", "/api/v1/people", "/ws",
    ];
    let http = Client::new();
    let mut opened = Vec::new();
    for path in gets {
        let url = format!("{}{path}", w.base);
        let with = |name: &str| format!("{url}{}{name}={token}", if path.contains('?') { '&' } else { '?' });
        let tries = [
            http.get(&url).header("X-Skein-Key", &token),
            http.get(&url).header("X-Skein-Invite", &token),
            http.get(&url).header("X-Skein-Watch", &token),
            http.get(&url).header("Authorization", format!("Bearer {token}")),
            http.get(&url).header("Cookie", format!("skein_session={token}")),
            http.get(&url).header("Sec-WebSocket-Protocol", format!("skein, {token}")),
            http.get(with("invite")),
            http.get(with("token")),
            http.get(with("key")),
        ];
        for (n, req) in tries.into_iter().enumerate() {
            let status = req.send().await.unwrap().status();
            if status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS {
                opened.push(format!("{path} (way {n}) answered {status}"));
            }
        }
    }
    for (method, path, body) in [
        ("POST", "/api/v1/projects/garden/messages", json!({"sender": "x", "sender_type": "human", "text": "a viewer writes"})),
        ("POST", "/api/v1/projects/garden/send", json!({"text": "a viewer wakes", "sprint": "s1", "targets": ["claude"]})),
        ("PATCH", "/api/v1/projects/garden/viewer", json!({"delay_secs": 0})),
        ("POST", "/mcp", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
    ] {
        for header in ["X-Skein-Key", "X-Skein-Invite", "X-Skein-Watch"] {
            let (status, _) = w.caller(header, &token).call(method, path, body.clone()).await;
            if status.is_success() {
                opened.push(format!("{method} {path} with {header} answered {status}"));
            }
        }
    }
    assert!(opened.is_empty(), "the viewer link opened: {opened:?}");

    // "Nobody for now" locks viewers out too, and the owner's own look at the watch page is a viewer's look.
    w.hub.state.access_shield.policy.write().unwrap().access_mode = "paused".to_string();
    let paused = http.get(format!("{}/api/v1/watch/snapshot", w.base)).header("X-Skein-Watch", &token).send().await.unwrap().status();
    assert_eq!(paused, StatusCode::SERVICE_UNAVAILABLE);
}
