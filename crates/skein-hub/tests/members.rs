//! People with an account: what they may open, who their messages are from, what their own computer
//! may do, and that removing them ends all of it.

use futures::{SinkExt, StreamExt};
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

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

/// A computer's live connection.
struct Live(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>);

impl Live {
    async fn open(base: &str, key: &Caller, hello: &Value) -> Self {
        let mut req = format!("{}/api/v1/runners/ws", base.replace("http", "ws")).into_client_request().unwrap();
        req.headers_mut().insert("x-skein-key", key.header.1.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        ws.send(Message::Text(hello.to_string().into())).await.unwrap();
        Self(ws)
    }
    /// The next message, or `null` if none comes or the Hub has hung up.
    async fn next(&mut self) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(1), self.0.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => return serde_json::from_str(&text).unwrap(),
                Ok(Some(Ok(Message::Ping(_)))) => {}
                _ => return Value::Null,
            }
        }
    }
}

#[tokio::test]
async fn members_stay_in_their_projects_and_lose_everything_when_removed() {
    let tmp = TestDir::new("members");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let db = &hub.state.db;
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    assert!(db.create_owner_and_backup_users("backup", &pw, &pw).is_err(), "Backup is reserved");
    let alex = db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
    let owner = as_caller("Cookie", format!("skein_session={token}"));
    for slug in ["garden", "secret"] {
        assert!(owner.call("POST", "/api/v1/projects", json!({"slug": slug, "name": slug})).await.0.is_success());
    }
    let scopes = json!({"can_read_board": true, "can_post_board": true, "can_claim_tasks": true, "can_use_scratch": true,
        "can_view_skills": true, "can_view_git": true, "can_read_plans": false, "can_read_memory": false, "can_wake_runners": true});
    let invite = |project: &'static str, max_uses: i64| {
        let (owner, scopes) = (&owner, scopes.clone());
        async move {
            let body = json!({"label": "Robin", "max_uses": max_uses, "scopes": scopes});
            let (_, r) = owner.call("POST", &format!("/api/v1/projects/{project}/invites"), body).await;
            r["token"].as_str().unwrap().to_string()
        }
    };

    // Joining: a taken name does not use up the one-time link.
    let link = invite("garden", 1).await;
    let nobody = as_caller("X-Test", "1".to_string());
    for taken in ["alex", " ALEX ", "Backup"] {
        let body = json!({"token": link, "name": taken, "password": "friend-test-password"});
        let (status, r) = nobody.call("POST", "/api/v1/invites/accept", body).await;
        assert_eq!((status, r["code"].as_str()), (StatusCode::CONFLICT, Some("ERR:NAME_TAKEN")), "{taken}");
    }
    let body = json!({"token": link, "name": "Robin", "password": "friend-test-password"});
    let (status, joined) = nobody.call("POST", "/api/v1/invites/accept", body).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(joined["user"]["projects"][0]["slug"], "garden");
    let robin_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, token) = db.create_web_session(&robin_id, "test", "127.0.0.1").unwrap();
    let robin = as_caller("Cookie", format!("skein_session={token}"));
    assert_eq!(robin.call("PATCH", "/api/v1/me", json!({"name": "ALEX"})).await.0, StatusCode::CONFLICT);

    // Their computer: not the owner's, no direct line to the message broker.
    let owner_code = owner.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let owners = json!({"code": owner_code["code"], "name": "Studio", "device_fp": "aaaaaaaaaa11", "projects": [{"slug": "secret", "can_edit": false}]});
    let (_, studio) = nobody.call("POST", "/api/v1/computers/connect", owners).await;
    for stolen in ["aaaaaaaaaa11", "aaaaaaaaaa99"] {
        let code = robin.call("POST", "/api/v1/computers/code", Value::Null).await.1;
        let body = json!({"code": code["code"], "name": "Studio", "device_fp": stolen});
        assert_eq!(nobody.call("POST", "/api/v1/computers/connect", body).await.0, StatusCode::CONFLICT, "{stolen}");
    }
    let code = robin.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let body = json!({"code": code["code"], "name": "Laptop", "device_fp": "bbbbbbbbbb22"});
    let (status, laptop) = nobody.call("POST", "/api/v1/computers/connect", body).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(laptop["nats_token"].is_null());
    let (_, list) = robin.get("/api/v1/computers").await;
    assert_eq!(list["computers"].as_array().unwrap().len(), 1, "only their own");
    let studio_path = format!("/api/v1/computers/{}", studio["computer_id"].as_str().unwrap());
    assert_eq!(robin.call("DELETE", &studio_path, Value::Null).await.0, StatusCode::NOT_FOUND);
    let key = as_caller("X-Skein-Key", laptop["api_key"].as_str().unwrap().to_string());

    // The memory holds texts of every project, so only a computer of the owner may write it.
    let work = |c: &Value| json!({"runner_id": c["runner_id"], "name": "x", "model": "claude haiku"});
    assert_eq!(key.call("POST", "/api/v1/memory/computers/work", work(&laptop)).await.0, StatusCode::FORBIDDEN);
    let studio_key = as_caller("X-Skein-Key", studio["api_key"].as_str().unwrap().to_string());
    assert_eq!(studio_key.call("POST", "/api/v1/memory/computers/work", work(&laptop)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(robin.get("/api/v1/memory/computers").await.0, StatusCode::FORBIDDEN);
    // The question stays open until there is work, so one that is not refused does not answer yet.
    let waits = studio_key.call("POST", "/api/v1/memory/computers/work", work(&studio));
    assert!(tokio::time::timeout(std::time::Duration::from_secs(1), waits).await.is_err());
    let (_, ready) = owner.get("/api/v1/memory/computers").await;
    assert_eq!(ready["computers"], json!([{"runner_id": studio["runner_id"], "name": "x", "model": "claude haiku", "about": ""}]));

    // One agent of theirs: only in projects they are in, with the rights they have there.
    let secret = json!({"project": "secret"});
    assert_eq!(robin.call("POST", "/api/v1/computers/code", secret).await.0, StatusCode::FORBIDDEN);
    let (_, made) = robin.call("POST", "/api/v1/computers/code", json!({"project": "garden", "key": true})).await;
    let bot = as_caller("X-Skein-Key", made["api_key"].as_str().unwrap().to_string());
    assert!(bot.get("/api/v1/projects/garden/messages?sprint=s1").await.0.is_success());
    for path in ["/api/v1/projects/secret/messages?sprint=s1", "/api/v1/projects/garden/plans?sprint=s1", "/api/v1/projects"] {
        assert_eq!(bot.get(path).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    let (_, list) = robin.get("/api/v1/computers").await;
    let row = list["computers"].as_array().unwrap().iter().find(|c| c["agent_in"] == "garden").unwrap().clone();
    robin.call("DELETE", &format!("/api/v1/computers/{}", row["id"].as_str().unwrap()), Value::Null).await;
    assert_eq!(bot.get("/api/v1/projects/garden/messages?sprint=s1").await.0, StatusCode::UNAUTHORIZED);

    // The same walls for the browser and for the computer's key.
    for (who, caller) in [("browser", &robin), ("computer", &key)] {
        assert!(caller.get("/api/v1/projects/garden/messages?sprint=s1").await.0.is_success(), "{who}");
        let (_, projects) = caller.get("/api/v1/projects").await;
        assert_eq!(projects["projects"].as_array().unwrap().len(), 1, "{who}");
        for (method, path, body) in [
            ("GET", "/api/v1/projects/secret/messages?sprint=s1", Value::Null),
            ("GET", "/api/v1/projects/Garden/messages?sprint=s1", Value::Null),
            ("GET", "/api/v1/projects/garden/plans?sprint=s1", Value::Null),
            ("GET", "/api/v1/projects/garden/memory/search?q=x", Value::Null),
            ("GET", "/api/v1/projects/garden/invites", Value::Null),
            ("GET", "/api/v1/projects/garden/settings", Value::Null),
            ("GET", "/api/v1/memory/config", Value::Null),
            ("PATCH", "/api/v1/memory/config", json!({"provider": "deterministic"})),
            ("GET", "/api/v1/people", Value::Null),
            ("GET", "/api/v1/settings/access", Value::Null),
            ("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Mine now"})),
            ("POST", "/api/v1/projects/secret/send", json!({"sprint": "s1", "targets": [], "text": "x"})),
            ("POST", "/api/v1/handshake", json!({"project": "secret", "agent_name": "x", "runtime": "claude"})),
            ("POST", "/mcp?project=secret", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
        ] {
            let (status, r) = caller.call(method, path, body).await;
            assert!([StatusCode::FORBIDDEN, StatusCode::UNAUTHORIZED].contains(&status), "{who} {method} {path}: {status} {r}");
        }
        let (status, export) = caller.get("/api/v1/projects/garden/export").await;
        assert_eq!(status, StatusCode::OK, "{who}");
        assert!(export.to_string().contains("messages"), "{who}");
        for part in ["plans", "memory", "settings"] {
            assert!(!export.to_string().contains(&format!("\"{part}\":")), "{who}: {part} is not theirs to export");
        }
    }

    // Nobody writes in someone else's name.
    let post = json!({"sprint": "s1", "targets": [], "text": "hi", "sender": "Alex", "sender_type": "human"});
    let (_, sent) = owner.call("POST", "/api/v1/projects/garden/send", post.clone()).await;
    assert_eq!((&sent["message"]["sender"], &sent["message"]["user_id"]), (&json!("Alex"), &json!(alex.id)));
    for caller in [&robin, &key] {
        for path in ["send", "messages"] {
            let mut body = post.clone();
            body["sender_agent_id"] = json!(format!("user:{}", alex.id));
            let (_, r) = caller.call("POST", &format!("/api/v1/projects/garden/{path}"), body).await;
            let m = &r["message"];
            assert_eq!((&m["sender"], &m["sender_type"], &m["user_id"]), (&json!("Robin"), &json!("guest"), &json!(robin_id)));
        }
    }

    // Their computer reports only for itself and only for their projects.
    let mut beat = json!({"runner_id": laptop["runner_id"], "name": "Laptop", "os": "linux", "device_fp": "bbbbbbbbbb22",
        "projects": ["*"], "agents": ["claude"], "transport": "http", "status": "online"});
    let (status, r) = key.call("POST", "/api/v1/runners/heartbeat", beat.clone()).await;
    assert_eq!((status, &r["runner"]["projects"]), (StatusCode::OK, &json!(["garden"])));
    beat["projects"] = json!(["secret"]);
    assert_eq!(key.call("POST", "/api/v1/runners/heartbeat", beat.clone()).await.1["runner"]["projects"], json!([]));
    beat["runner_id"] = studio["runner_id"].clone();
    beat["device_fp"] = json!("");
    assert_eq!(key.call("POST", "/api/v1/runners/heartbeat", beat.clone()).await.0, StatusCode::FORBIDDEN);

    // A wake runs under their own account, never as the host.
    beat["runner_id"] = laptop["runner_id"].clone();
    beat["projects"] = json!(["garden"]);
    key.call("POST", "/api/v1/runners/heartbeat", beat).await;
    let wake = json!({"sprint": "s1", "target_agent": "claude", "prompt": "hello", "requested_by": "Alex"});
    let (status, r) = robin.call("POST", "/api/v1/projects/garden/wake", wake).await;
    assert!(status.is_success(), "{r}");
    let wake = db.list_wake_requests("garden", 1).unwrap().remove(0);
    assert_eq!((&wake.owner_key, wake.requested_by.as_str()), (&format!("user:{robin_id}"), "Robin"));

    // A second invite adds its project; removing the person ends browser, link and computer.
    let open_garden = invite("garden", 0).await;
    assert_eq!(robin.call("POST", "/api/v1/invites/accept", json!({"token": open_garden})).await.0, StatusCode::OK);
    let second = invite("secret", 0).await;
    let (status, r) = robin.call("POST", "/api/v1/invites/accept", json!({"token": second})).await;
    assert_eq!((status, &r["project"]), (StatusCode::OK, &json!("secret")));
    assert!(robin.get("/api/v1/projects/secret/messages?sprint=s1").await.0.is_success());

    // The live connection of their computer follows what they may do now, not when it began.
    let mut hello = json!({"type": "hello", "runner_id": studio["runner_id"], "name": "Laptop", "projects": ["*"], "agents": ["claude"]});
    assert_eq!(Live::open(&base, &key, &hello).await.next().await["code"], "ERR:FORBIDDEN", "not as someone else's worker");
    hello["runner_id"] = laptop["runner_id"].clone();
    let mut old = Live::open(&base, &key, &hello).await;
    assert_eq!(old.next().await["runner"]["projects"], json!(["garden", "secret"]));
    let garden_only = json!({"projects": [{"slug": "garden", "scopes": scopes}]});
    assert!(owner.call("PATCH", &format!("/api/v1/people/{robin_id}"), garden_only).await.0.is_success());
    let mut live = Live::open(&base, &key, &hello).await;
    assert_eq!(live.next().await["type"], "welcome");
    drop(old);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let runner_id = laptop["runner_id"].as_str().unwrap();
    for project in ["secret", "garden"] {
        let wake = skein_core::types::WakeRequest { project: project.to_string(), ..wake.clone() };
        let frame = skein_core::security::sign_wake_frame("k", &wake, runner_id, 0).unwrap();
        hub.state.runner_streams.push_wake(runner_id, &frame);
    }
    // Ours carry the time 0. Others may have been waiting in the project.
    let mut pushed = live.next().await;
    while pushed["frame"]["issued_at"].as_i64().is_some_and(|at| at != 0) {
        pushed = live.next().await;
    }
    assert_eq!(pushed["frame"]["wake"]["project"], "garden", "nothing from a project they left, and the new connection counts");
    let link_guest = |t: &String| as_caller("X-Skein-Invite", t.clone());
    // The 1-use link Robin already spent creating an account cannot be reused as a key;
    // the unlimited `garden` link stays usable until Robin is removed, while `secret` was revoked.
    assert_eq!(link_guest(&link).get("/api/v1/projects/garden/messages").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(link_guest(&second).get("/api/v1/projects/secret/messages").await.0, StatusCode::UNAUTHORIZED);
    assert!(link_guest(&open_garden).get("/api/v1/projects/garden/messages").await.0.is_success());

    assert_eq!(owner.call("DELETE", &format!("/api/v1/people/{robin_id}"), Value::Null).await.0, StatusCode::NO_CONTENT);
    for (who, caller) in [("browser", robin), ("computer", key), ("link", link_guest(&open_garden))] {
        assert_eq!(caller.get("/api/v1/projects/garden/messages").await.0, StatusCode::UNAUTHORIZED, "{who}");
    }
    let ends = async { while let Some(Ok(_)) = live.0.next().await {} };
    tokio::time::timeout(Duration::from_secs(2), ends).await.expect("the live connection ends with the person");
}

#[tokio::test]
async fn the_owner_cannot_lock_themselves_out() {
    let tmp = TestDir::new("lockout");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let key = hub.state.admin_key.clone();
    // The owner, on the road, behind the trusted proxy on this machine.
    let call = |method: &'static str, path: &'static str, body: Value| {
        let req = Client::new()
            .request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{base}{path}"))
            .header("X-Skein-Key", &key)
            .header("X-Forwarded-For", "203.0.113.9")
            .header("X-Forwarded-Proto", "https")
            .json(&body);
        async move {
            let r = req.send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let access = "/api/v1/settings/access";
    for change in [
        json!({"access_mode": "local_only"}),
        json!({"access_mode": "warp_only"}),
        json!({"access_mode": "ip_allowlist", "ip_allowlist": ["198.51.100.0/24"]}),
        json!({"access_mode": "ip_allowlist"}),
        json!({"ip_blocklist": ["203.0.113.0/24"]}),
        json!({"cloudflare": {"access_enabled": true}}),
        json!({"trusted_proxies": [], "access_mode": "local_only"}),
    ] {
        let (status, r) = call("PATCH", access, change.clone()).await;
        assert_eq!((status, r["code"].as_str()), (400, Some("ERR:LOCKOUT_GUARD")), "{change}");
    }
    let profile = json!({"policy": {"access_mode": "local_only"}});
    assert_eq!(call("POST", "/api/v1/settings/access/import", profile).await.0, 400);

    // The answer to a change already describes the caller under the new rules.
    let r = call("PATCH", access, json!({"trusted_proxies": [], "force": true})).await.1;
    assert_eq!((&r["caller_ip"], &r["unknown_proxy"]), (&json!("127.0.0.1"), &json!("127.0.0.1")));
    let r = call("PATCH", access, json!({"trusted_proxies": ["127.0.0.1"]})).await.1;
    assert_eq!((&r["caller_ip"], &r["unknown_proxy"]), (&json!("203.0.113.9"), &Value::Null));

    // From outside only over HTTPS, and a link to share only with an address that has it.
    let plain = Client::new().get(format!("{base}/api/v1/info")).header("X-Forwarded-For", "203.0.113.9");
    let r = plain.send().await.unwrap();
    assert_eq!((r.status().as_u16(), r.json::<Value>().await.unwrap()["code"].as_str()), (403, Some("ERR:HTTPS_REQUIRED")));
    let invite = || async {
        let r = Client::new()
            .post(format!("{base}/api/v1/projects/garden/invites"))
            .header("X-Skein-Key", &key)
            .header("Host", "192.168.1.20:8787")
            .json(&json!({"label": "Robin"}))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.json::<Value>().await.unwrap())
    };
    assert_eq!(invite().await.1["code"], "ERR:HTTPS_REQUIRED");
    assert_eq!(call("PATCH", access, json!({"public_url": "skein.example.com"})).await.0, 400);
    assert_eq!(call("PATCH", access, json!({"public_url": "https://skein.example.com/"})).await.0, 200);
    let (status, made) = invite().await;
    assert_eq!(status, 201);
    assert!(made["join_url"].as_str().unwrap().starts_with("https://skein.example.com/join#"));

    // "Only admins" means a signed-in admin. With just a key, nobody could switch it off again.
    let r = call("PATCH", access, json!({"access_mode": "paused"})).await;
    assert_eq!((r.0, r.1["code"].as_str()), (400, Some("ERR:LOCKOUT_GUARD")));
}

/// The owner keeps working, everyone else is out at once: friends, keys, and what is already connected.
#[tokio::test]
async fn only_admins_shuts_everyone_else_out() {
    let tmp = TestDir::new("only_admins");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let db = &hub.state.db;
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };
    let browser = |id: &str| as_caller("Cookie", format!("skein_session={}", db.create_web_session(id, "test", "127.0.0.1").unwrap().1));
    let nobody = as_caller("X-Test", "1".to_string());

    let pw = hash_password("owner-test-password").unwrap();
    let owner = browser(&db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap().id);
    assert!(owner.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());
    let body = json!({"label": "Robin", "max_uses": 1, "scopes": {"can_read_board": true, "can_wake_runners": true}});
    let link = owner.call("POST", "/api/v1/projects/garden/invites", body).await.1["token"].clone();
    let body = json!({"token": link, "name": "Robin", "password": "friend-test-password"});
    let robin = browser(nobody.call("POST", "/api/v1/invites/accept", body).await.1["user"]["id"].as_str().unwrap());
    let body = json!({"label": "Guest", "scopes": {"can_read_board": true}});
    let link = owner.call("POST", "/api/v1/projects/garden/invites", body).await.1["token"].clone();
    let guest = as_caller("X-Skein-Invite", link.as_str().unwrap().to_string());
    let code = owner.call("POST", "/api/v1/computers/code", Value::Null).await.1;
    let body = json!({"code": code["code"], "name": "Studio", "device_fp": "aaaaaaaaaa11", "projects": [{"slug": "garden", "can_edit": false}]});
    let computer = nobody.call("POST", "/api/v1/computers/connect", body).await.1;
    let agent = as_caller("X-Skein-Key", computer["api_key"].as_str().unwrap().to_string());
    let admin_key = as_caller("X-Skein-Key", hub.state.admin_key.clone());
    let hello = json!({"type": "hello", "runner_id": computer["computer_id"], "name": "Studio", "os": "macos", "projects": ["garden"], "agents": ["claude"], "status": "online"});
    let mut worker = Live::open(&base, &agent, &hello).await;
    assert_eq!(worker.next().await["type"], "welcome");

    let board = "/api/v1/projects/garden/messages?sprint=s1";
    let others = [("friend", &robin), ("guest link", &guest), ("agent", &agent), ("admin key", &admin_key)];
    for (who, caller) in others {
        assert_eq!(caller.get(board).await.0, 200, "{who} before");
    }
    let access = "/api/v1/settings/access";
    assert_eq!(owner.call("PATCH", access, json!({"access_mode": "paused"})).await.0, 200);
    assert!(matches!(tokio::time::timeout(Duration::from_secs(2), worker.0.next()).await, Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_))))), "the worker's line is cut");
    for (who, caller) in others {
        for path in [board, "/api/v1/me", access] {
            let (status, r) = caller.get(path).await;
            assert_eq!((status.as_u16(), r["code"].as_str()), (503, Some("ERR:HUB_PAUSED")), "{who} {path}");
        }
    }
    // Everyone still reaches the sign-in page, and the owner everything. Only agents do not start.
    assert_eq!(nobody.get("/api/v1/info").await.0, 200);
    for path in [board, "/api/v1/me", "/api/v1/people", access] {
        assert_eq!(owner.get(path).await.0, 200, "owner {path}");
    }
    let (status, r) = owner.call("POST", "/api/v1/projects/garden/send", json!({"text": "hi", "targets": ["*"], "sprint": "s1"})).await;
    assert_eq!((status.as_u16(), r["code"].as_str()), (503, Some("ERR:HUB_PAUSED")));

    assert_eq!(owner.call("PATCH", access, json!({"access_mode": "external"})).await.0, 200);
    for (who, caller) in others {
        assert_eq!(caller.get(board).await.0, 200, "{who} after");
    }
}

