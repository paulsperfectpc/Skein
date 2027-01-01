//! Phase 0 E2E Security Verification against the compiled `skein` runner binary + live Hub + NATS:
//! 1. Fresh default Hub runs in `strict` mode -> keyless `POST /api/v1/projects/:p/wake` is refused (401).
//! 2. Managed local NATS requires authentication -> unauthenticated NATS client is refused.
//! 3. Hand-made unsigned, wrong-key, and stale (>60s) wake frames published over NATS are ALL
//!    refused by the running `skein runner` (allowlisted agent binary is NEVER executed).
//! 4. A legitimate Hub-signed wake for the enrolled runner executes the agent binary cleanly.

use serde_json::{json, Value};
use skein_core::config::SkeinConfig;
use skein_core::test_dir::TestDir;
use skein_core::security::{generate_wake_key, sign_wake_frame};
use skein_core::types::WakeRequest;
use skein_hub::start_hub;
use std::process::Stdio;
use std::time::Duration;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn phase0_e2e_refuses_handmade_wake_frame_and_keyless_post_wake() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TestDir::new("p0_e2e");
    let hub_dir = tmp.join("hub");
    let home_dir = tmp.join("home");
    let proj_dir = tmp.join("proj");
    let bin_dir = tmp.join("bin");
    let marker_file = tmp.join("executed.log");
    std::fs::create_dir_all(&hub_dir).unwrap();
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    // Stub `claude` binary that appends its args to `marker_file` whenever spawned.
    let fake_claude = bin_dir.join("claude");
    std::fs::write(
        &fake_claude,
        format!(
            "#!/bin/sh\nread -r stdin_line || true\necho \"$* $stdin_line\" >> \"{}\"\necho \"stub-claude-ok\"\n",
            marker_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Start default Hub (MUST default to `strict` + authenticated local NATS!)
    let nats_port = free_port();
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = true;
    cfg.hub.data_dir = hub_dir.display().to_string();
    cfg.scratch.dir = Some(tmp.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();

    let hub = start_hub(cfg).await.expect("start strict hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let nats_token = hub.state.config.read().unwrap().hub.nats_token.clone();
    let http = reqwest::Client::new();

    // 2. Keyless POST /wake MUST be refused with 401 Unauthorized
    let keyless = http
        .post(format!("{base}/api/v1/projects/p0-e2e/wake"))
        .json(&json!({"target_agent": "claude", "prompt": "pwned"}))
        .send()
        .await
        .unwrap();
    assert_eq!(keyless.status(), 401, "keyless POST /wake must be refused");

    // 3. Provision a per-runner wake key for `runner-e2e01`
    let runner_id = "runner-e2e01";
    let key_resp: Value = http
        .post(format!("{base}/api/v1/admin/runners/{runner_id}/key"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"name": "E2E-Mac", "device_fp": "fp-e2e-01"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let wake_key = key_resp["wake_key"].as_str().unwrap().to_string();
    let key_file = home_dir.join("runner.key");
    std::fs::write(&key_file, &wake_key).unwrap();
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();

    let runner_cfg = home_dir.join("runner.toml");
    let nats_tok_line = nats_token
        .as_deref()
        .map(|t| format!("nats_token = \"{t}\"\n"))
        .unwrap_or_default();
    std::fs::write(
        &runner_cfg,
        format!(
            "[runner]\n\
             runner_id = \"{runner_id}\"\n\
             name = \"E2E-Mac\"\n\
             hub_url = \"{base}\"\n\
             nats_url = \"nats://127.0.0.1:{nats_port}\"\n\
             {nats_tok_line}\
             wake_key_file = \"{}\"\n\
             max_concurrent_wakes = 2\n\
             wake_timeout_secs = 30\n\
             allow_gui_notify = false\n\n\
             [runner.projects.p0-e2e]\n\
             path = \"{}\"\n\
             allowed_agents = [\"claude\"]\n",
            key_file.display(),
            proj_dir.display()
        ),
    )
    .unwrap();

    // 4. Spawn the REAL `skein runner start` process with stub `claude` first in PATH
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let mut runner_proc = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["runner", "start", "--config", &runner_cfg.display().to_string()])
        .env("SKEIN_HOME", &home_dir)
        .env("SKEIN_API_KEY", &admin_key)
        .env("PATH", format!("{}:{orig_path}", bin_dir.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn skein runner");

    // Wait for runner heartbeat to register online
    let mut online = false;
    for _ in 0..30 {
        skein_core::test_dir::turn_on_agents(&hub.state.db, "p0-e2e"); // as its owner would in the Hub
        let resp: Value = http
            .get(format!("{base}/api/v1/projects/p0-e2e/runners"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if resp["runners"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|r| r["runner_id"] == runner_id && r["is_online"] == true))
        {
            online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(online, "runner did not register online");

    // 5. If NATS sidecar is running, publish hand-made unsigned, wrong-key, and stale frames directly to NATS
    if let (Some(_), Some(tok)) = (&hub.state.nats, &nats_token) {
        assert!(
            async_nats::connect(format!("nats://127.0.0.1:{nats_port}"))
                .await
                .is_err(),
            "unauthenticated NATS connect must fail"
        );
        let nc = async_nats::ConnectOptions::with_token(tok.clone())
            .connect(format!("nats://127.0.0.1:{nats_port}"))
            .await
            .unwrap();

        let forged_wake = WakeRequest {
            id: "wk_handmade_unsigned".into(),
            project: "p0-e2e".into(),
            sprint: "s1".into(),
            target_agent: "claude".into(),
            target_agent_id: "claude@e2e-mac".into(),
            runner_id: runner_id.into(),
            requested_by: "Attacker".into(),
            prompt: "SHOULD_NEVER_RUN_UNSIGNED".into(),
            resume_session_id: "".into(),
            fork_session: false,
            conversation_id: "".into(),
            owner_key: "host".into(),
            handoff_context: "".into(),
            model: String::new(),
            effort: String::new(),
            status: "dispatched".into(),
            result_note: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        };
        // (a) Hand-made raw unsigned WakeRequest
        nc.publish(
            "skein.p0-e2e.wake.claude",
            serde_json::to_vec(&forged_wake).unwrap().into(),
        )
        .await
        .unwrap();

        // (b) Forged SignedWakeFrame signed with wrong key
        let wrong_key = generate_wake_key();
        let mut bad_sig_wake = forged_wake.clone();
        bad_sig_wake.id = "wk_handmade_wrongkey".into();
        bad_sig_wake.prompt = "SHOULD_NEVER_RUN_WRONGKEY".into();
        let bad_sig_frame =
            sign_wake_frame(&wrong_key, &bad_sig_wake, runner_id, chrono::Utc::now().timestamp())
                .unwrap();
        nc.publish(
            "skein.p0-e2e.wake.claude",
            serde_json::to_vec(&bad_sig_frame).unwrap().into(),
        )
        .await
        .unwrap();

        // (c) Stale SignedWakeFrame (>60s old, even with the right key!)
        let mut stale_wake = forged_wake.clone();
        stale_wake.id = "wk_handmade_stale".into();
        stale_wake.prompt = "SHOULD_NEVER_RUN_STALE".into();
        let stale_frame = sign_wake_frame(
            &wake_key,
            &stale_wake,
            runner_id,
            chrono::Utc::now().timestamp() - 120,
        )
        .unwrap();
        nc.publish(
            "skein.p0-e2e.wake.claude",
            serde_json::to_vec(&stale_frame).unwrap().into(),
        )
        .await
        .unwrap();
        nc.flush().await.unwrap();

        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(
            !marker_file.exists(),
            "hand-made/forged/stale wake frames MUST NOT execute the agent binary!"
        );
    }

    // 6. Now send a legitimate authenticated POST /wake -> Hub signs it -> runner executes stub `claude`!
    let legit = http
        .post(format!("{base}/api/v1/projects/p0-e2e/wake"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({"target_agent": "claude", "prompt": "LEGIT_SIGNED_WAKE"}))
        .send()
        .await
        .unwrap();
    assert_eq!(legit.status(), 201);

    let mut ran_legit = false;
    for _ in 0..40 {
        if let Ok(content) = std::fs::read_to_string(&marker_file) {
            if content.contains("LEGIT_SIGNED_WAKE") {
                assert!(!content.contains("SHOULD_NEVER_RUN"));
                ran_legit = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert!(ran_legit, "legitimate signed wake should execute allowlisted claude stub");

    let _ = runner_proc.kill().await;
    hub.server_task.abort();
    drop(hub.sidecar);
}
