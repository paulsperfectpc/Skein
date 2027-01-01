//! Shared files up to the limit: who may send one, what happens above it, and that several do not add up.

use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    config::{SecurityMode, SkeinConfig},
    security::sign_hmac_request,
};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LIMIT: usize = 5_000_000;
const FILES: &str = "/api/v1/projects/ferry/scratch";

struct Hub {
    hub: RunningHub,
    base: String,
    _dir: TestDir,
}

async fn hub(change: impl FnOnce(&mut SkeinConfig)) -> Hub {
    let dir = TestDir::new("files");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.scratch.max_file_size = "5MB".to_string();
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    change(&mut cfg);
    let hub = start_hub(cfg).await.unwrap();
    Hub { base: format!("http://{}", hub.addr), hub, _dir: dir }
}

/// Bytes that do not get smaller when they are packed.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

impl Hub {
    async fn put(&self, name: &str, body: impl Into<reqwest::Body>) -> (StatusCode, Value) {
        let req = Client::new().post(format!("{}{FILES}?filename={name}", self.base));
        let resp = req.header("X-Skein-Key", &self.hub.state.admin_key).body(body).send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, handle: &Value) -> reqwest::Response {
        let url = format!("{}{FILES}/{}", self.base, handle.as_str().unwrap().trim_start_matches('#'));
        Client::new().get(url).header("X-Skein-Key", &self.hub.state.admin_key).send().await.unwrap()
    }

    /// Streams chunks over raw HTTP/1.1 while reading the response concurrently so an early 413
    /// does not lose its response body to Winsock's WSAECONNABORTED (10053) on Windows.
    async fn put_chunked(&self, name: &str, chunks: impl IntoIterator<Item = Vec<u8>>) -> (StatusCode, Value) {
        let tcp = tokio::net::TcpStream::connect(self.hub.addr).await.unwrap();
        let (mut rd, mut wr) = tcp.into_split();
        let head = format!(
            "POST {FILES}?filename={name} HTTP/1.1\r\nHost: hub\r\nTransfer-Encoding: chunked\r\nConnection: close\r\nX-Skein-Key: {}\r\n\r\n",
            self.hub.state.admin_key
        );
        wr.write_all(head.as_bytes()).await.unwrap();
        let chunks: Vec<Vec<u8>> = chunks.into_iter().collect();
        let writer = tokio::spawn(async move {
            for chunk in chunks {
                let frame = format!("{:x}\r\n", chunk.len());
                if wr.write_all(frame.as_bytes()).await.is_err()
                    || wr.write_all(&chunk).await.is_err()
                    || wr.write_all(b"\r\n").await.is_err()
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let _ = wr.write_all(b"0\r\n\r\n").await;
        });
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head_s = String::from_utf8_lossy(&raw[..split]);
                        let cl = head_s
                            .lines()
                            .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()));
                        if cl.is_some_and(|n| raw.len() >= split + 4 + n) {
                            break;
                        }
                    }
                }
                Err(_) if !raw.is_empty() => break,
                Err(e) => panic!("reading chunked response: {e}"),
            }
        }
        writer.abort();
        let text = String::from_utf8_lossy(&raw);
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or_else(|| panic!("malformed response: {text:?}"));
        let code: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (StatusCode::from_u16(code).unwrap(), serde_json::from_str(body.trim()).unwrap_or(Value::Null))
    }

    /// Sends the head of a request and none of its body. Returns the status line, or nothing after 3 seconds.
    async fn announce(&self, bytes: usize, header: &str) -> Option<String> {
        let mut tcp = tokio::net::TcpStream::connect(self.hub.addr).await.unwrap();
        let head = format!("POST {FILES}?filename=a.zip HTTP/1.1\r\nHost: hub\r\nContent-Length: {bytes}\r\n{header}\r\n");
        tcp.write_all(head.as_bytes()).await.unwrap();
        let mut answer = vec![0; 4096];
        let n = tokio::time::timeout(Duration::from_secs(3), tcp.read(&mut answer)).await.ok()?.unwrap();
        Some(String::from_utf8_lossy(&answer[..n]).to_string())
    }
}

