//! Phase 3 end-to-end integration tests:
//! 1. Outbound Remote Runner WebSocket (`/api/v1/runners/ws`, zero NATS, instant signed wake & stop push)
//! 2. Proxy Self-Test (Cloudflare Tunnel+WARP / BunkerWeb / Caddy presets) & Public URL Self-Test
//! 3. Live SMTP Email Settings, Test Button & One-Time `#token` Invite Email Delivery
//! 4. Pre-Edit File-Overlap Warning ("Vibe-Coding with Friends")
//! 5. Streamer-Safe Mode & Edge-Cached Delayed Read-Only Viewer Snapshot

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as TMsg};

use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;

/// Minimal real TCP SMTP sink capturing received email payloads for deterministic offline E2E testing.
async fn spawn_mock_smtp() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = captured.clone();

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let cap = cap_clone.clone();
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let _ = w.write_all(b"220 skein-mock-smtp ESMTP\r\n").await;
                let mut line = String::new();
                let mut in_data = false;
                let mut body = String::new();
                while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
                    if in_data {
                        if line == ".\r\n" || line == ".\n" {
                            in_data = false;
                            cap.lock().unwrap().push(body.clone());
                            body.clear();
                            let _ = w.write_all(b"250 OK queued\r\n").await;
                        } else {
                            body.push_str(&line);
                        }
                    } else {
                        let up = line.trim().to_ascii_uppercase();
                        if up.starts_with("EHLO") || up.starts_with("HELO") {
                            let _ = w.write_all(b"250-skein-mock-smtp\r\n250 OK\r\n").await;
                        } else if up.starts_with("MAIL FROM") || up.starts_with("RCPT TO") {
                            let _ = w.write_all(b"250 OK\r\n").await;
                        } else if up.starts_with("DATA") {
                            in_data = true;
                            let _ = w.write_all(b"354 End data with <CRLF>.<CRLF>\r\n").await;
                        } else if up.starts_with("QUIT") {
                            let _ = w.write_all(b"221 Bye\r\n").await;
                            break;
                        } else {
                            let _ = w.write_all(b"250 OK\r\n").await;
                        }
                    }
                    line.clear();
                }
            });
        }
    });

    (port, captured)
}

