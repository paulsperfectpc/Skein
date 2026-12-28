use serde_json::Value;
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_hub::start_hub;
use std::path::Path;
use std::process::Stdio;

/// Runs the real binary with its own config folder, and returns (succeeded, output).
async fn skein(home: &Path, args: &[&str]) -> (bool, String) {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(args)
        .env("SKEIN_HOME", home)
        .env("SKEIN_API_KEY", "host-key-that-must-stay-home")
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).into_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn invite_create_join_list_and_revoke() {
    let dir = std::env::temp_dir().join(format!("skein_cli_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open;
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = "nats://127.0.0.1:1".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("hub").display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let url = format!("http://{}", hub.addr);
    let (host, guest) = (dir.join("host"), dir.join("guest"));

    let (ok, out) = skein(&host, &["connect", &url, "--project", "alpha"]).await;
    assert!(ok, "{out}");
    let (ok, out) = skein(&host, &["invite", "create", "Alex", "--max-uses", "1", "--allow", "wake", "--deny", "git"]).await;
    assert!(ok && out.contains("WARNING") && out.contains("NOTE: this link only works"), "{out}");
    let token = out.split_whitespace().find(|w| w.starts_with("skn_inv_")).unwrap().to_string();

    let (ok, out) = skein(&guest, &["connect", &url, "--invite", "skn_inv_wrong"]).await;
    assert!(!ok && !guest.join("client.toml").exists(), "a bad key must not be saved: {out}");
    // Twice: joining again on the same machine does not use up the single use.
    for _ in 0..2 {
        let (ok, out) = skein(&guest, &["connect", &url, "--invite", &token]).await;
        assert!(ok && out.contains("Joined `alpha` as guest Alex"), "{out}");
    }
    let (ok, out) = skein(&guest, &["post", "hello from a guest", "--from", "Bot"]).await;
    assert!(ok, "{out}");
    let (_, out) = skein(&host, &["sync"]).await;
    assert!(out.contains("Bot (guest:Alex)"), "{out}");
    for denied in [&["git", "status"][..], &["invite", "list"], &["post", "x", "--project", "beta"]] {
        let (ok, out) = skein(&guest, denied).await;
        assert!(!ok && out.contains("403"), "{denied:?}: {out}");
    }
    // A guest's hooks send nothing, and leave nothing behind to send later.
    let (ok, _) = skein(&guest, &["hook", "user-prompt", "--project", "alpha"]).await;
    assert!(ok && !guest.join("spool").exists());
    let prompts = hub.state.db.list_prompts("alpha", None, 10).unwrap();
    assert!(prompts.is_empty());

    let (_, out) = skein(&host, &["invite", "list"]).await;
    assert!(!out.contains(&token));
    let list: Value = serde_json::from_str(&out).unwrap();
    let id = list["invites"][0]["id"].as_str().unwrap();
    let (ok, out) = skein(&host, &["invite", "revoke", id]).await;
    assert!(ok, "{out}");
    let (ok, out) = skein(&guest, &["sync"]).await;
    assert!(!ok && out.contains("401"), "{out}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Folders and the message server belong to one Hub. A computer that signs in to another one, with
/// other people, starts without them.
#[tokio::test(flavor = "multi_thread")]
async fn login_to_another_hub_leaves_nothing_of_the_old_one() {
    let dir = std::env::temp_dir().join(format!("skein_login_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("hub").display().to_string();
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let url = format!("http://{}", hub.addr);
    let owner = hub.state.db.create_owner_and_backup_users("Alex", "x", "x").unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let file = home.join("runner.toml");
    let old = "[runner]\nhub_url = \"https://old.example\"\nnats_url = \"nats://old.example:4222\"\nnats_token = \"old-token\"\n\
               [runner.projects.garden]\npath = \"/tmp/garden\"\nallowed_agents = [\"claude\"]\ncan_edit = true\n";
    std::fs::write(&file, old).unwrap();
    let login = || async {
        let (code, _) = hub.state.db.create_computer_code(&owner.id, 600).unwrap();
        let (ok, out) = skein(&home, &["login", &url, &code, "--name", "Laptop"]).await;
        assert!(ok, "{out}");
        (out, std::fs::read_to_string(&file).unwrap() + &std::fs::read_to_string(home.join("client.toml")).unwrap())
    };
    let (out, saved) = login().await;
    assert!(out.contains("https://old.example") && out.contains("garden"), "{out}");
    for gone in ["old.example", "old-token", "garden"] {
        assert!(!saved.contains(gone), "{gone}: {saved}");
    }

    // The same Hub again, for instance with a new key: the folders stay.
    let (ok, out) = skein(&home, &["runner", "init", "--project", "garden"]).await;
    assert!(ok, "{out}");
    let (out, saved) = login().await;
    assert!(!out.contains("was connected to") && saved.contains("projects.garden"), "{out} {saved}");
    let _ = std::fs::remove_dir_all(dir);
}
