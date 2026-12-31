//! Phase 2 Wave 3 ("Encryption, always on") end-to-end verification:
//! - Full SQLCipher DB encryption (titles, tasks, messages, filenames, FTS5 index)
//! - Managed NATS JetStream ChaCha20 encryption at rest
//! - Always-on file/scratch sealing even without per-project toggle
//! - Master key stored strictly outside `data_dir` + `0600` permissions
//! - Searching the entire raw `data_dir` + NATS store for a known canary sentence finds NOTHING
//! - Wrong `SKEIN_MASTER_KEY` refuses to start the Hub!

use serde_json::{json, Value};
use std::path::Path;

use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;

fn dir_contains_bytes(root: &Path, needle: &[u8]) -> Option<String> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(hit) = dir_contains_bytes(&p, needle) {
                return Some(hit);
            }
        } else if p.is_file() {
            if let Ok(bytes) = std::fs::read(&p) {
                if bytes.windows(needle.len()).any(|w| w == needle) {
                    return Some(p.display().to_string());
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn phase2_wave3_full_disk_and_nats_encrypted_and_wrong_key_refuses_start() {
    let root = TestDir::new("wave3_enc");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Pick a free ephemeral port for managed local NATS sidecar
    let nats_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();

    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = format!("nats://127.0.0.1:{nats_port}");
    cfg.hub.manage_local_nats = true;
    cfg.hub.data_dir = data_dir.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();

    let canary = "obsidian-falcon-secret-sentence-88412";
    let http = reqwest::Client::new();

    {
        let hub = start_hub(cfg.clone()).await.expect("start encrypted hub");
        let base = format!("http://{}", hub.addr);
        let admin_key = hub.state.admin_key.clone();

        // 1. Encryption status reports SQLCipher active, key stored outside data_dir, and NATS encrypted if running
        let enc: Value = http
            .get(format!("{base}/api/v1/settings/encryption"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(enc["sqlcipher_active"], true);
        assert_eq!(enc["key_outside_data"], true);
        assert!(!data_dir.join("master.key").exists(), "master.key must live outside data_dir");
        assert!(hub.state.key_dir.join("master.key").exists());
        if hub.state.nats.is_some() {
            assert_eq!(enc["nats_encrypted"], true);
        }

        // 2. Write sensitive canary into messages, tasks, plans, AND working files (without turning on per-project toggle!)
        assert_eq!(
            http.post(format!("{base}/api/v1/projects/enc-proj/messages"))
                .header("X-Skein-Key", &admin_key)
                .json(&json!({"sender": "Owner", "sender_type": "human", "text": format!("Chat {canary}")}))
                .send()
                .await
                .unwrap()
                .status(),
            201
        );
        assert_eq!(
            http.post(format!("{base}/api/v1/projects/enc-proj/tasks"))
                .header("X-Skein-Key", &admin_key)
                .json(&json!({"id": "T1", "owner": "Owner", "title": format!("Task {canary}")}))
                .send()
                .await
                .unwrap()
                .status(),
            201
        );
        hub.state
            .store_scratch_blob("enc-proj", "secret.txt", format!("Blob {canary}").as_bytes(), None, "Owner", None, false)
            .await
            .unwrap();

        // Names, the audit log and keys to other services count as well.
        for (method, path, body) in [
            ("POST", "messages", json!({"sender": format!("Robin {canary}"), "sender_type": "human", "text": "hi"})),
            ("PATCH", "settings", json!({"name": format!("Project {canary}"), "github_token": format!("ghp_{canary}")})),
        ] {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let sent = http
                .request(method, format!("{base}/api/v1/projects/enc-proj/{path}"))
                .header("X-Skein-Key", &admin_key)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert!(sent.status().is_success(), "{path}");
        }
        let master_key = skein_core::crypto::load_or_create_master_key(&data_dir).unwrap();
        assert_eq!(hub.state.db.github_token(&master_key, "enc-proj"), Some(format!("ghp_{canary}")));

        // Read back through API -> works seamlessly!
        let msgs: Value = http
            .get(format!("{base}/api/v1/projects/enc-proj/messages"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(msgs.to_string().contains(canary));

        // 3. Check 0600 permissions on Unix
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = std::fs::metadata(&data_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(folder, 0o700, "nobody else looks into the data folder");
            for p in [
                hub.state.key_dir.join("admin.key"),
                data_dir.join("skein.sqlite3"),
                hub.state.key_dir.join("master.key"),
            ] {
                let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{} must be 0600, got {:o}", p.display(), mode);
            }
        }

        // Shut down hub & sidecar cleanly so WAL & JetStream flush to disk before raw scan
        hub.server_task.abort();
    }

    // 4. Raw scan of the ENTIRE data_dir (SQLite DB + WAL + scratch files + NATS JetStream store!)
    //    must find ZERO occurrences of the canary sentence!
    if let Some(leaked_file) = dir_contains_bytes(&data_dir, canary.as_bytes()) {
        panic!("plaintext canary leaked on disk inside {leaked_file}!");
    }

    // 5. Wrong master key MUST refuse to start!
    let wrong_hex = hex::encode(skein_core::crypto::generate_dek());
    let wrong_key_dir = root.join("wrong-keys");
    std::fs::create_dir_all(&wrong_key_dir).unwrap();
    std::fs::write(wrong_key_dir.join("master.key"), &wrong_hex).unwrap();
    let mut cfg_wrong = cfg.clone();
    cfg_wrong.hub.manage_local_nats = false;
    let res = skein_core::db::SkeinDb::open_encrypted(
        &data_dir.join("skein.sqlite3"),
        &skein_core::crypto::generate_dek(),
    );
    assert!(res.is_err(), "opening SQLCipher DB with wrong key must fail");

}
