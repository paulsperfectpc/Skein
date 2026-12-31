//! A person's own background picture: theirs alone, only real pictures, encrypted on disk, gone with the account.

use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PATH: &str = "/api/v1/me/background";

/// Sends a request with `Expect: 100-continue` so an early 413/403 rejection on a multi-MB body
/// returns its full HTTP response cleanly on Windows instead of hitting Winsock WSAECONNABORTED (10053).
async fn send_expect(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    who: (&str, &str),
    origin: &str,
    body: &[u8],
) -> (StatusCode, String) {
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{}: {}\r\nOrigin: {origin}\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
        who.0,
        who.1,
        body.len()
    );
    tcp.write_all(head.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut sent_body = false;
    loop {
        let n = match tcp.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) if !raw.is_empty() => break,
            Err(e) => panic!("reading {method} {path} response: {e}"),
        };
        raw.extend_from_slice(&buf[..n]);
        if !sent_body && raw.starts_with(b"HTTP/1.1 100 ") {
            if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                raw.drain(..split + 4);
                sent_body = true;
                let _ = tcp.write_all(body).await;
            }
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let (resp_head, resp_body) = text.split_once("\r\n\r\n").unwrap_or_else(|| panic!("malformed response: {text:?}"));
    let status = StatusCode::from_u16(resp_head.split_whitespace().nth(1).unwrap().parse().unwrap()).unwrap();
    let json: Value = serde_json::from_str(resp_body.trim()).unwrap_or_default();
    (status, json["code"].as_str().unwrap_or_default().to_string())
}

/// Looks like a JPEG, and has a mark that can be searched for on the disk.
fn picture(mark: &str, size: usize) -> Vec<u8> {
    let mut bytes = b"\xFF\xD8\xFF\xE0".to_vec();
    bytes.extend(mark.as_bytes().iter().cycle().take(size - 4));
    bytes
}