/// An agent job can wait for a computer. By then, who asked may be gone, and the computer may be
/// one that nobody meant.
#[tokio::test]
async fn waiting_jobs_only_go_where_they_were_meant_to() {
    let tmp = TestDir::new("waiting");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let db = &hub.state.db;
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };
    let browser = |id: &str| as_caller("Cookie", format!("skein_session={}", db.create_web_session(id, "test", "127.0.0.1").unwrap().1));
    let nobody = as_caller("X-Test", "1".to_string());

    let pw = hash_password("owner-test-password").unwrap();
    let owner = browser(&db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap().id);
    assert!(owner.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());
    let mut friends = Vec::new();
    for name in ["Robin", "Sam"] {
        let body = json!({"label": name, "max_uses": 1, "scopes": {"can_wake_runners": true}});
        let link = owner.call("POST", "/api/v1/projects/garden/invites", body).await.1["token"].clone();
        let body = json!({"token": link, "name": name, "password": "friend-test-password"});
        friends.push(nobody.call("POST", "/api/v1/invites/accept", body).await.1["user"]["id"].as_str().unwrap().to_string());
    }
    let (robin, sam) = (browser(&friends[0]), browser(&friends[1]));
    for who in [&owner, &sam] {
        // Others may use their agents: this is about which computer gets what.
        assert!(who.call("PUT", "/api/v1/projects/garden/lending", json!({"mode": "allow"})).await.0.is_success());
    }
    let ask = |who: &Caller, agent: &str, prompt: &str| {
        let body = json!({"sprint": "s1", "target_agent": agent, "prompt": prompt});
        let (http, base, header) = (who.http.clone(), who.base.clone(), who.header.clone());
        async move { assert!(Caller { http, base, header }.call("POST", "/api/v1/projects/garden/wake", body).await.0.is_success()) }
    };
    let status = |prompt: &str| db.list_wake_requests("garden", 50).unwrap().into_iter().find(|w| w.prompt == prompt).unwrap().status;
    let connect = |who: &Caller, fp: &'static str| {
        let (http, base, header) = (who.http.clone(), who.base.clone(), who.header.clone());
        async move {
            let who = Caller { http, base, header };
            let code = who.call("POST", "/api/v1/computers/code", Value::Null).await.1["code"].clone();
            let computer = Caller { header: ("X-Test", "1".to_string()), ..who };
            computer.call("POST", "/api/v1/computers/connect", json!({"code": code, "name": fp, "device_fp": fp})).await.1
        }
    };
    let check_in = |computer: &Value, fp: &'static str| {
        let key = as_caller("X-Skein-Key", computer["api_key"].as_str().unwrap().to_string());
        let beat = json!({"runner_id": computer["runner_id"], "name": fp, "os": "linux", "device_fp": fp, "projects": ["garden"],
            "agents": ["claude", "gemini", "codex"], "transport": "http", "status": "online"});
        // Its owner turned everything on: this is about whose work goes to which computer.
        let all = ["claude", "gemini", "codex"].map(|a| (a.to_string(), true)).into();
        db.switch_agents(computer["runner_id"].as_str().unwrap(), "garden", &all).unwrap();
        async move {
            let r = key.call("POST", "/api/v1/runners/heartbeat", beat).await.1;
            let wakes = r["pending_wakes"].as_array().unwrap_or_else(|| panic!("{r}")).clone();
            wakes.iter().map(|w| w["wake"]["prompt"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        }
    };

    ask(&owner, "gemini", "owner, before").await;
    ask(&robin, "claude", "robin, before").await;
    ask(&sam, "codex", "sam, before").await;
    let laptop = connect(&sam, "bbbbbbbbbb22").await;
    assert_eq!(check_in(&laptop, "bbbbbbbbbb22").await, ["sam, before"], "Sam's computer is not for what others wrote earlier");

    ask(&robin, "claude", "robin, anywhere").await;
    assert_eq!(status("robin, anywhere"), "queued", "Sam's computer is not for what others ask of any computer");
    ask(&robin, "claude@bbbbbbbbbb22", "robin, now").await;
    assert_eq!(status("robin, now"), "dispatched");
    assert!(check_in(&laptop, "bbbbbbbbbb22").await.contains(&"robin, now".to_string()));
    assert_eq!(owner.call("DELETE", &format!("/api/v1/people/{}", friends[0]), Value::Null).await.0, StatusCode::NO_CONTENT);
    assert!(!check_in(&laptop, "bbbbbbbbbb22").await.contains(&"robin, now".to_string()));
    assert_eq!(status("robin, now"), "failed");

    let studio = connect(&owner, "aaaaaaaaaa11").await;
    let caught_up = check_in(&studio, "aaaaaaaaaa11").await;
    assert_eq!(caught_up, ["owner, before", "sam, before"], "the owner's computer catches up, without Robin");
    assert_eq!(status("robin, before"), "failed");

    // A removed computer is offline at once, and nothing waits for it.
    let online = |list: Value| list["runners"].as_array().unwrap().iter().filter(|r| r["is_online"] == true).count();
    assert_eq!(online(owner.get("/api/v1/projects/garden/runners").await.1), 2);
    let path = format!("/api/v1/computers/{}", laptop["computer_id"].as_str().unwrap());
    assert_eq!(sam.call("DELETE", &path, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(online(owner.get("/api/v1/projects/garden/runners").await.1), 1);
}
