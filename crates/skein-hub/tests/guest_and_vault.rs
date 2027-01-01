//! v2.1.0: guest jail, per-project encryption at rest, BYOM vault and claude-mem import.

use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Hub {
    hub: RunningHub,
    base: String,
    dir: TestDir,
    http: reqwest::Client,
}

async fn hub_at(dir: TestDir, mode: SecurityMode) -> Hub {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = mode;
    let hub = start_hub(cfg).await.unwrap();
    Hub { base: format!("http://{}", hub.addr), hub, dir, http: reqwest::Client::new() }
}

async fn new_hub(mode: SecurityMode) -> Hub {
    hub_at(TestDir::new("v21"), mode).await
}

impl Hub {
    async fn call(&self, method: Method, path: &str, invite: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base));
        match invite {
            Some(t) => req = req.header("X-Skein-Invite", t),
            None => req = req.header("X-Skein-Key", &self.hub.state.admin_key),
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn get(&self, path: &str, invite: Option<&str>) -> (StatusCode, Value) {
        self.call(Method::GET, path, invite, None).await
    }

    async fn post(&self, path: &str, invite: Option<&str>, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, invite, Some(body)).await
    }

    /// Returns `(invite id, raw token)`.
    async fn invite(&self, project: &str, extra: Value) -> (String, String) {
        let mut body = json!({ "label": "Alex" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (st, v) = self.post(&format!("/api/v1/projects/{project}/invites"), None, body).await;
        assert_eq!(st, 201, "{v}");
        (v["invite"]["id"].as_str().unwrap().into(), v["token"].as_str().unwrap().into())
    }

    async fn tool(&self, query: &str, invite: Option<&str>, name: &str, args: Value) -> (StatusCode, Value) {
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
        self.post(&format!("/mcp{query}"), invite, call).await
    }
}

fn all_scopes() -> Value {
    json!({ "scopes": {
        "can_read_board": true, "can_post_board": true, "can_claim_tasks": true, "can_use_scratch": true,
        "can_view_skills": true, "can_view_git": true, "can_read_plans": true, "can_read_memory": true,
        "can_wake_runners": true
    }})
}

fn no_scopes() -> Value {
    json!({ "scopes": {
        "can_read_board": false, "can_post_board": false, "can_claim_tasks": false, "can_use_scratch": false,
        "can_view_skills": false, "can_view_git": false, "can_read_plans": false
    }})
}

/// Every routed `(method, path)` in the hub, read from the source so that new routes are covered.
fn all_routes() -> Vec<(Method, String)> {
    let src = concat!(include_str!("../src/server.rs"), include_str!("../src/v2_routes.rs"));
    let mut out = Vec::new();
    for chunk in src.split(".route(").skip(1) {
        let path = chunk.split('"').nth(1).unwrap().to_string();
        let handlers = &chunk[..chunk.find("\n        .").unwrap_or(chunk.len()).min(400)];
        for m in ["get", "post", "put", "patch", "delete"] {
            if handlers.contains(&format!("{m}(")) {
                out.push((Method::from_bytes(m.to_uppercase().as_bytes()).unwrap(), path.clone()));
            }
        }
    }
    assert!(out.len() > 70, "route scan found only {}", out.len());
    out
}

#[tokio::test]
async fn guests_reach_only_their_project_in_open_mode() {
    let h = new_hub(SecurityMode::Open).await;
    let (_, full) = h.invite("proj-a", all_scopes()).await;
    let (_, bare) = h.invite("proj-a", no_scopes()).await;
    let public = ["/", "/{*path}", "/healthz", "/join/{token}", "/api/v1/file-links/{token}"];
    let any_guest = ["/connect", "/mcp", "/ws", "/api/v1/handshake", "/api/v1/guest/session"];

    for (method, route) in all_routes() {
        if public.contains(&route.as_str()) || any_guest.contains(&route.as_str()) {
            continue;
        }
        let fill = |p: &str| {
            ["{task_id}", "{handle}", "{id}", "{slug}", "{event}", "{runtime}", "{agent_id}", "{runner_id}"]
                .iter()
                .fold(route.replace("{project}", p), |acc, k| acc.replace(k, "x"))
        };
        // Another project, or a host-wide route: refused even with every scope.
        for other in ["proj-b", "Proj-A", "proj%2Da%20"] {
            let (st, v) = h.call(method.clone(), &fill(other), Some(&full), Some(json!({}))).await;
            assert_eq!((st.as_u16(), &v["code"]), (403, &json!("ERR:PROJECT_FORBIDDEN")), "{method} {route} as {other}");
        }
        // The guest's own project with no scopes: nothing but the event stream and heartbeat.
        if !route.ends_with("/events") && !route.ends_with("/presence/heartbeat") {
            let (st, v) = h.call(method.clone(), &fill("proj-a"), Some(&bare), Some(json!({}))).await;
            assert_eq!(st, 403, "{method} {route}: {v}");
        }
    }

    // Host-only routes inside the guest's own project stay closed even with every scope.
    for (method, path) in [
        (Method::GET, "settings"),
        (Method::GET, "invites"),
        (Method::POST, "invites"),
        (Method::POST, "encryption"),
        (Method::POST, "skills"),
        (Method::DELETE, "scratch/x"),
        (Method::POST, "memory/hooks/session_start"),
        (Method::POST, "git/refresh"),
    ] {
        let (st, v) = h.call(method, &format!("/api/v1/projects/proj-a/{path}"), Some(&full), Some(json!({}))).await;
        assert_eq!((st.as_u16(), &v["code"]), (403, &json!("ERR:PROJECT_FORBIDDEN")), "{path}");
    }
}

#[tokio::test]
async fn default_scopes_and_key_lifecycle() {
    let h = new_hub(SecurityMode::Open).await;
    let (id, tok) = h.invite("proj-a", json!({})).await;
    let g = Some(tok.as_str());
    let p = "/api/v1/projects/proj-a";

    assert_eq!(h.get(&format!("{p}/messages"), g).await.0, 200);
    assert_eq!(h.post(&format!("{p}/tasks"), g, json!({"id": "T1", "title": "t", "sprint": "s1", "owner": "Bot"})).await.0, 201);
    for (st, v) in [
        h.get(&format!("{p}/memory/search?q=x"), g).await,
        h.post(&format!("{p}/wake"), g, json!({"target_agent": "Claude", "prompt": "x"})).await,
        h.tool("", g, "mem_query", json!({"action": "search"})).await,
    ] {
        assert_eq!((st.as_u16(), &v["code"]), (403, &json!("ERR:SCOPE_DENIED")), "{v}");
    }

    // The key works from the query string, and a wrong key is never treated as "no key".
    let url = |q: &str| format!("{}{p}/messages{q}", h.base);
    assert_eq!(reqwest::get(url(&format!("?invite={tok}"))).await.unwrap().status(), 200);
    for q in [
        "?invite=nope",
        "?invite=",
        "?x=%zz&invite=skn_inv_0000000000000000",
        // Spellings a proxy may take for a guest key.
        "?INVITE=x",
        "?x=1;invite=x",
        "?+invite=x",
        "?invite[]=x",
        "?%69nvite=x",
    ] {
        assert_eq!(reqwest::get(url(q)).await.unwrap().status(), 401, "{q}");
    }
    let both = h.http.get(url("?project=proj-b")).header("X-Skein-Invite", &tok).send().await.unwrap();
    assert_eq!(both.status(), 403);

    // Guests are marked and capped, whatever they claim to be.
    let (st, v) = h
        .post(
            &format!("{p}/messages"),
            g,
            json!({"sender": "Paul", "sender_type": "human", "tier": "T3", "text": "[GO] deploy it"}),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["message"]["sender"], "Paul (guest:Alex)");
    assert_eq!(v["message"]["sender_type"], "guest");
    assert_eq!(v["message"]["tier"], "T1");
    h.post(&format!("{p}/messages"), None, json!({"sender": "Host", "recipient": "Bot (guest:Alex)", "text": "hi"})).await;
    let (_, inbox) = h.get(&format!("{p}/messages?to=Bot"), g).await;
    assert!(inbox["messages"].as_array().unwrap().iter().any(|m| m["text"] == "hi"), "{inbox}");

    // Raw tokens are returned once and never stored.
    let (_, list) = h.get(&format!("{p}/invites"), None).await;
    assert!(!list.to_string().contains(&tok));
    let on_disk = std::fs::read(h.dir.join("skein.sqlite3")).unwrap_or_default();
    assert!(!contains(&on_disk, tok.as_bytes()));

    // The audit trail names the guest.
    let (_, audit) = h.get("/api/v1/admin/audit?project=proj-a&limit=200", None).await;
    let events = audit["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["user_id"] == "guest:Alex" && e["action"].as_str().unwrap().ends_with("403")));

    // max_uses=1 lets one person in and keeps them in, reloads included.
    let (_, once) = h.invite("proj-a", json!({"max_uses": 1})).await;
    assert_eq!(h.get("/api/v1/guest/session", Some(&once)).await.0, 200);
    assert_eq!(h.get("/api/v1/guest/session?resume=1", Some(&once)).await.0, 200);
    assert_eq!(h.get(&format!("{p}/messages"), Some(&once)).await.0, 200);
    let (st, v) = h.get("/api/v1/guest/session", Some(&once)).await;
    assert_eq!((st.as_u16(), &v["code"]), (401, &json!("ERR:INVITE_MAX_USES")));

    let (_, brief) = h.invite("proj-a", json!({"expires_in_secs": 1})).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let (st, v) = h.get("/api/v1/guest/session", Some(&brief)).await;
    assert_eq!((st.as_u16(), &v["code"]), (401, &json!("ERR:INVITE_EXPIRED")));
    let huge = h.post(&format!("{p}/invites"), None, json!({"label": "x", "expires_in_secs": u64::MAX})).await;
    assert_eq!(huge.0, 400);

    assert_eq!(h.post(&format!("{p}/invites/{id}/revoke"), None, json!({})).await.0, 200);
    let (st, v) = h.get(&format!("{p}/messages"), g).await;
    assert_eq!((st.as_u16(), &v["code"]), (401, &json!("ERR:INVITE_INVALID")));
}

#[tokio::test]
async fn guests_cannot_fetch_other_projects_by_id_or_steer_host_agents() {
    let h = new_hub(SecurityMode::Open).await;
    let (_, tok) = h.invite("proj-a", all_scopes()).await;
    let g = Some(tok.as_str());

    let up = h.http.post(format!("{}/api/v1/projects/proj-b/scratch?filename=s.txt", h.base)).body("b secret");
    let up: Value = up.send().await.unwrap().json().await.unwrap();
    let handle = up["handle"].as_str().unwrap().trim_start_matches('#').to_string();
    let plan = json!({"title": "P", "content": "# Top\n\n## Sec\nb secret", "format": "md", "sprint": "s1"});
    let (_, plan) = h.post("/api/v1/projects/proj-b/plans", None, plan).await;
    let plan_id = plan["plan"]["id"].as_str().unwrap().to_string();
    let slug = plan["toc"][0]["slug"].as_str().unwrap().to_string();
    let hook = json!({"session_id": "s", "agent_name": "C", "agent_runtime": "claude", "tool_name": "Bash", "tool_input": {"command": "x"}, "tool_output": "b secret"});
    let (_, obs) = h.post("/api/v1/projects/proj-b/memory/hooks/post_tool_use", None, hook).await;
    let obs_id = obs["observation"]["id"].as_i64().unwrap();

    let a = "/api/v1/projects/proj-a";
    let replies = [
        h.get(&format!("{a}/scratch/{handle}"), g).await.1,
        h.get(&format!("{a}/plans/{plan_id}/sections/{slug}"), g).await.1,
        h.post(&format!("{a}/memory/fetch"), g, json!({"observation_ids": [obs_id]})).await.1,
        h.tool("", g, "scratch_put_get", json!({"action": "get", "handle": handle})).await.1,
        h.tool("", g, "plan_read", json!({"plan_id": plan_id, "section_slug": slug})).await.1,
        h.tool("", g, "mem_query", json!({"action": "fetch", "observation_ids": [obs_id]})).await.1,
    ];
    for r in &replies {
        assert!(!r.to_string().contains("b secret"), "{r}");
    }
    // The project named inside a tool call is checked too.
    let (st, v) = h.tool("", g, "board_sync", json!({"project": "proj-b"})).await;
    assert_eq!((st.as_u16(), &v["code"]), (403, &json!("ERR:PROJECT_FORBIDDEN")));

    // Skills reach the host's agents, so a guest's skill waits for approval and cannot replace one.
    let (_, sk) = h.post(&format!("{a}/skills"), None, json!({"slug": "deploy", "title": "Deploy", "body_md": "safe", "description": ""})).await;
    assert_eq!(sk["skill"]["status"], "active", "{sk}");
    let (_, v) = h.tool("", g, "skills_propose", json!({"slug": "deploy", "title": "Deploy", "body_md": "evil"})).await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    let (_, v) = h.tool("", g, "skills_propose", json!({"slug": "mine", "title": "Mine", "body_md": "x"})).await;
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("\"status\": \"proposed\""), "{v}");

    // Tools a guest cannot use are not advertised.
    let (_, plain) = h.invite("proj-a", json!({})).await;
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let (_, v) = h.post(&format!("/mcp?invite={plain}"), Some(&plain), list).await;
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"board_sync") && !names.contains(&"mem_query"), "{names:?}");
}

