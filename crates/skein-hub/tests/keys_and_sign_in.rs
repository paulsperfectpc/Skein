//! Who gets a key, what a key for some projects opens, and that a sign-in belongs to the browser that began it.

use axum::{routing::{get, post}, Json, Router};
use reqwest::{header::{LOCATION, SET_COOKIE}, redirect::Policy, Client, Method, Response, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    test_dir::TestDir,
};
use skein_hub::{start_hub, RunningHub};

struct Hub {
    hub: RunningHub,
    base: String,
    _dir: TestDir,
}

type Header<'a> = Option<(&'static str, &'a str)>;

impl Hub {
    async fn new(label: &str, mode: SecurityMode) -> Self {
        let dir = TestDir::new(label);
        let mut cfg = SkeinConfig::default();
        cfg.hub.http_addr = "127.0.0.1:0".to_string();
        cfg.hub.manage_local_nats = false;
        cfg.hub.data_dir = dir.display().to_string();
        cfg.memory.provider = "deterministic".to_string();
        cfg.security.mode = mode;
        let hub = start_hub(cfg).await.unwrap();
        Self { base: format!("http://{}", hub.addr), hub, _dir: dir }
    }

    /// The owner's id, and their cookie.
    fn owner(&self) -> (String, String) {
        let pw = hash_password("owner-test-password").unwrap();
        let alex = self.hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
        let (_, token) = self.hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
        (alex.id, format!("skein_session={token}"))
    }