#[tokio::test]
async fn files_up_to_the_limit_come_back_as_they_were() {
    let h = hub(|_| {}).await;
    for (name, file) in [("three.zip", noise(3_000_000, 1)), ("limit.zip", noise(LIMIT, 2)), ("text.txt", vec![b'a'; LIMIT])] {
        let (status, put) = h.put(name, file.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{name}: {put}");
        assert_eq!(put["object"]["raw_bytes"], file.len());
        let got = h.get(&put["handle"]).await;
        assert_eq!(got.headers()["content-length"], file.len().to_string());
        assert_eq!(got.headers()["x-skein-sha256"], put["object"]["sha256"].as_str().unwrap());
        assert!(got.bytes().await.unwrap() == file, "{name} changed on the way");
        let stored = std::fs::read(h.hub.state.data_dir.join(format!("scratch/{}.zst", put["handle"].as_str().unwrap().trim_start_matches('#')))).unwrap();
        assert!(stored.starts_with(b"SKNE1"), "{name} is not encrypted");
    }
    let left = std::fs::read_dir(h.hub.state.data_dir.join("scratch")).unwrap().flatten();
    assert!(left.into_iter().all(|f| !f.file_name().to_string_lossy().ends_with(".tmp")));
}

#[tokio::test]
async fn one_byte_too_many_names_the_limit() {
    let h = hub(|_| {}).await;
    let info: Value = Client::new()
        .get(format!("{}/api/v1/info", h.base))
        .header("X-Skein-Key", &h.hub.state.admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["scratch_max_file_bytes"], LIMIT);

    // With its length known, the answer comes before the body.
    let key = format!("X-Skein-Key: {}\r\n", h.hub.state.admin_key);
    let answer = h.announce(LIMIT + 1, &key).await.expect("an answer before the body");
    assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
    assert!(answer.contains("This file is 5.1 MB. This Skein takes files up to 5 MB."), "{answer}");

    // Without a length it is counted on the way.
    let pieces = (0..60).map(|i| noise(100_000, i + 9));
    let (status, refused) = h.put_chunked("chunked.zip", pieces).await;
    assert_eq!((status, refused["code"].as_str()), (StatusCode::PAYLOAD_TOO_LARGE, Some("ERR:FILE_TOO_LARGE")));
    assert_eq!(h.hub.state.db.scratch_usage().unwrap(), (0, 0));

    let (status, empty) = h.put("empty.txt", Vec::new()).await;
    assert_eq!((status, empty["code"].as_str()), (StatusCode::BAD_REQUEST, Some("ERR:EMPTY_BODY")));
}

#[tokio::test]
async fn a_stranger_is_turned_away_before_the_body() {
    let h = hub(|_| {}).await;
    for header in ["", "X-Skein-Key: wrong\r\n", "X-Skein-Invite: skn_inv_00000000000000000000000000000000\r\n"] {
        let answer = h.announce(LIMIT, header).await.expect("an answer before the body");
        assert!(answer.starts_with("HTTP/1.1 401"), "{header:?}: {answer}");
    }
    let key = format!("X-Skein-Key: {}\r\n", h.hub.state.admin_key);
    assert_eq!(h.announce(LIMIT, &key).await, None, "somebody known may send the body");
}

#[tokio::test]
async fn a_signature_still_covers_the_whole_file() {
    let h = hub(|cfg| cfg.security.require_hmac = true).await;
    let (key, file) = (h.hub.state.admin_key.clone(), noise(3_000_000, 5));
    let send = |ts: i64, signed: Vec<u8>, sent: Vec<u8>| {
        let sig = sign_hmac_request(&key, ts, "POST", FILES, &signed).unwrap();
        let req = Client::new().post(format!("{}{FILES}?filename=a.zip", h.base)).header("X-Skein-Key", &key);
        async move { req.header("X-Skein-Ts", ts.to_string()).header("X-Skein-Sig", sig).body(sent).send().await.unwrap().status() }
    };
    let now = chrono::Utc::now().timestamp();
    let mut other = file.clone();
    other[2_999_999] ^= 1;
    assert_eq!(send(now, file.clone(), other).await, StatusCode::UNAUTHORIZED);
    assert_eq!(h.hub.state.db.scratch_usage().unwrap(), (0, 0));
    assert_eq!(send(now, file.clone(), file.clone()).await, StatusCode::CREATED);

    // Too old, or not signed at all: no need to wait for the body.
    let old = format!("X-Skein-Key: {key}\r\nX-Skein-Ts: {}\r\nX-Skein-Sig: 00\r\n", now - 86_400);
    for header in [old, format!("X-Skein-Key: {key}\r\n")] {
        let answer = h.announce(LIMIT, &header).await.expect("an answer before the body");
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    }
}

#[tokio::test]
async fn large_files_wait_for_each_other_and_small_ones_do_not() {
    let h = hub(|_| {}).await;
    // Somebody announces a large file and then takes a long time.
    let mut slow = tokio::net::TcpStream::connect(h.hub.addr).await.unwrap();
    let head = format!(
        "POST {FILES}?filename=slow.zip HTTP/1.1\r\nHost: hub\r\nX-Skein-Key: {}\r\nContent-Length: {LIMIT}\r\n\r\n",
        h.hub.state.admin_key
    );
    slow.write_all(head.as_bytes()).await.unwrap();
    slow.write_all(&noise(1_000_000, 3)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let began = Instant::now();
    let (status, _) = h.put("picture.png", noise(1_000_000, 4)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(began.elapsed() < Duration::from_secs(3), "a picture does not wait for a build");

    let second = h.put("second.zip", noise(LIMIT, 6));
    tokio::pin!(second);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut second).await.is_err(), "the second large file waits");
    drop(slow);
    let (status, _) = tokio::time::timeout(Duration::from_secs(20), second).await.expect("its turn after the first");
    assert_eq!(status, StatusCode::CREATED);

    // Ten at once all arrive, one after the other.
    let ten = futures::future::join_all((0..10).map(|i| h.put("many.zip", noise(LIMIT, 100 + i)))).await;
    assert!(ten.iter().all(|(status, _)| *status == StatusCode::CREATED));
    let handles: Vec<_> = ten.iter().map(|(_, v)| v["handle"].clone()).collect();
    let back = futures::future::join_all(handles.iter().map(|x| async { h.get(x).await.bytes().await.unwrap().len() })).await;
    assert_eq!(back, vec![LIMIT; 10]);

    // A reader who leaves in the middle gives the place back.
    for _ in 0..3 {
        let mut half = h.get(&handles[0]).await;
        half.chunk().await.unwrap();
    }
    let last = tokio::time::timeout(Duration::from_secs(20), h.get(&handles[1])).await.expect("the place is free again");
    assert_eq!(last.bytes().await.unwrap().len(), LIMIT);
}

#[tokio::test]
async fn guests_keep_their_smaller_room_and_agents_get_the_start() {
    let h = hub(|_| {}).await;
    let url = format!("{}/api/v1/projects/ferry/invites", h.base);
    let key = &h.hub.state.admin_key;
    let made: Value =
        Client::new().post(url).header("X-Skein-Key", key).json(&json!({"label": "Kai"})).send().await.unwrap().json().await.unwrap();
    let token = made["token"].as_str().unwrap_or_else(|| panic!("no token in {made}")).to_string();
    let as_guest = format!("X-Skein-Invite: {token}\r\n");
    assert_eq!(h.announce(LIMIT, &as_guest).await, None, "there is room, so the body may come");
    *h.hub.state.scratch_max_bytes.write().unwrap() = LIMIT as u64 - 1;
    let answer = h.announce(LIMIT, &as_guest).await.expect("an answer before the body");
    assert!(answer.starts_with("HTTP/1.1 507"), "{answer}");
    *h.hub.state.scratch_max_bytes.write().unwrap() = 1 << 30;

    let (_, put) = h.put("log.txt", vec![b'x'; 4_000_000]).await;
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "scratch_put_get", "arguments": {"project": "ferry", "action": "get", "handle": put["handle"]}}});
    let answer = Client::new().post(format!("{}/mcp?project=ferry", h.base)).header("X-Skein-Key", key).json(&call).send().await.unwrap();
    let text = answer.text().await.unwrap();
    assert!(text.contains("only the start of 4000000 bytes"), "{}", &text[text.len().saturating_sub(400)..]);
    assert!(text.len() < 2_300_000);
}

