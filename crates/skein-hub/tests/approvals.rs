//! An agent asks for the OK to use a tool. Who may answer, and how often.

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
}

const P: &str = "/api/v1/projects/garden";

/// A strict Hub with the owner Alex and the member Robin. Each has a computer: Studio and Laptop.
struct World {
    _hub: RunningHub,
    _dir: TestDir,
    alex: Caller,
    robin: Caller,
    link: Caller,
    studio: Caller,
    laptop: Caller,
}

async fn world(label: &str) -> World {
    let dir = TestDir::new(label);
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "none".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    let owner = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&owner.id, "test", "127.0.0.1").unwrap();
    let alex = as_caller("Cookie", format!("skein_session={token}"));
    assert!(alex.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());

    let scopes = json!({"can_read_board": true, "can_post_board": true, "can_wake_runners": true});
    let (_, invite) = alex.call("POST", &format!("{P}/invites"), json!({"label": "Robin", "max_uses": 5, "scopes": scopes})).await;
    let token = invite["token"].as_str().unwrap().to_string();
    let body = json!({"token": token, "name": "Robin", "password": "friend-test-password"});
    let (status, joined) = as_caller("X-Test", "1".into()).call("POST", "/api/v1/invites/accept", body).await;
    assert_eq!(status, StatusCode::CREATED, "{joined}");
    let (_, session) = hub.state.db.create_web_session(joined["user"]["id"].as_str().unwrap(), "test", "127.0.0.1").unwrap();
    let robin = as_caller("Cookie", format!("skein_session={session}"));

    let mut keys = Vec::new();
    for (person, name, fp) in [(&alex, "Studio", "aaaaaaaaaa11"), (&robin, "Laptop", "bbbbbbbbbb22")] {
        let code = person.call("POST", "/api/v1/computers/code", Value::Null).await.1;
        let body = json!({"code": code["code"], "name": name, "device_fp": fp, "agents": ["claude"], "projects": [{"slug": "garden", "can_edit": true}]});
        let (status, c) = as_caller("X-Test", "1".into()).call("POST", "/api/v1/computers/connect", body).await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        keys.push(as_caller("X-Skein-Key", c["api_key"].as_str().unwrap().to_string()));
    }
    let laptop = keys.pop().unwrap();
    let studio = keys.pop().unwrap();
    World { _hub: hub, _dir: dir, alex, robin, link: as_caller("X-Skein-Invite", token), studio, laptop }
}

fn question(command: &str) -> Value {
    json!({"session_id": "s-1", "agent_id": "claude@studio", "agent_name": "Claude", "agent_runtime": "claude-code",
        "computer": "studio", "tool": "Bash", "detail": command, "started": true})
}

async fn ask(computer: &Caller, command: &str) -> String {
    let (status, asked) = computer.call("POST", &format!("{P}/approvals"), question(command)).await;
    assert_eq!(status, StatusCode::CREATED, "{asked}");
    asked["id"].as_str().unwrap().to_string()
}

async fn status_of(computer: &Caller, id: &str) -> Value {
    computer.call("GET", &format!("{P}/approvals/{id}"), Value::Null).await.1["status"].clone()
}

#[tokio::test]
async fn only_the_person_whose_computer_it_is_answers_and_only_once() {
    let w = world("approvals_rights").await;
    let id = ask(&w.studio, "cargo publish --token sk-ant-api03-abcdefghijklmnopqrstuvwxyz012345").await;
    let answer = |who, allow: bool| {
        let path = format!("{P}/approvals/{id}");
        async move { Caller::call(who, "POST", &path, json!({"allow": allow})).await }
    };

    // Alex sees the command, without the secret in it. Robin only sees that somebody waits.
    let (_, mine) = w.alex.call("GET", &format!("{P}/approvals"), Value::Null).await;
    let card = &mine["approvals"][0];
    assert_eq!((&card["mine"], &card["tool"], &card["started"]), (&json!(true), &json!("Bash"), &json!(true)), "{mine}");
    let shown = card["detail"].as_str().unwrap();
    assert!(shown.starts_with("cargo publish --token") && !shown.contains("abcdefghijklmnop"), "{shown}");
    let (_, theirs) = w.robin.call("GET", &format!("{P}/approvals"), Value::Null).await;
    assert_eq!((&theirs["approvals"][0]["mine"], &theirs["approvals"][0]["detail"]), (&json!(false), &json!("")), "{theirs}");

    // Not another member, not a key (the agent's own computer included), not a link.
    for who in [&w.robin, &w.studio, &w.laptop, &w.link] {
        let (status, r) = answer(who, true).await;
        assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{} {status} {r}", who.header.0);
    }
    assert_eq!(status_of(&w.studio, &id).await, "pending");
    // The answer goes to the computer that asked and to nobody else.
    assert_eq!(w.laptop.call("GET", &format!("{P}/approvals/{id}"), Value::Null).await.0, StatusCode::NOT_FOUND);

    assert_eq!(answer(&w.alex, false).await.0, StatusCode::OK);
    assert_eq!(status_of(&w.studio, &id).await, "denied");
    let (status, again) = answer(&w.alex, true).await;
    assert_eq!((status, &again["code"]), (StatusCode::CONFLICT, &json!("ERR:ALREADY_ANSWERED")), "a second click changes nothing");
    assert_eq!(status_of(&w.studio, &id).await, "denied");
    assert_eq!(w.alex.call("GET", &format!("{P}/approvals"), Value::Null).await.1["approvals"], json!([]));

    // The owner of the Hub does not answer for a member's computer. The member does.
    let mut theirs = question("npm test");
    theirs["agent_id"] = json!("claude@laptop");
    theirs["computer"] = json!("laptop");
    let (_, asked) = w.laptop.call("POST", &format!("{P}/approvals"), theirs).await;
    let path = format!("{P}/approvals/{}", asked["id"].as_str().unwrap());
    assert_eq!(w.alex.call("POST", &path, json!({"allow": true})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(w.robin.call("POST", &path, json!({"allow": true})).await.0, StatusCode::OK);
    assert_eq!(w.laptop.call("GET", &path, Value::Null).await.1["status"], "allowed");
}

#[tokio::test]
async fn the_waiting_agent_hears_the_answer_at_once_and_a_question_ends_when_it_goes_on() {
    let w = world("approvals_wait").await;
    let id = ask(&w.studio, "git push").await;
    let path = format!("{P}/approvals/{id}");
    let asked = std::time::Instant::now();
    let held = format!("{path}?wait=20");
    let (heard, clicked) = tokio::join!(w.studio.call("GET", &held, Value::Null), async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        w.alex.call("POST", &path, json!({"allow": true})).await
    });
    assert_eq!((clicked.0, &heard.1["status"]), (StatusCode::OK, &json!("allowed")));
    assert!(asked.elapsed() < std::time::Duration::from_secs(5), "it waited {:?}", asked.elapsed());

    // Answered in the agent's own window: its next step closes the card in the chat.
    let open = ask(&w.studio, "git status").await;
    let step = json!({"session_id": "s-1", "agent_id": "claude@studio", "agent_name": "Claude", "agent_runtime": "claude-code",
        "computer": "studio", "tool_name": "Bash"});
    assert!(w.studio.call("POST", &format!("{P}/memory/hooks/post-tool"), step).await.0.is_success());
    assert_eq!(status_of(&w.studio, &open).await, "closed");
    assert_eq!(w.alex.call("POST", &format!("{P}/approvals/{open}"), json!({"allow": true})).await.0, StatusCode::CONFLICT);
}