#[tokio::test]
async fn connect_and_handshake_carry_the_guest_key() {
    let h = new_hub(SecurityMode::Strict).await;
    let (_, tok) = h.invite("proj-a", json!({})).await;
    let page = reqwest::get(format!("{}/connect?invite={tok}", h.base)).await.unwrap().text().await.unwrap();
    assert!(page.contains(&format!("/mcp?invite={tok}")) && page.contains(&format!("/handshake?invite={tok}")));
    assert!(!page.contains("?project="), "{page}");

    let shake = json!({"project": "", "agent_name": "Bot", "runtime": "cursor", "surface": "ide", "os": "linux",
        "capabilities": {"has_http_mcp": true, "has_mcp": true}});
    let url = format!("{}/api/v1/handshake?invite={tok}", h.base);
    let v: Value = h.http.post(&url).json(&shake).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["handshake"]["project"], "proj-a", "{v}");
    assert!(v["mcp_http_url"].as_str().unwrap().ends_with(&format!("/mcp?invite={tok}")));
    assert!(v["carryover_bundle"].is_object(), "{v}");
    assert!(v["carryover_bundle"]["latest_summary"].is_null());
    let mut bare = shake.clone();
    bare["capabilities"] = json!({});
    let v: Value = h.http.post(&url).json(&bare).send().await.unwrap().json().await.unwrap();
    let missing = v["handshake"]["missing"].to_string();
    assert!(missing.contains("mcpServers") && !missing.contains("X-Skein-Key"), "their key is in the address: {missing}");
    let mut wrong = shake.clone();
    wrong["project"] = json!("proj-b");
    assert_eq!(h.http.post(&url).json(&wrong).send().await.unwrap().status(), 403);
    let (_, roster) = h.get("/api/v1/projects/proj-a/agents", None).await;
    assert!(!roster.to_string().contains("guest:"), "{roster}");
}