#[tokio::test]
async fn phase3_runner_ws_proxy_test_smtp_overlaps_and_streamer_viewer_e2e() {
    let tmp = TestDir::new("p3_e2e");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false; // ZERO NATS! Proves remote runner WS works standalone!
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();

    let hub = start_hub(cfg).await.expect("start hub");
    let base = format!("http://{}", hub.addr);
    let ws_base = format!("ws://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // -----------------------------------------------------------------
    // 1. Remote Runner WebSocket (`/api/v1/runners/ws` — ZERO NATS!)
    // -----------------------------------------------------------------
    let runner_id = "runner-cf-remote1";
    let key_resp: Value = http
        .post(format!("{base}/api/v1/admin/runners/{runner_id}/key"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"name": "Remote-Mac", "device_fp": "fp-remote1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wake_key = key_resp["wake_key"].as_str().unwrap().to_string();

    let mut ws_req = format!("{ws_base}/api/v1/runners/ws")
        .into_client_request()
        .unwrap();
    ws_req.headers_mut().insert("x-skein-key", admin_key.parse().unwrap());
    ws_req.headers_mut().insert("x-device-fp", "fp-remote1".parse().unwrap());
    let (ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("runner ws connect");
    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    ws_tx
        .send(TMsg::Text(
            json!({
                "type": "hello",
                "runner_id": runner_id,
                "name": "Remote-Mac",
                "os": "macos",
                "device_fp": "fp-remote1",
                "projects": ["coop"],
                "projects_meta": [{"slug": "coop", "can_edit": false}],
                "agents": ["claude"],
                "status": "started"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    // Expect `welcome`
    let welcome_raw = tokio::time::timeout(std::time::Duration::from_secs(3), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    let welcome: Value = serde_json::from_str(&welcome_raw).unwrap();
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["runner"]["transport"], "wss");
    skein_core::test_dir::turn_on_agents(&hub.state.db, "coop"); // as its owner would in the Hub

    // Send a chat message -> Hub must instantaneously push SignedWakeFrame over WebSocket (<1s, zero NATS)!
    let send_resp = http
        .post(format!("{base}/api/v1/projects/coop/send"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"targets": ["claude"], "text": "check physics loop"}))
        .send()
        .await
        .unwrap();
    assert_eq!(send_resp.status(), 201);

    let wake_msg_raw = tokio::time::timeout(std::time::Duration::from_secs(3), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    let wake_ev: Value = serde_json::from_str(&wake_msg_raw).unwrap();
    assert_eq!(wake_ev["type"], "wake");
    let frame: skein_core::types::SignedWakeFrame =
        serde_json::from_value(wake_ev["frame"].clone()).unwrap();
    skein_core::security::verify_wake_frame(
        &wake_key,
        runner_id,
        &frame,
        chrono::Utc::now().timestamp(),
        60,
    )
    .expect("WS wake frame HMAC must verify cleanly!");

    // Trigger Stop -> Hub instantaneously pushes SignedRunnerCommand over WebSocket!
    let stop_resp = http
        .post(format!("{base}/api/v1/projects/coop/agents/claude@remote-mac/stop"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), 200);
    let cmd_raw = tokio::time::timeout(std::time::Duration::from_secs(3), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    let cmd_ev: Value = serde_json::from_str(&cmd_raw).unwrap();
    assert_eq!(cmd_ev["type"], "command");
    assert_eq!(cmd_ev["frame"]["command"]["action"], "stop");

    // -----------------------------------------------------------------
    // 2. Proxy Self-Test & Public Reachability Self-Test
    // -----------------------------------------------------------------
    let proxy_test: Value = http
        .post(format!("{base}/api/v1/settings/access/test-proxy"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(proxy_test["ip_rules_safe"], true);
    assert_eq!(proxy_test["presets"]["cloudflare_tunnel"]["recommended"], true);
    assert_eq!(proxy_test["presets"]["bunkerweb"]["env"]["USE_MODSECURITY"], "no");

    // Public reachability self-test: plain HTTP non-local -> `https_required`; local live Hub -> `ok`!
    let http_fail: Value = http
        .post(format!("{base}/api/v1/settings/access/test-public"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"public_url": "http://example.com"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(http_fail["ok"], false);
    assert_eq!(http_fail["step"], "https_required");

    let live_ok: Value = http
        .post(format!("{base}/api/v1/settings/access/test-public"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"public_url": base}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live_ok["ok"], true);
    assert_eq!(live_ok["step"], "ok");
    assert_eq!(live_ok["sharing_ready"], true);

    // -----------------------------------------------------------------
    // 3. Live SMTP Email Settings, Test Button & Invite Email
    // -----------------------------------------------------------------
    let (smtp_port, captured_emails) = spawn_mock_smtp().await;
    let put_email: Value = http
        .put(format!("{base}/api/v1/settings/email"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "enabled": true,
            "host": "127.0.0.1",
            "port": smtp_port,
            "security": "none",
            "username": "",
            "password": "smtp-secret-password",
            "from_address": "noreply@example.com",
            "from_name": "Skein Hub"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put_email["enabled"], true);
    assert_eq!(put_email["password_set"], true);
    assert!(!put_email.to_string().contains("smtp-secret-password"));

    let test_email: Value = http
        .post(format!("{base}/api/v1/settings/email/test"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"to": "owner@example.com"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test_email["ok"], true, "SMTP test failed: {test_email}");

    // Creating an invite with `email` sends the one-time `/join#<token>` link over SMTP!
    let inv_email_resp: Value = http
        .post(format!("{base}/api/v1/projects/coop/invites"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"label": "Alex", "email": "alex@example.com"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inv_email_resp["email_sent"], true, "{inv_email_resp}");
    let inv_token = inv_email_resp["token"].as_str().unwrap();
    {
        let mails = captured_emails.lock().unwrap();
        assert_eq!(mails.len(), 2, "expected test email + invite email");
        assert!(
            mails[1].contains(&format!("/join#{inv_token}")),
            "invite email must contain fragment join link"
        );
    }

    // -----------------------------------------------------------------
    // 4. Pre-Edit File-Overlap Warning ("Vibe-Coding with Friends")
    // -----------------------------------------------------------------
    let sess = hub
        .state
        .db
        .upsert_session_with_identity(
            "sess-alex-1",
            "coop",
            "claude",
            "Alex-Claude",
            "claude@alex-pc",
            "alex-pc",
            "fp-alex",
            Some("work on player movement"),
        )
        .unwrap();
    hub.state
        .db
        .insert_observation(
            &sess.memory_session_id,
            "coop",
            "Alex-Claude",
            "change",
            "Updated jump velocity",
            None,
            &[],
            "",
            &[],
            &[],
            &["/Users/alex/game/src/player.gd".into()],
            Some(1),
            50,
        )
        .unwrap();
    let _ = hub.state.db.upsert_git_snapshot(
        "coop",
        &skein_core::types::GitSnapshotInput {
            source_id: "alex-pc".into(),
            agent_name: "Alex-Claude".into(),
            repo_name: "squad/game".into(),
            remote_url: "".into(),
            default_branch: "main".into(),
            current_branch: "feat/combat".into(),
            head_sha: "abc1234".into(),
            dirty_modified: 2,
            dirty_untracked: 0,
            dirty_staged: 0,
            ahead: 1,
            behind: 0,
            branches: vec![],
            commits: vec![],
            prs: vec![],
        },
    );

    let ov_resp: Value = http
        .get(format!(
            "{base}/api/v1/projects/coop/overlaps?files=src/player.gd&exclude_agent=claude@paul-mac"
        ))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let overlaps = ov_resp["overlaps"].as_array().unwrap();
    assert_eq!(overlaps.len(), 1);
    assert!(overlaps[0]["warning"].as_str().unwrap().contains("feat/combat"));
    assert_eq!(overlaps[0]["unpushed"], true);

    // Excluding Alex's own agent returns zero overlaps!
    let self_ov: Value = http
        .get(format!(
            "{base}/api/v1/projects/coop/overlaps?files=src/player.gd&exclude_agent=claude@alex-pc"
        ))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(self_ov["overlaps"].as_array().unwrap().is_empty());

    // -----------------------------------------------------------------
    // 5. Streamer-Safe Mode & Edge-Cached Delayed Viewer Snapshot
    // -----------------------------------------------------------------
    let viewer_cfg: Value = http
        .patch(format!("{base}/api/v1/projects/coop/viewer"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "enabled": true,
            "delay_secs": 60,
            "streamer_safe_mode": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let watch_tok = viewer_cfg["token"].as_str().unwrap().to_string();
    assert!(watch_tok.starts_with("skn_watch_"));
    assert!(viewer_cfg["watch_url"].as_str().unwrap().contains(&format!("/watch#{watch_tok}")));

    // Post a message containing a local home path; with 60s delay it must NOT appear immediately!
    let _ = http
        .post(format!("{base}/api/v1/projects/coop/messages"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({
            "sender": "Streamer",
            "sender_type": "human",
            "text": "Editing /Users/streamer1/game/main.rs now!"
        }))
        .send()
        .await
        .unwrap();

    let snap_delayed = http
        .get(format!("{base}/api/v1/watch/snapshot"))
        .header("X-Skein-Watch", &watch_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(snap_delayed.status(), 200);
    assert_eq!(
        snap_delayed.headers().get("cache-control").unwrap().to_str().unwrap(),
        "no-store"
    );
    let delayed_json: Value = snap_delayed.json().await.unwrap();
    assert!(
        delayed_json["messages"].as_array().unwrap().is_empty(),
        "brand-new message must be held back by 60s broadcast delay!"
    );
    assert!(delayed_json.get("files").is_none());
    assert!(delayed_json.get("activity").is_none());

    // Drop delay to 0s -> message appears, WITH `/Users/streamer1` scrubbed to `~`!
    assert_eq!(
        http.patch(format!("{base}/api/v1/projects/coop/viewer"))
            .header("X-Skein-Key", &admin_key)
            .json(&json!({"delay_secs": 0}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let snap_live: Value = http
        .get(format!("{base}/api/v1/watch/snapshot"))
        .header("X-Skein-Watch", &watch_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let msg_txt = snap_live["messages"].as_array().unwrap().last().unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(msg_txt.contains("~/game/main.rs"), "path not scrubbed: {msg_txt}");
    assert!(!msg_txt.contains("streamer1"));

}