#[tokio::test]
async fn a_picture_belongs_to_one_person() {
    let tmp = TestDir::new("background");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let db = &hub.state.db;
    let base = format!("http://{}", hub.addr);
    let http = Client::new();

    let send = |method: &str, path: &str, who: (&'static str, String), origin: &str, body: Vec<u8>| {
        let req = http
            .request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{base}{path}"))
            .header(who.0, who.1)
            .header("Origin", origin)
            .body(body);
        async move { req.send().await.unwrap() }
    };
    async fn code(r: Response) -> (StatusCode, String) {
        let status = r.status();
        let body: Value = r.json().await.unwrap_or_default();
        (status, body["code"].as_str().unwrap_or_default().to_string())
    }
    let session = |id: &str| ("Cookie", format!("skein_session={}", db.create_web_session(id, "test", "127.0.0.1").unwrap().1));

    let pw = hash_password("owner-test-password").unwrap();
    let alex_id = db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap().id;
    let alex = session(&alex_id);
    let project = json!({"slug": "garden", "name": "garden"});
    let r = http.post(format!("{base}/api/v1/projects")).header(alex.0, &alex.1).header("Origin", &base).json(&project);
    assert!(r.send().await.unwrap().status().is_success());
    let invite = |uses: u32| {
        let r = http
            .post(format!("{base}/api/v1/projects/garden/invites"))
            .header("Cookie", &alex.1)
            .header("Origin", &base)
            .json(&json!({"label": "Robin", "max_uses": uses, "scopes": {"can_read_board": true}}));
        async move { r.send().await.unwrap().json::<Value>().await.unwrap()["token"].as_str().unwrap().to_string() }
    };
    let joined: Value = http
        .post(format!("{base}/api/v1/invites/accept"))
        .header("Origin", &base)
        .json(&json!({"token": invite(1).await, "name": "Robin", "password": "friend-test-password"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let robin_id = joined["user"]["id"].as_str().unwrap().to_string();
    let robin = session(&robin_id);

    // Nothing chosen yet: Skein's own background, and nothing about it in the account.
    assert_eq!(send("GET", PATH, alex.clone(), &base, vec![]).await.status(), StatusCode::NOT_FOUND);
    let me: Value = send("GET", "/api/v1/me", alex.clone(), &base, vec![]).await.json().await.unwrap();
    assert!(me["user"].get("background").is_none());

    // Both choose one, and each only ever gets their own.
    let (of_alex, of_robin) = (picture("ALEX-SECRET-PLACE ", 200_000), picture("ROBIN-SECRET-PLACE ", 3 * 1024 * 1024));
    let mut versions = Vec::new();
    for (who, bytes) in [(&alex, &of_alex), (&robin, &of_robin)] {
        let r = send("PUT", PATH, who.clone(), &base, bytes.clone()).await;
        assert_eq!(r.status(), StatusCode::OK);
        versions.push(r.json::<Value>().await.unwrap()["user"]["background"].as_str().unwrap().to_string());
        let r = send("GET", PATH, who.clone(), &base, vec![]).await;
        assert_eq!(r.headers()["content-type"], "image/jpeg");
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.headers()["cross-origin-resource-policy"], "same-origin");
        assert!(r.headers()["cache-control"].to_str().unwrap().starts_with("private"));
        assert_eq!(r.bytes().await.unwrap(), *bytes);
    }
    assert_ne!(versions[0], versions[1]);
    // On another device of the same person.
    let phone = session(&alex_id);
    assert_eq!(send("GET", PATH, phone, &base, vec![]).await.bytes().await.unwrap(), of_alex);

    // Nobody without an account: strangers, invite links, the backup sign-in.
    assert_eq!(send("GET", PATH, ("X-Test", "1".into()), &base, vec![]).await.status(), StatusCode::UNAUTHORIZED);
    let guest = ("X-Skein-Invite", invite(0).await);
    for method in ["GET", "PUT", "DELETE"] {
        assert_eq!(send(method, PATH, guest.clone(), &base, of_alex.clone()).await.status(), StatusCode::FORBIDDEN, "{method}");
    }
    let r = http.post(format!("{base}/api/v1/auth/backup")).json(&json!({"password": "owner-test-password"})).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let cookie = r.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let answer = code(send("PUT", PATH, ("Cookie", cookie), &base, of_alex.clone()).await).await;
    assert_eq!(answer, (StatusCode::FORBIDDEN, "ERR:FORBIDDEN".to_string()));

    // What is refused leaves the old picture alone. The type comes from the bytes.
    for fake in [&b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>"[..], b"<!doctype html>", b"GIF89a", b""] {
        let answer = code(send("PUT", PATH, alex.clone(), &base, fake.to_vec()).await).await;
        assert_eq!(answer, (StatusCode::UNSUPPORTED_MEDIA_TYPE, "ERR:NOT_A_PICTURE".to_string()));
    }
    let oversized = picture("x", 3 * 1024 * 1024 + 1);
    let answer = send_expect(hub.addr, "PUT", PATH, (alex.0, &alex.1), &base, &oversized).await;
    assert_eq!(answer, (StatusCode::PAYLOAD_TOO_LARGE, "ERR:TOO_LARGE".to_string()));
    for method in ["PUT", "DELETE"] {
        let answer = send_expect(hub.addr, method, PATH, (alex.0, &alex.1), "https://evil.example", &of_robin).await;
        assert_eq!(answer, (StatusCode::FORBIDDEN, "ERR:ORIGIN_MISMATCH".to_string()), "{method}");
    }
    assert_eq!(send("GET", PATH, alex.clone(), &base, vec![]).await.bytes().await.unwrap(), of_alex);

    // On the disk there is no trace of what is in the picture.
    let mut files = 0;
    for entry in std::fs::read_dir(&tmp).unwrap().flatten().filter(|e| e.path().is_file()) {
        let bytes = std::fs::read(entry.path()).unwrap();
        files += usize::from(bytes.len() > 3 * 1024 * 1024);
        let mark = b"SECRET-PLACE";
        assert!(!bytes.windows(mark.len()).any(|w| w == mark), "{:?} shows the picture", entry.path());
    }
    assert!(files > 0, "the pictures should be in one of these files");

    // Back to Skein's own, and gone when the person is removed.
    let r = send("DELETE", PATH, alex.clone(), &base, vec![]).await;
    assert!(r.json::<Value>().await.unwrap()["user"].get("background").is_none());
    assert_eq!(send("GET", PATH, alex.clone(), &base, vec![]).await.status(), StatusCode::NOT_FOUND);
    assert!(db.get_user_background(&robin_id).unwrap().is_some());
    assert!(db.delete_user(&robin_id).unwrap());
    assert!(db.get_user_background(&robin_id).unwrap().is_none());

}