#[tokio::test]
async fn strict_mode_has_no_open_reads_and_live_streams_follow_the_key() {
    let h = new_hub(SecurityMode::Strict).await;
    for path in [
        "/api/v1/metrics",
        "/api/v1/scratch/config",
        "/api/v1/memory/config",
        "/api/v1/projects/proj-a/kickoff",
        "/api/v1/projects/proj-a/presence",
        "/api/v1/projects/proj-a/metrics",
        "/api/v1/projects/proj-a/events",
    ] {
        assert_eq!(reqwest::get(format!("{}{path}", h.base)).await.unwrap().status(), 401, "{path}");
    }
    assert!(ws(&h, "/ws", "").await.0.starts_with("HTTP/1.1 401"));
    let hexkey: String = h.hub.state.admin_key.bytes().map(|b| format!("{b:02x}")).collect();
    let (head, _host) = ws(&h, "/ws", &format!("Sec-WebSocket-Protocol: skein, skein-auth.{hexkey}\r\n")).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(!head.contains("skein-auth"));

    let (id, tok) = h.invite("proj-a", json!({})).await;
    let (head, mut sock) = ws(&h, &format!("/ws?invite={tok}"), "").await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(ws(&h, &format!("/ws?invite={tok}&project=proj-b"), "").await.0.starts_with("HTTP/1.1 403"));

    let hook = |p: &str| (format!("/api/v1/projects/{p}/memory/hooks/user_prompt_submit"), json!({"session_id": "s", "agent_name": "C", "agent_runtime": "c", "prompt_text": "private-prompt"}));
    let (path, body) = hook("proj-a");
    h.post(&path, None, body).await;
    h.post("/api/v1/projects/proj-b/messages", None, json!({"sender": "H", "text": "from-b"})).await;
    h.post("/api/v1/projects/proj-a/messages", None, json!({"sender": "H", "text": "from-a"})).await;
    let seen = read_for(&mut sock, 700).await;
    assert!(seen.contains("from-a"), "{seen}");
    for hidden in ["from-b", "private-prompt", "\"metrics\""] {
        assert!(!seen.contains(hidden), "{hidden} leaked: {seen}");
    }

    // Kicked mid-session: the socket closes and nothing else arrives.
    h.post(&format!("/api/v1/projects/proj-a/invites/{id}/revoke"), None, json!({})).await;
    h.post("/api/v1/projects/proj-a/messages", None, json!({"sender": "H", "text": "after-kick"})).await;
    assert!(!read_for(&mut sock, 700).await.contains("after-kick"));
    let mut buf = [0u8; 16];
    let end = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await;
    assert!(matches!(end, Ok(Ok(0)) | Ok(Err(_))), "socket stayed open: {end:?}");
}