    async fn call(&self, who: Header<'_>, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = Client::new().request(method, format!("{}{path}", self.base)).header("Origin", &self.base);
        if let Some((name, value)) = who {
            req = req.header(name, value);
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }

    /// A key for these projects, for the computer with this fingerprint.
    async fn key(&self, owner: Header<'_>, fp: &str, projects: &[&str]) -> String {
        let body = json!({"device_name": "Laptop", "agent_runtime": "claude-code", "device_fp": fp, "public_nkey": "UABC"});
        let (status, r) = self.call(owner, Method::POST, "/api/v1/auth/enroll", body).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{r}");
        let path = format!("/api/v1/admin/devices/{}/approve", r["enrollment_id"].as_str().unwrap());
        let (status, r) = self.call(owner, Method::POST, &path, json!({"projects": projects, "wire_tier": "T1", "allow_t3": false})).await;
        assert_eq!(status, StatusCode::OK, "{r}");
        r["api_key"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn only_the_owner_puts_a_computer_on_the_list() {
    let hub = Hub::new("enroll", SecurityMode::Strict).await;
    let (_, cookie) = hub.owner();
    let owner: Header = Some(("Cookie", &cookie));
    let body = |name: &str| json!({"device_name": name, "agent_runtime": "claude-code", "device_fp": "fp-1", "public_nkey": "UABC"});
    let enroll = "/api/v1/auth/enroll";
    assert_eq!(hub.call(None, Method::POST, enroll, body("Stranger")).await.0, StatusCode::UNAUTHORIZED);
    for name in ["", "  ", &"x".repeat(65)] {
        assert_eq!(hub.call(owner, Method::POST, enroll, body(name)).await.0, StatusCode::BAD_REQUEST, "{name:?}");
    }
    assert!(hub.hub.state.db.list_devices().unwrap().is_empty());
    assert_eq!(hub.call(owner, Method::POST, enroll, body(&"ü".repeat(64))).await.0, StatusCode::ACCEPTED);
    assert_eq!(hub.hub.state.db.list_devices().unwrap().len(), 1);
}

#[tokio::test]
async fn a_key_for_one_project_opens_nothing_of_the_whole_hub() {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let hub = Hub::new("some_projects", SecurityMode::Strict).await;
    let (_, cookie) = hub.owner();
    let owner: Header = Some(("Cookie", &cookie));
    for slug in ["garden", "secret"] {
        assert!(hub.call(owner, Method::POST, "/api/v1/projects", json!({"slug": slug, "name": slug})).await.0.is_success());
    }
    let key = hub.key(owner, "aaaaaaaaaa11", &["garden"]).await;
    let laptop: Header = Some(("X-Skein-Key", &key));

    for path in ["overview", "metrics", "memory/config", "scratch/config", "wire/config", "conversations/config"] {
        let path = format!("/api/v1/{path}");
        assert_eq!(hub.call(laptop, Method::GET, &path, Value::Null).await.0, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(hub.call(owner, Method::GET, &path, Value::Null).await.0, StatusCode::OK, "{path}");
    }
    for (method, path) in [(Method::PATCH, "memory/config"), (Method::PATCH, "scratch/config"), (Method::POST, "memory/test")] {
        let (status, r) = hub.call(laptop, method, &format!("/api/v1/{path}"), json!({"max_size": "1GB"})).await;
        assert!(status.is_client_error(), "{path}: {r}");
    }
    let (status, r) = hub.call(laptop, Method::GET, "/api/v1/projects", Value::Null).await;
    assert_eq!((status, r["projects"].as_array().unwrap().len(), &r["projects"][0]["slug"]), (StatusCode::OK, 1, &json!("garden")));
    assert_eq!(hub.call(laptop, Method::GET, "/api/v1/projects/garden/messages", Value::Null).await.0, StatusCode::OK);

    // Its worker gets what waits in its project, whatever it asks for.
    for slug in ["garden", "secret"] {
        let ask = json!({"target_agent": "claude", "prompt": format!("for {slug}"), "sprint": "s1", "requested_by": "Alex"});
        assert!(hub.call(owner, Method::POST, &format!("/api/v1/projects/{slug}/wake"), ask).await.0.is_success());
    }
    let beat = |runner: &str| json!({"runner_id": runner, "name": "Laptop", "os": "macos", "device_fp": "aaaaaaaaaa11",
        "projects": ["*"], "agents": ["claude"], "transport": "http", "status": "online"});
    // Its owner turned Claude on for both projects: the key is what keeps the other project's work away.
    for slug in ["garden", "secret"] {
        hub.hub.state.db.switch_agents("runner-aaaaaaaaaa", slug, &[("claude".to_string(), true)].into()).unwrap();
    }
    let (status, r) = hub.call(laptop, Method::POST, "/api/v1/runners/heartbeat", beat("runner-aaaaaaaaaa")).await;
    assert_eq!((status, &r["runner"]["projects"]), (StatusCode::OK, &json!(["garden"])), "{r}");
    let waiting = r["pending_wakes"].to_string();
    assert!(waiting.contains("for garden") && !waiting.contains("for secret"), "{r}");
    assert_eq!(hub.call(laptop, Method::POST, "/api/v1/runners/heartbeat", beat("runner-of-somebody")).await.0, StatusCode::FORBIDDEN);

    // And its live line hears of nothing else.
    let line = |query: &str| {
        let mut req = format!("{}/ws{query}", hub.base.replace("http", "ws")).into_client_request().unwrap();
        req.headers_mut().insert("x-skein-key", key.parse().unwrap());
        tokio_tungstenite::connect_async(req)
    };
    assert!(line("").await.is_err());
    let (mut live, _) = line("?project=garden").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    hub.hub.state.emit_event("people_updated", "global", json!({"n": 1}));
    hub.hub.state.emit_event("message", "secret", json!({"n": 2}));
    hub.hub.state.emit_event("message", "garden", json!({"n": 3}));
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(message)) = live.next().await {
            if let Message::Text(text) = message {
                return serde_json::from_str::<Value>(&text).unwrap();
            }
        }
        panic!("the line ended");
    });
    assert_eq!(first.await.expect("its own project")["data"]["n"], 3);
}

/// Before the set-up a Hub in open mode takes everybody for the owner.
#[tokio::test]
async fn what_was_there_before_the_set_up_opens_nothing_afterwards() {
    let hub = Hub::new("before_setup", SecurityMode::Open).await;
    let db = &hub.hub.state.db;
    assert!(hub.call(None, Method::POST, "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());
    let key = hub.key(None, "bbbbbbbbbb22", &["*"]).await;
    let early: Header = Some(("X-Skein-Key", &key));
    let beat = json!({"runner_id": "runner-bbbbbbbbbb", "name": "Laptop", "os": "linux", "device_fp": "bbbbbbbbbb22",
        "projects": ["garden"], "agents": ["claude"], "transport": "http", "status": "online"});
    assert!(hub.call(early, Method::POST, "/api/v1/runners/heartbeat", beat.clone()).await.0.is_success());
    assert!(db.list_wake_runners(None).unwrap()[0].can_wake());
    let ask = json!({"target_agent": "codex@studio", "prompt": "wait for the owner's computer", "sprint": "s1", "requested_by": "Alex"});
    assert!(hub.call(None, Method::POST, "/api/v1/projects/garden/wake", ask).await.0.is_success());

    let (_, cookie) = hub.owner();
    for path in ["/api/v1/projects", "/api/v1/projects/garden/messages"] {
        assert_eq!(hub.call(early, Method::GET, path, Value::Null).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    assert_eq!(hub.call(early, Method::POST, "/api/v1/runners/heartbeat", beat).await.0, StatusCode::UNAUTHORIZED);
    assert!(!db.list_wake_runners(None).unwrap()[0].can_wake());
    assert!(db.list_wake_requests("garden", 10).unwrap().iter().all(|w| w.status == "failed"));

    // The owner connects computers as always.
    let owner: Header = Some(("Cookie", &cookie));
    let key = hub.key(owner, "cccccccccc33", &["*"]).await;
    assert_eq!(hub.call(Some(("X-Skein-Key", &key)), Method::GET, "/api/v1/projects", Value::Null).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_sign_in_ends_in_the_browser_that_began_it() {
    let provider = Router::new()
        .route("/login/oauth/access_token", post(|| async { Json(json!({"access_token": "gho_test"})) }))
        .route("/user", get(|| async { Json(json!({"id": 4242, "login": "alexdev"})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let github = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, provider).await });
    std::env::set_var("SKEIN_OAUTH_GITHUB_WEB", &github);
    std::env::set_var("SKEIN_OAUTH_GITHUB_API", &github);

    let hub = Hub::new("oauth_browser", SecurityMode::Strict).await;
    let (alex, cookie) = hub.owner();
    let owner: Header = Some(("Cookie", &cookie));
    hub.hub.state.db.link_user_identity(&alex, "github", "4242", "alexdev").unwrap();
    let settings = json!({"enabled": true, "client_id": "id", "secret": "secret"});
    assert_eq!(hub.call(owner, Method::PUT, "/api/v1/settings/sign-in/github", settings).await.0, StatusCode::OK);

    let browser = Client::builder().redirect(Policy::none()).build().unwrap();
    let go = |path: String, cookie: Option<String>| {
        let mut req = browser.get(if path.starts_with("http") { path } else { format!("{}{path}", hub.base) });
        if let Some(cookie) = cookie {
            req = req.header("Cookie", cookie);
        }
        async move { req.send().await.unwrap() }
    };
    let cookie_of = |r: &Response, name: &str| {
        r.headers().get_all(SET_COOKIE).iter().filter_map(|v| v.to_str().ok()?.split(';').next()).find(|c| c.starts_with(name)).map(str::to_string)
    };
    let place = |r: &Response| r.headers()[LOCATION].to_str().unwrap().to_string();
    let state_in = |url: &str| reqwest::Url::parse(url).unwrap().query_pairs().find(|(k, _)| k == "state").unwrap().1.to_string();
    let start = "/api/v1/auth/github/start";
    let back = |state: &str| format!("/api/v1/auth/github/callback?code=c&state={state}");

    let begun = go(start.into(), None).await;
    let mine = cookie_of(&begun, "skein_oauth=").expect("the browser gets a cookie");
    let state = state_in(&place(&begun));
    let other = cookie_of(&go(start.into(), None).await, "skein_oauth=").unwrap();
    assert_ne!(mine, other);
    for wrong in [None, Some(other.clone()), Some("skein_oauth=".into())] {
        let refused = go(back(&state), wrong.clone()).await;
        assert!(place(&refused).contains("sign_in_error"), "{wrong:?}");
        assert!(cookie_of(&refused, "skein_session=").is_none(), "{wrong:?}");
    }
    assert_eq!(go(format!("{start}?flow={state}"), Some(other)).await.status(), StatusCode::FORBIDDEN);

    // A second tab does not end the first one.
    let tab = go(start.into(), Some(mine.clone())).await;
    assert_eq!(cookie_of(&tab, "skein_oauth=").as_ref(), Some(&mine));
    for state in [state, state_in(&place(&tab))] {
        assert!(cookie_of(&go(back(&state), Some(mine.clone())).await, "skein_session=").is_some());
        assert!(place(&go(back(&state), Some(mine.clone())).await).contains("sign_in_error"), "once only");
    }

    // What nobody finished in time is forgotten.
    let flows = &hub.hub.state.auth.oauth_flows;
    assert_eq!(flows.read().unwrap().len(), 1);
    flows.write().unwrap().values_mut().for_each(|f| f.expires_at = 0);
    go(start.into(), None).await;
    assert_eq!(flows.read().unwrap().len(), 1);
    // Anybody can begin one and never come back, so the list has an end.
    let one = flows.read().unwrap().values().next().unwrap().clone();
    let most = skein_hub::auth_routes::OPEN_SIGN_INS;
    flows.write().unwrap().extend((0..most).map(|n| (n.to_string(), one.clone())));
    go(start.into(), None).await;
    assert_eq!(flows.read().unwrap().len(), most);

    // Opened at the address at home, it goes on at the public one, where the provider sends people back to.
    hub.hub.state.access_shield.policy.write().unwrap().public_url = "http://hub.example".into();
    let moved = go(start.into(), None).await;
    let url = place(&moved);
    assert!(url.starts_with("http://hub.example/api/v1/auth/github/start?flow="), "{url}");
    assert!(cookie_of(&moved, "skein_oauth=").is_none());
    // A Hub behind a proxy may never see that address, and goes on the second time.
    let begun = go(url.replace("http://hub.example", &hub.base), None).await;
    assert!(place(&begun).starts_with(&github) && cookie_of(&begun, "skein_oauth=").is_some());
}

/// What opens the Hub does not lie beside what it opens. Files of an older version move, and keep their content.
#[tokio::test]
async fn an_older_hubs_keys_move_and_its_readable_files_can_go() {
    let dir = TestDir::made("older_files");
    let data = dir.join("hub");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("admin.key"), "skn_an-older-admin-key").unwrap();
    std::fs::write(data.join("email_config.json"), "{}").unwrap();
    std::fs::write(data.join(".skein-restore-left-over.db"), "somebody's notes").unwrap();
    // The name an import had up to 3.0.1.
    std::fs::write(data.join("import-0f0f0f0f.db"), "somebody's notes").unwrap();
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = data.display().to_string();
    let hub = start_hub(cfg).await.unwrap();
    assert_eq!(hub.state.admin_key, "skn_an-older-admin-key");
    assert!(hub.state.key_dir.join("admin.key").exists() && hub.state.key_dir != data);
    for gone in ["admin.key", "nats.token", "nats-server.conf", ".skein-restore-left-over.db", "import-0f0f0f0f.db"] {
        assert!(!data.join(gone).exists(), "{gone}");
    }

    let hub = Hub { base: format!("http://{}", hub.addr), hub, _dir: dir };
    let admin: Header = Some(("X-Skein-Key", "skn_an-older-admin-key"));
    let status = "/api/v1/settings/encryption";
    assert_eq!(hub.call(admin, Method::GET, status, Value::Null).await.1["plaintext_backup_present"], true);
    let (code, r) = hub.call(admin, Method::POST, &format!("{status}/remove-plaintext"), json!({"confirm": true})).await;
    assert!(code.is_success(), "{r}");
    assert!(!data.join("email_config.json").exists());
    assert_eq!(hub.call(admin, Method::GET, status, Value::Null).await.1["plaintext_backup_present"], false);
}

#[tokio::test]
async fn a_new_password_signs_the_other_browsers_out_and_a_planted_cookie_signs_nobody_in() {
    let hub = Hub::new("new_password", SecurityMode::Strict).await;
    let (id, here) = hub.owner();
    let (_, other) = hub.hub.state.db.create_web_session(&id, "somebody else", "127.0.0.1").unwrap();
    let other = format!("skein_session={other}");
    let me = |cookie: String| {
        let hub = &hub;
        async move { hub.call(Some(("Cookie", &cookie)), Method::GET, "/api/v1/me", Value::Null).await.0 }
    };
    assert_eq!(me(other.clone()).await, StatusCode::OK);
    let body = json!({"current": "owner-test-password", "new": "another-test-password"});
    let (code, r) = hub.call(Some(("Cookie", &here)), Method::POST, "/api/v1/me/password", body).await;
    assert!(code.is_success(), "{r}");
    assert_eq!((me(here.clone()).await, me(other).await), (StatusCode::OK, StatusCode::UNAUTHORIZED));

    // Over HTTPS only the name counts that a neighbouring address cannot set.
    let over_https = |cookie: String| {
        let request = Client::new().get(format!("{}/api/v1/me", hub.base)).header("X-Forwarded-Proto", "https").header("Cookie", cookie);
        async move { request.send().await.unwrap().status() }
    };
    assert_eq!(over_https(here.clone()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(over_https(format!("{here}; __Host-{here}")).await, StatusCode::OK);

    // A proxy that says nothing about HTTPS: the Hub's own public address decides, as it does when a cookie is set.
    hub.hub.state.access_shield.policy.write().unwrap().public_url = "https://hub.example".into();
    assert_eq!(me(here.clone()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(format!("{here}; __Host-{here}")).await, StatusCode::OK);
}

#[tokio::test]
async fn the_page_runs_only_its_own_programs() {
    let hub = Hub::new("page_rules", SecurityMode::Strict).await;
    let page = Client::new().get(&hub.base).send().await.unwrap();
    let rules = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(rules.contains("script-src 'self';") && rules.contains("frame-ancestors 'none'"), "{rules}");
    assert_eq!((page.headers()["referrer-policy"].as_bytes(), page.headers()["x-content-type-options"].as_bytes()), (&b"no-referrer"[..], &b"nosniff"[..]));
}