/// An app that is connected with only a link shares a file of any kind, and gets it back as it was.
#[tokio::test]
async fn an_app_over_a_link_shares_any_file() {
    use base64::Engine as _;
    let h = hub(|_| {}).await;
    let admin = h.hub.state.admin_key.clone();
    let invites = format!("{}/api/v1/projects/ferry/invites", h.base);
    let made: Value = Client::new().post(&invites).header("X-Skein-Key", &admin).json(&json!({"label": "Kai"})).send().await.unwrap().json().await.unwrap();
    let (guest, guest_id) = (made["token"].as_str().unwrap().to_string(), made["invite"]["id"].as_str().unwrap().to_string());

    let call = |header: &'static str, key: String, args: Value| {
        let url = format!("{}/mcp?project=ferry", h.base);
        async move {
            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "scratch_put_get", "arguments": args}});
            let answer: Value = Client::new().post(url).header(header, key).json(&call).send().await.unwrap().json().await.unwrap();
            let parts = answer["result"]["content"].as_array().cloned().unwrap_or_else(|| panic!("{answer}"));
            let text: Value = serde_json::from_str(parts[0]["text"].as_str().unwrap()).unwrap_or_else(|_| parts[0]["text"].clone());
            (text, parts.get(1).cloned())
        }
    };
    let send = |url: &str, body: Vec<u8>| Client::new().put(url.to_string()).body(body).send();
    let zip = [b"PK\x03\x04\0\xff".as_slice(), &noise(300_000, 5)].concat();

    for (header, key) in [("X-Skein-Key", admin.clone()), ("X-Skein-Invite", guest.clone())] {
        let (asked, _) = call(header, key.clone(), json!({"action": "put", "filename": "site.zip"})).await;
        let link = asked["upload_url"].as_str().unwrap_or_else(|| panic!("{asked}")).to_string();
        let sent = send(&link, zip.clone()).await.unwrap();
        assert_eq!(sent.status(), StatusCode::CREATED);
        let sent: Value = sent.json().await.unwrap();
        assert_eq!(sent["object"]["filename"], "site.zip");
        assert_eq!(send(&link, zip.clone()).await.unwrap().status(), StatusCode::NOT_FOUND, "a link is for one file");

        let (got, picture) = call(header, key, json!({"action": "get", "handle": sent["handle"]})).await;
        assert!(got.get("content").is_none() && picture.is_none(), "no broken characters: {got}");
        let back = reqwest::get(got["download_url"].as_str().unwrap()).await.unwrap();
        assert_eq!(back.bytes().await.unwrap().as_ref(), zip);
    }

    // A small picture goes in and comes back as a picture, text stays text.
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), &noise(2_000, 9)].concat();
    let coded = base64::engine::general_purpose::STANDARD.encode(&png);
    let (put, _) = call("X-Skein-Key", admin.clone(), json!({"action": "put", "filename": "map.png", "content_base64": coded})).await;
    let (_, picture) = call("X-Skein-Key", admin.clone(), json!({"action": "get", "handle": put["handle"]})).await;
    assert_eq!(picture.unwrap(), json!({"type": "image", "data": coded, "mimeType": "image/png"}));
    let (put, _) = call("X-Skein-Key", admin.clone(), json!({"action": "put", "content": "Grüße"})).await;
    assert_eq!(call("X-Skein-Key", admin.clone(), json!({"action": "get", "handle": put["handle"]})).await.0["content"], "Grüße");

    // A link ends with the invite it came from, and nobody guesses one.
    let (asked, _) = call("X-Skein-Invite", guest.clone(), json!({"action": "put", "filename": "late.pdf"})).await;
    let gone = Client::new().post(format!("{invites}/{guest_id}/revoke")).header("X-Skein-Key", &admin).send().await.unwrap();
    assert!(gone.status().is_success(), "{}", gone.status());
    assert_eq!(send(asked["upload_url"].as_str().unwrap(), zip.clone()).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(send(&format!("{}/api/v1/file-links/{}", h.base, "0".repeat(64)), zip).await.unwrap().status(), StatusCode::NOT_FOUND);
}