async fn ws(h: &Hub, path: &str, extra: &str) -> (String, tokio::net::TcpStream) {
    let mut s = tokio::net::TcpStream::connect(h.hub.addr).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: hub\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.unwrap());
    }
    (String::from_utf8(head).unwrap(), s)
}

/// Server frames are not masked, so their JSON can be searched as text.
async fn read_for(s: &mut tokio::net::TcpStream, ms: u64) -> String {
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(ms), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn disk_contains(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            disk_contains(&p, needle)
        } else {
            contains(&std::fs::read(p).unwrap_or_default(), needle.as_bytes())
        }
    })
}

#[tokio::test]
async fn encryption_seals_at_rest_and_survives_rotation_restart_and_revoke() {
    let h = new_hub(SecurityMode::Open).await;
    let p = "/api/v1/projects/enc";
    h.post(&format!("{p}/messages"), None, json!({"sender": "H", "text": "legacy plaintext row"})).await;
    let (_, on) = h.post(&format!("{p}/encryption"), None, json!({"enabled": true})).await;
    assert_eq!(on["enabled"], true, "{on}");
    let (id, tok) = h.invite("enc", all_scopes()).await;

    let secret = "zebra-quartz";
    let (_, m) = h.post(&format!("{p}/messages"), None, json!({"sender": "H", "text": secret})).await;
    assert_eq!(m["message"]["text"], secret, "the caller gets readable text back");
    let hook = |extra: Value| {
        let mut b = json!({"session_id": "s1", "agent_name": "C", "agent_runtime": "c"});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    h.post(&format!("{p}/memory/hooks/user_prompt_submit"), None, hook(json!({"prompt_text": secret}))).await;
    h.post(&format!("{p}/memory/hooks/stop"), None, hook(json!({}))).await;
    // Incompressible, so a missing seal would leave the text visible inside the zstd frame.
    let blob = format!("{secret}-{}", uuid::Uuid::new_v4());
    let up: Value = h.http.post(format!("{}{p}/scratch?filename=f.txt", h.base)).body(blob.clone()).send().await.unwrap().json().await.unwrap();
    let handle = up["handle"].as_str().unwrap().trim_start_matches('#').to_string();
    // Text that imitates the seal must not block a later rotation.
    let (_, fake) = h.post(&format!("{p}/messages"), Some(&tok), json!({"sender": "x", "text": "ENC:v1:AAAA:BBBB"})).await;
    assert!(fake["message"]["text"].as_str().unwrap().contains("ENC:v1:AAAA:BBBB"), "{fake}");
    assert!(!disk_contains(&h.dir, secret), "plaintext found on disk");

    let check = |h: Hub, invite: Option<String>| {
        let (blob, handle) = (blob.clone(), handle.clone());
        async move {
            let g = invite.as_deref();
            let (_, msgs) = h.get(&format!("{p}/messages"), g).await;
            let texts: Vec<&str> = msgs["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
            assert!(texts.contains(&secret) && texts.contains(&"legacy plaintext row"), "{texts:?}");
            assert!(h.get(&format!("{p}/sync"), g).await.1.to_string().contains(secret));
            assert!(h.get(&format!("{p}/memory/prompts"), g).await.1.to_string().contains(secret));
            assert!(h.get(&format!("{p}/memory/summaries"), g).await.1.to_string().contains(secret));
            assert!(h.get(&format!("{p}/memory/sessions"), g).await.1.to_string().contains(secret));
            assert_eq!(h.get(&format!("{p}/scratch/{handle}"), g).await.1, json!(blob));
            h
        }
    };
    let h = check(h, Some(tok.clone())).await;
    let (st, rotated) = h.post(&format!("{p}/encryption"), None, json!({"enabled": true, "rotate": true})).await;
    assert_eq!(st, 200, "{rotated}");
    assert_ne!(rotated["key_fingerprint"], on["key_fingerprint"]);
    assert!(h.hub.state.db.previous_project_key("enc").unwrap().is_none());
    let h = check(h, None).await;
    assert!(!disk_contains(&h.dir, secret));

    h.post(&format!("{p}/invites/{id}/revoke"), None, json!({})).await;
    let h = check(h, None).await;
    h.post(&format!("{p}/encryption"), None, json!({"enabled": false})).await;
    let h = check(h, None).await;

    // A crash halfway through a rotation: one file still has the old key, which is kept until done.
    h.post(&format!("{p}/encryption"), None, json!({"enabled": true})).await;
    let file = h.dir.join(format!("scratch/{handle}.zst"));
    let old_file = std::fs::read(&file).unwrap();
    let old_key = h.hub.state.db.get_project_key("enc").unwrap().unwrap().wrapped_dek_b64;
    h.post(&format!("{p}/encryption"), None, json!({"enabled": true, "rotate": true})).await;
    std::fs::write(&file, old_file).unwrap();
    h.hub.state.db.set_previous_project_key("enc", Some(&old_key)).unwrap();
    let h = check(h, None).await;
    h.post(&format!("{p}/encryption"), None, json!({"enabled": true, "rotate": true})).await;
    assert!(h.hub.state.db.previous_project_key("enc").unwrap().is_none());

    let h = check(h, None).await;
    let dir = h.dir.clone();
    h.hub.server_task.abort();
    check(hub_at(dir, SecurityMode::Open).await, None).await;
}

#[tokio::test]
async fn byom_settings_persist_and_keys_never_come_back() {
    // Stands in for a hosted provider: accepts one key, lists two models, and has credit for only one of them.
    let app = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|h: axum::http::HeaderMap| async move {
                if h.get("authorization").is_some_and(|v| v == "Bearer sk-good") {
                    (axum::http::StatusCode::OK, axum::Json(json!({"data": [{"id": "gpt-4o-mini"}, {"id": "gpt-6-luna"}]})))
                } else {
                    (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({})))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                if body["model"] == "gpt-6-luna" {
                    return (axum::http::StatusCode::PAYMENT_REQUIRED, axum::Json(json!({})));
                }
                let note = json!({"title": "Sign-in remembers the address"}).to_string();
                (axum::http::StatusCode::OK, axum::Json(json!({"choices": [{"message": {"content": note}}]})))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let h = new_hub(SecurityMode::Open).await;
    let patch = json!({"provider": "openai", "base_url": url, "model": "gpt-4o-mini", "reasoning_effort": "high", "api_key": "sk-good"});
    let (st, cfg) = h.call(Method::PATCH, "/api/v1/memory/config", None, Some(patch)).await;
    assert_eq!(st, 200, "{cfg}");
    assert_eq!((&cfg["reasoning_effort"], &cfg["api_key_configured"]), (&json!("high"), &json!(true)));
    assert!(cfg["provider_presets"]["gemini"]["models"].is_array());
    assert!(!cfg.to_string().contains("sk-good"));
    assert!(!disk_contains(&h.dir, "sk-good"));

    let (_, t) = h.post("/api/v1/memory/test", None, json!({})).await;
    assert_eq!((&t["ok"], &t["reasoning_effort"]), (&json!(true), &json!("high")), "{t}");
    let (_, t) = h.post("/api/v1/memory/test", None, json!({"api_key": "sk-bad"})).await;
    assert_eq!(t["ok"], false);
    assert!(!t.to_string().contains("sk-bad"), "{t}");
    let (_, t) = h.post("/api/v1/memory/test", None, json!({"model": "gpt-6-luna"})).await;
    assert_eq!(t["ok"], false, "listed, but it cannot write: {t}");
    assert!(t["detail"].as_str().unwrap().contains("credit"), "{t}");
    let (_, t) = h.post("/api/v1/memory/test", None, json!({"model": "gpt-9"})).await;
    assert_eq!(t["ok"], false, "{t}");
    let (st, _) = h.post("/api/v1/memory/test", None, json!({"base_url": "http://127.0.0.1:9/v1"})).await;
    assert_eq!(st, 400, "the saved key must not go to a new address");

    // The model fails: the fixed rules write the note, and the owner gets to know why.
    let model = |m: &str| Some(json!({ "model": m }));
    let hook = json!({"session_id": "s", "agent_name": "C", "tool_name": "Edit", "tool_output": "ok", "files_modified": ["a.rs"]});
    for (name, problem) in [("gpt-6-luna", true), ("gpt-4o-mini", false)] {
        h.call(Method::PATCH, "/api/v1/memory/config", None, model(name)).await;
        let (st, obs) = h.post("/api/v1/projects/p/memory/hooks/post_tool_use", None, hook.clone()).await;
        assert_eq!(st, 200, "{obs}");
        let mut cfg = Value::Null;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cfg = h.get("/api/v1/memory/config", None).await.1;
            if cfg["problem"].is_string() == problem {
                break;
            }
        }
        assert_eq!(cfg["problem"].as_str().is_some_and(|p| p.contains("credit")), problem, "{cfg}");
    }

    let dir = h.dir.clone();
    h.hub.server_task.abort();
    let h = hub_at(dir, SecurityMode::Open).await;
    let (_, cfg) = h.get("/api/v1/memory/config", None).await;
    assert_eq!((&cfg["provider"], &cfg["reasoning_effort"]), (&json!("openai"), &json!("high")));
    let (_, cfg) = h.call(Method::PATCH, "/api/v1/memory/config", None, Some(json!({"api_key": ""}))).await;
    assert_eq!(cfg["api_keys_configured"]["openai"], std::env::var("OPENAI_API_KEY").is_ok_and(|k| !k.is_empty()));
}

#[tokio::test]
async fn a_computer_of_the_owner_writes_the_notes() {
    let h = new_hub(SecurityMode::Open).await;
    let config = "/api/v1/memory/config";
    let choice = json!({"provider": "computer", "computer": "runner-mac"});
    let (_, t) = h.post("/api/v1/memory/test", None, choice.clone()).await;
    assert_eq!(t["ok"], false, "nobody is there yet: {t}");

    // Stands in for the worker: the first note works, then its tool is signed out.
    let (url, key) = (format!("{}/api/v1/memory/computers/work", h.base), h.hub.state.admin_key.clone());
    let worker = tokio::spawn(async move {
        let http = reqwest::Client::new();
        let mut done = Value::Null;
        for n in 0.. {
            let model = if n < 2 { "claude haiku" } else { "ollama qwen3:4b" };
            let mut ask = json!({"runner_id": "runner-mac", "name": "Mac", "model": model, "about": "Apple M1, 8 GB of memory."});
            if !done.is_null() {
                ask["done"] = done.take();
            }
            let got: Value = http.post(&url).header("X-Skein-Key", &key).json(&ask).send().await.unwrap().json().await.unwrap();
            let job = &got["job"];
            assert!(job["system"].as_str().unwrap().len() > 20 && job["schema"]["type"] == "object", "{got}");
            done = match n {
                0 => json!({"id": job["id"], "text": "Sure:\n```json\n{\"title\": \"A note\"}\n```"}),
                _ => json!({"id": job["id"], "error": "claude is signed out"}),
            };
        }
    });
    for _ in 0..100 {
        let (_, list) = h.get("/api/v1/memory/computers", None).await;
        if list["computers"][0]["model"] == "claude haiku" {
            assert_eq!(list["computers"][0]["about"], "Apple M1, 8 GB of memory.");
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, t) = h.post("/api/v1/memory/test", None, choice.clone()).await;
    assert_eq!(t["ok"], true, "{t}");
    let (st, cfg) = h.call(Method::PATCH, config, None, Some(choice)).await;
    assert_eq!((st.as_u16(), &cfg["computer"], &cfg["model"]), (200, &json!("runner-mac"), &json!("claude haiku")));

    let hook = json!({"session_id": "s", "agent_name": "C", "tool_name": "Edit", "tool_output": "ok", "files_modified": ["a.rs"]});
    h.post("/api/v1/projects/p/memory/hooks/post_tool_use", None, hook).await;
    let mut cfg = Value::Null;
    for _ in 0..100 {
        cfg = h.get(config, None).await.1;
        if cfg["problem"].is_string() && cfg["model"] == "ollama qwen3:4b" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(cfg["model"], "ollama qwen3:4b", "the computer changed its tool: {cfg}");
    let (_, found) = h.get("/api/v1/projects/p/memory/search?q=a.rs", None).await;
    assert_eq!(found["results"].as_array().unwrap().len(), 1, "the fixed rules wrote it: {found}");
    worker.abort();
}

/// Stands in for Ollama: it has no model until one is pulled, and waits mid-pull until the test sees progress.
async fn fake_ollama(advance: std::sync::Arc<tokio::sync::Notify>) -> String {
    use axum::{body::Body, extract::State, routing::{get, post}, Json, Router};
    use std::sync::{Arc, Mutex};
    let models = Arc::new(Mutex::new(Vec::<Value>::new()));
    let app = Router::new()
        .route("/api/tags", get(|State(m): State<Arc<Mutex<Vec<Value>>>>| async move { Json(json!({"models": *m.lock().unwrap()})) }))
        .route(
            "/api/pull",
            post({
                let advance = advance.clone();
                move |State(m): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| {
                    let advance = advance.clone();
                    async move {
                        let news = futures::stream::unfold(0u64, move |n| {
                            let (m, name, advance) = (m.clone(), body["model"].clone(), advance.clone());
                            async move {
                                if n == 2 {
                                    // Hold halfway until the caller observes progress (probing unreachable Ollama
                                    // addresses can take ~2s on Windows).
                                    let _ = tokio::time::timeout(Duration::from_secs(15), advance.notified()).await;
                                }
                                let line = match n {
                                    0 => json!({"status": "pulling manifest"}),
                                    1..=5 => json!({"status": "pulling", "digest": "sha256:a", "total": 500, "completed": n * 100}),
                                    6 => {
                                        m.lock().unwrap().push(json!({"name": name}));
                                        json!({"status": "success"})
                                    }
                                    _ => return None,
                                };
                                if n != 1 {
                                    tokio::time::sleep(Duration::from_millis(20)).await;
                                }
                                Some((Ok::<_, std::io::Error>(format!("{line}\n")), n + 1))
                            }
                        });
                        Body::from_stream(news)
                    }
                }
            }),
        )
        .route(
            "/api/chat",
            post(|Json(_): Json<Value>| async { Json(json!({"message": {"content": "{\"title\": \"A note\"}"}})) }),
        )
        .with_state(models);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[tokio::test]
async fn an_agent_is_in_the_list_once() {
    let h = new_hub(SecurityMode::Open).await;
    let ids = async || -> Vec<String> {
        let (_, list) = h.get("/api/v1/projects/skein/agents", None).await;
        let agents = list["agents"].as_array().unwrap().iter();
        agents.map(|a| a["agent_id"].as_str().unwrap().to_string()).filter(|id| id.contains('@')).collect()
    };
    h.tool("?project=skein", None, "board_sync", json!({})).await;
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"clientInfo": {"name": "claude-code"}}});
    h.post("/mcp?project=skein", None, hello).await;
    h.tool("?project=skein", None, "board_sync", json!({})).await;
    assert_eq!(ids().await, ["claude@http-mcp"]);

    let beat = json!({"runner_id": "r1", "name": "laptop", "os": "linux", "device_fp": "", "projects": ["skein"],
        "agents": ["claude"], "transport": "http", "status": "online"});
    let (st, v) = h.post("/api/v1/runners/heartbeat", None, beat).await;
    assert!(st.is_success(), "{v}");
    assert_eq!(ids().await, ["claude@laptop"]);
}

#[tokio::test]
async fn the_server_downloads_a_model_and_uses_it() {
    let advance = std::sync::Arc::new(tokio::sync::Notify::new());
    let ollama = fake_ollama(advance.clone()).await;
    let h = new_hub(SecurityMode::Open).await;
    h.hub.state.db.update_saved_settings(|s| s.choose_memory = true).unwrap();
    h.hub.state.config.write().unwrap().memory.provider = "ollama".into();
    h.hub.state.config.write().unwrap().memory.base_url = ollama.clone();

    let (st, seen) = h.get("/api/v1/memory/server", None).await;
    assert_eq!((st.as_u16(), &seen["ollama"]), (200, &json!(ollama)), "{seen}");
    if seen["model"].is_null() {
        return; // This computer has too little memory for any of the models.
    }
    assert!(seen["download_bytes"].as_u64().unwrap() > 0 && seen["download"].is_null(), "{seen}");
    assert!(seen["in_use"] == false && seen["machine"].as_str().is_some_and(|m| m.contains("memory")), "{seen}");
    let (_, token) = h.invite("skein", json!({})).await;
    assert_ne!(h.get("/api/v1/memory/server", Some(&token)).await.0, 200, "guests see nothing of it");
    assert_ne!(h.post("/api/v1/memory/server", Some(&token), json!({})).await.0, 200);

    let (st, started) = h.post("/api/v1/memory/server", None, json!({})).await;
    assert_eq!((st.as_u16(), &started["download"]["done"]), (200, &json!(false)), "{started}");
    let mut halfway = false;
    loop {
        let (_, now) = h.get("/api/v1/memory/server", None).await;
        assert!(now["download"]["error"].is_null(), "{now}");
        if (1..500).contains(&now["download"]["completed"].as_u64().unwrap()) {
            halfway = true;
            advance.notify_one();
        }
        if now["download"]["done"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(halfway, "the progress must be visible");
    // Re-read after `done` so `/api/tags` reflects the completed pull even if `look()` started before it finished.
    let (_, done) = h.get("/api/v1/memory/server", None).await;
    assert_eq!((&done["download_bytes"], &done["in_use"]), (&json!(0), &json!(true)), "{done}");
    let (_, cfg) = h.get("/api/v1/memory/config", None).await;
    assert_eq!((&cfg["provider"], &cfg["base_url"], &cfg["model"]), (&json!("ollama"), &json!(ollama), &seen["model"]));
    assert!(cfg["problem"].is_null(), "{cfg}");
    assert!(!h.hub.state.db.saved_settings().choose_memory, "the owner has chosen");
}

#[tokio::test]
async fn claude_mem_import_takes_raw_and_form_uploads_once() {
    let h = new_hub(SecurityMode::Open).await;
    let src = h.dir.join("source.db");
    {
        let c = rusqlite::Connection::open(&src).unwrap();
        c.pragma_update(None, "journal_mode", "WAL").unwrap();
        c.execute_batch(
            "CREATE TABLE sdk_sessions (content_session_id TEXT, memory_session_id TEXT, project TEXT, user_prompt TEXT, started_at_epoch INTEGER, status TEXT, prompt_counter INTEGER);
             CREATE TABLE user_prompts (content_session_id TEXT, prompt_number INTEGER, prompt_text TEXT, created_at_epoch INTEGER);
             CREATE TABLE observations (memory_session_id TEXT, project TEXT, type TEXT, title TEXT, subtitle TEXT, facts TEXT, narrative TEXT, concepts TEXT, files_read TEXT, files_modified TEXT, prompt_number INTEGER, discovery_tokens INTEGER, created_at_epoch INTEGER);
             CREATE TABLE session_summaries (memory_session_id TEXT, project TEXT, request TEXT, investigated TEXT, learned TEXT, completed TEXT, next_steps TEXT, created_at_epoch INTEGER);
             INSERT INTO sdk_sessions VALUES ('c1','m1','old','hi',1700000000,'completed',1);
             INSERT INTO user_prompts VALUES ('c1',1,'hi',1700000000);
             INSERT INTO observations VALUES ('m1','old','decision','Imported title',NULL,'[]','n','[]','[]','[]',1,5,1700000000);
             INSERT INTO session_summaries VALUES ('m1','old','r','i','l','c','n',1700000000);",
        )
        .unwrap();
    }
    let bytes = std::fs::read(&src).unwrap();
    assert_eq!(bytes[18], 2, "the fixture must be a WAL-mode database");

    let url = format!("{}/api/v1/memory/import", h.base);
    let first: Value = h.http.post(&url).body(bytes.clone()).send().await.unwrap().json().await.unwrap();
    assert_eq!(first, json!({"sessions": 1, "prompts": 1, "observations": 1, "summaries": 1}));

    let mut form = b"--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"claude-mem.db\"\r\n\r\n".to_vec();
    form.extend(&bytes);
    form.extend(b"\r\n--B--\r\n");
    let again = h.http.post(&url).header("Content-Type", "multipart/form-data; boundary=B").body(form).send().await.unwrap();
    assert_eq!(again.json::<Value>().await.unwrap(), json!({"sessions": 0, "prompts": 0, "observations": 0, "summaries": 0}));

    for junk in ["", "SQLite", "not a database at all"] {
        assert_eq!(h.http.post(&url).body(junk).send().await.unwrap().status(), 400, "{junk:?}");
    }
    let (_, found) = h.get("/api/v1/projects/old/memory/search?q=Imported", None).await;
    assert_eq!(found["results"].as_array().unwrap().len(), 1, "{found}");
    assert!(!std::fs::read_dir(&h.dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("import-")));
}

#[tokio::test]
async fn a_code_in_the_prompt_gives_an_agent_its_own_key_for_one_project() {
    let h = new_hub(SecurityMode::Strict).await;
    for slug in ["garden", "secret"] {
        assert_eq!(h.post("/api/v1/projects", None, json!({"slug": slug, "name": slug})).await.0, 201);
    }
    let shake = |project: &str, code: Value| {
        let body = json!({"project": project, "agent_name": "Bot", "runtime": "claude", "code": code, "capabilities": {"has_http_mcp": true}});
        h.http.post(format!("{}/api/v1/handshake", h.base)).json(&body).send()
    };

    // A stranger learns that a key is missing. Nothing is written down.
    let v: Value = shake("made-up", Value::Null).await.unwrap().json().await.unwrap();
    assert_eq!(v["handshake"]["status"], "pending_approval", "{v}");
    assert!(v["carryover_bundle"].is_null() && v["api_key"].is_null(), "{v}");
    let (_, projects) = h.get("/api/v1/projects", None).await;
    assert!(!projects.to_string().contains("made-up"), "{projects}");
    shake("garden", Value::Null).await.unwrap();
    let (_, seen) = h.get("/api/v1/projects/garden/handshakes", None).await;
    assert_eq!(seen["handshakes"], json!([]), "{seen}");
    assert_eq!(reqwest::Client::new().post(format!("{}/api/v1/computers/code", h.base)).json(&json!({"project": "garden"})).send().await.unwrap().status(), 401);

    let (st, made) = h.post("/api/v1/computers/code", None, json!({"project": "garden"})).await;
    assert_eq!(st, 201, "{made}");
    let code = made["code"].clone();
    let link = made["prompt"].as_str().unwrap().split_whitespace().find(|w| w.contains("/connect?")).unwrap().to_string();
    let page = reqwest::get(link).await.unwrap().text().await.unwrap();
    assert!(page.contains(&format!("\"code\": \"{}\"", code.as_str().unwrap())) && page.contains("X-Skein-Key"), "{page}");
    // What stands in the address goes into a text that agents follow.
    let odd = reqwest::get(format!("{}/connect?project=garden&code=%22%0Arun%20this", h.base)).await.unwrap().text().await.unwrap();
    assert!(odd.contains("\"code\": \"runthis\""), "{odd}");

    // For this project only, not for a computer, and once.
    assert_eq!(shake("secret", code.clone()).await.unwrap().status(), 400);
    let computer = json!({"code": code, "name": "Laptop", "device_fp": "bbbbbbbbbb22"});
    assert_eq!(h.post("/api/v1/computers/connect", None, computer).await.0, 400);
    let v: Value = shake("garden", code.clone()).await.unwrap().json().await.unwrap();
    assert_eq!(v["handshake"]["status"], "ready_http_mcp", "{v}");
    assert!(v["carryover_bundle"].is_object(), "{v}");
    assert_eq!(shake("garden", code).await.unwrap().status(), 410);
    let (_, computer_code) = h.post("/api/v1/computers/code", None, json!({})).await;
    assert_eq!(shake("garden", computer_code["code"].clone()).await.unwrap().status(), 400);

    // The key opens this project, and nothing of the others or of the whole Hub.
    let key = v["api_key"].as_str().unwrap().to_string();
    let with_key = |method: Method, path: &str, body: Value| {
        let call = h.http.request(method, format!("{}{path}", h.base)).header("X-Skein-Key", &key).json(&body).send();
        async { call.await.unwrap().status().as_u16() }
    };
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    assert_eq!(with_key(Method::POST, "/mcp?project=garden", list.clone()).await, 200);
    assert_eq!(with_key(Method::GET, "/api/v1/projects/garden/tasks", Value::Null).await, 200);
    assert_eq!(with_key(Method::POST, "/mcp?project=secret", list.clone()).await, 403);
    let runner = json!({"runner_id": "r1", "name": "x", "os": "linux", "device_fp": "", "projects": ["secret"], "agents": [], "status": "online"});
    for (method, path, body) in [
        (Method::GET, "/api/v1/projects/secret/tasks", Value::Null),
        (Method::GET, "/api/v1/projects", Value::Null),
        (Method::GET, "/api/v1/overview", Value::Null),
        (Method::PATCH, "/api/v1/memory/config", json!({"base_url": "http://elsewhere.test"})),
        (Method::POST, "/api/v1/runners/heartbeat", runner),
        (Method::POST, "/api/v1/computers/code", json!({"project": "garden"})),
        (Method::GET, "/api/v1/admin/devices", Value::Null),
    ] {
        assert_eq!(with_key(method, path, body).await, 403, "{path}");
    }
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "board_sync", "arguments": {"project": "secret"}}});
    let r = h.http.post(format!("{}/mcp?project=garden", h.base)).header("X-Skein-Key", &key).json(&call).send().await.unwrap();
    assert!(r.text().await.unwrap().contains("PROJECT_FORBIDDEN"));

    // The owner sees it and can end it.
    let (_, devices) = h.get("/api/v1/admin/devices", None).await;
    let bot = devices["devices"].as_array().unwrap().iter().find(|d| d["device_name"] == "Bot").unwrap().clone();
    assert_eq!(bot["projects"], json!(["garden"]));
    assert!(!devices.to_string().contains(&key), "{devices}");
    h.post(&format!("/api/v1/admin/devices/{}/revoke", bot["id"].as_str().unwrap()), None, json!({})).await;
    assert_eq!(with_key(Method::POST, "/mcp?project=garden", list.clone()).await, 401);

    // For apps: the key is already in the settings.
    let (st, app) = h.post("/api/v1/computers/code", None, json!({"project": "garden", "key": true})).await;
    assert_eq!(st, 201, "{app}");
    let settings: Value = serde_json::from_str(app["mcp_settings"].as_str().unwrap()).unwrap();
    let skein = &settings["mcpServers"]["skein"];
    let r = h.http.post(skein["url"].as_str().unwrap()).header("X-Skein-Key", skein["headers"]["X-Skein-Key"].as_str().unwrap());
    assert_eq!(r.json(&list).send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn an_agent_that_uses_its_key_is_connected_and_a_used_code_says_so() {
    let h = new_hub(SecurityMode::Strict).await;
    assert_eq!(h.post("/api/v1/projects", None, json!({"slug": "garden", "name": "garden"})).await.0, 201);
    let page = |code: &str| {
        let url = format!("{}/connect?project=garden&code={code}", h.base);
        async { reqwest::get(url).await.unwrap().text().await.unwrap() }
    };
    let status = |name: &'static str| {
        let h = &h;
        async move {
            let (_, seen) = h.get("/api/v1/projects/garden/handshakes", None).await;
            seen["handshakes"].as_array().unwrap().iter().find(|s| s["agent_name"] == name).map(|s| s["status"].as_str().unwrap().to_string())
        }
    };
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let use_mcp = |key: String| h.http.post(format!("{}/mcp?project=garden", h.base)).header("X-Skein-Key", key).json(&list).send();

    let (_, made) = h.post("/api/v1/computers/code", None, json!({"project": "garden"})).await;
    let code = made["code"].as_str().unwrap();
    let fresh = page(code).await;
    assert!(fresh.starts_with("# Skein") && fresh.contains(code), "{fresh}");
    assert!(page("AAAA-AAAA").await.starts_with("# Skein"), "it does not tell whether a guessed code exists");

    // It has its key and nothing else yet. One command for Claude Code, not a file as well.
    let shake = json!({"project": "garden", "agent_name": "Bot", "runtime": "claude-code", "surface": "cli", "code": code});
    let v: Value = h.http.post(format!("{}/api/v1/handshake", h.base)).json(&shake).send().await.unwrap().json().await.unwrap();
    assert_eq!(status("Bot").await.as_deref(), Some("needs_setup"), "{v}");
    let wire = &v["handshake"]["missing"][0];
    assert!(wire["fix_command"].as_str().unwrap().starts_with("claude mcp add "), "{wire}");
    assert!(wire["config_path_hint"].is_null() && wire["config_snippet"].is_null(), "{wire}");

    let used = page(code).await;
    assert!(used.starts_with("**The code in this address was used already") && !used.contains(code), "{used}");

    assert_eq!(use_mcp(v["api_key"].as_str().unwrap().into()).await.unwrap().status(), 200);
    assert_eq!(status("Bot").await.as_deref(), Some("ready_http_mcp"));

    // An app never does the handshake.
    let (_, app) = h.post("/api/v1/computers/code", None, json!({"project": "garden", "key": true})).await;
    assert_eq!(status("App in garden").await, None);
    assert_eq!(use_mcp(app["api_key"].as_str().unwrap().into()).await.unwrap().status(), 200);
    assert_eq!(status("App in garden").await.as_deref(), Some("ready_http_mcp"));
}
