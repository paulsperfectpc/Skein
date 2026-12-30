//! File names and searches with characters that mean something in an address.

use serde_json::Value;
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_hub::start_hub;
use std::{path::Path, process::Stdio};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn skein(home: &Path, args: &[&str]) -> (bool, String) {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(args)
        .env("SKEIN_HOME", home)
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
}

fn client_for(home: &Path, url: &str) {
    std::fs::create_dir_all(home).unwrap();
    let toml = format!(
        "hub_url = \"{url}\"\nnats_url = \"nats://127.0.0.1:1\"\nagent_name = \"R&D #1\"\nagent_runtime = \"claude\"\n\
         default_project = \"ferry\"\ndefault_sprint = \"s1\"\n"
    );
    std::fs::write(home.join("client.toml"), toml).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn names_and_searches_arrive_whole() {
    let dir = std::env::temp_dir().join(format!("skein_files_cli_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open;
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = "nats://127.0.0.1:1".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("hub").display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.scratch.max_file_size = "2MB".into();
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let home = dir.join("home");
    client_for(&home, &format!("http://{}", hub.addr));

    let name = if cfg!(windows) {
        "C# & Lua, 100% done+ü!.txt"
    } else {
        "C# & Lua, 100% done+ü?.txt"
    };
    std::fs::write(dir.join(name), "notes").unwrap();
    let (ok, out) = skein(&home, &["scratch", "put", dir.join(name).to_str().unwrap(), "--pin"]).await;
    assert!(ok, "{out}");
    let stored = &hub.state.db.list_scratch(Some("ferry")).unwrap()[0];
    assert_eq!((stored.filename.as_str(), stored.uploader.as_str(), stored.pinned), (name, "R&D #1", true));

    std::fs::write(dir.join("big.zip"), vec![0; 2_000_001]).unwrap();
    let (ok, out) = skein(&home, &["scratch", "put", dir.join("big.zip").to_str().unwrap()]).await;
    assert!(!ok && out.contains("This file is 2.1 MB. This Hub takes files up to 2 MB."), "{out}");

    // What the search asks for, seen from the other side.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    client_for(&home, &format!("http://{}", listener.local_addr().unwrap()));
    let asked = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut head = vec![0; 4096];
        let n = tcp.read(&mut head).await.unwrap();
        tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await.unwrap();
        String::from_utf8_lossy(&head[..n]).lines().next().unwrap().to_string()
    });
    let (ok, out) = skein(&home, &["mem", "search", "C# & Lua"]).await;
    assert!(ok, "{out}");
    let asked = asked.await.unwrap();
    assert!(asked.contains("q=C%23+%26+Lua&type=&file=&since=&until=&limit="), "{asked}");
    let _: Value = serde_json::from_str(&out).unwrap();
}
