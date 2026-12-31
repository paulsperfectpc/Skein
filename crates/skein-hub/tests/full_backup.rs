//! A whole Hub into one file, and from there into a new, empty Hub.

use reqwest::{Client, Method, Response, StatusCode};
use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};

const PASSWORD: &str = "a password for the backup";
const OWNER: &str = "owner-test-password";

struct Hub {
    hub: RunningHub,
    base: String,
    dir: TestDir,
}

async fn hub_at(dir: TestDir) -> Hub {
    hub_with(dir, |_| {}).await
}

async fn hub_with(dir: TestDir, change: impl FnOnce(&mut SkeinConfig)) -> Hub {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("data").display().to_string();
    cfg.scratch.dir = Some(dir.join("files").display().to_string());
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    change(&mut cfg);
    let hub = start_hub(cfg).await.unwrap();
    Hub { base: format!("http://{}", hub.addr), hub, dir }
}

async fn new_hub() -> Hub {
    hub_at(TestDir::new("full")).await
}

/// A browser: keeps its cookies.
struct Browser<'a> {
    hub: &'a Hub,
    cookies: std::cell::RefCell<Vec<(String, String)>>,
}

impl<'a> Browser<'a> {
    fn new(hub: &'a Hub) -> Self {
        Self { hub, cookies: Default::default() }
    }

    async fn send(&self, method: &str, path: &str, body: impl Into<reqwest::Body>) -> Response {
        let cookie = self.cookies.borrow().iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ");
        let req = Client::new().request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{}{path}", self.hub.base));
        let req = req.header("Cookie", cookie).header("Origin", &self.hub.base).header("Content-Type", "application/json");
        let resp = req.body(body).send().await.unwrap();
        for set in resp.headers().get_all("set-cookie") {
            let (name, value) = set.to_str().unwrap().split(';').next().unwrap().split_once('=').unwrap();
            let mut cookies = self.cookies.borrow_mut();
            cookies.retain(|(n, _)| n != name);
            if !value.is_empty() {
                cookies.push((name.to_string(), value.to_string()));
            }
        }
        resp
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let resp = self.send(method, path, body.to_string()).await;
        (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.call(method, path, body).await;
        assert!((200..300).contains(&status), "{method} {path}: {status} {answer}");
        answer
    }

    /// The first two steps of the setup. Returns the last 6 characters of the recovery key and the backup password.
    async fn claim(&self) -> (String, String) {
        self.ok("POST", "/api/v1/setup/claim", json!({ "code": self.hub.hub.state.auth.setup_code })).await;
        let keys = self.ok("POST", "/api/v1/setup/secrets", json!({})).await;
        let key: String = keys["recovery_key"].as_str().unwrap().chars().filter(char::is_ascii_alphanumeric).collect();
        (key[key.len() - 6..].to_string(), keys["backup_password"].as_str().unwrap().to_string())
    }

    async fn restore(&self, end: &str, password: &str, file: &[u8], piece: usize) -> (u16, Value) {
        self.ok("POST", "/api/v1/setup/restore", json!({ "recovery_key_end": end, "password": password })).await;
        for (n, part) in file.chunks(piece).enumerate() {
            let resp = self.send("PUT", &format!("/api/v1/setup/restore/{n}"), part.to_vec()).await;
            let (status, answer) = (resp.status().as_u16(), resp.json::<Value>().await.unwrap());
            if status != 200 {
                return (status, answer);
            }
            assert_eq!(answer["next"], n + 1);
        }
        self.call("POST", "/api/v1/setup/restore/finish", json!({})).await
    }

    async fn backup(&self) -> Vec<u8> {
        let made = self.ok("POST", "/api/v1/backup", json!({ "password": PASSWORD })).await;
        let got = Client::new().get(format!("{}{}", self.hub.base, made["url"].as_str().unwrap())).send().await.unwrap();
        assert_eq!(got.status(), StatusCode::OK);
        assert!(got.headers()["content-disposition"].to_str().unwrap().contains(".skeinbackup"));
        got.bytes().await.unwrap().to_vec()
    }
}

/// What a person sees of a project, without the times of the export itself.
async fn seen(browser: &Browser<'_>, project: &str) -> Value {
    let mut all = browser.ok("GET", &format!("/api/v1/projects/{project}/export"), Value::Null).await;
    all.as_object_mut().unwrap().remove("exported_at");
    all
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    (0..len / 8 + 1)
        .flat_map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()
        })
        .take(len)
        .collect()
}

#[tokio::test]
async fn a_new_owner_is_asked_once_who_writes_the_memory() {
    let hub = new_hub().await;
    hub.hub.state.config.write().unwrap().memory.provider = "ollama".into();
    let alex = Browser::new(&hub);
    let (end, _) = alex.claim().await;
    alex.ok("POST", "/api/v1/setup/finish", json!({ "recovery_key_end": end, "name": "Alex", "password": OWNER })).await;
    assert_eq!(alex.ok("GET", "/api/v1/me", Value::Null).await["choose_memory"], true);
    alex.ok("PATCH", "/api/v1/memory/config", json!({ "provider": "deterministic" })).await;
    let me = alex.ok("GET", "/api/v1/me", Value::Null).await;
    assert_eq!((&me["choose_memory"], &me["choose_computer"]), (&json!(false), &json!(true)));
    let stranger = Browser::new(&hub);
    assert_eq!(stranger.call("POST", "/api/v1/setup/computer-done", Value::Null).await.0, StatusCode::UNAUTHORIZED);
    alex.ok("POST", "/api/v1/setup/computer-done", Value::Null).await;
    assert_eq!(alex.ok("GET", "/api/v1/me", Value::Null).await["choose_computer"], false);
}

/// A Hub that has been in use: two people, two projects, one with a key of its own, files and settings.
async fn used_hub() -> (Hub, Vec<u8>) {
    let hub = new_hub().await;
    let db = &hub.hub.state.db;
    let alex = Browser::new(&hub);
    let (end, _) = alex.claim().await;
    alex.ok("POST", "/api/v1/setup/finish", json!({ "recovery_key_end": end, "name": "Alex", "password": OWNER })).await;
    for project in ["ferry", "secret"] {
        alex.ok("POST", "/api/v1/projects", json!({ "slug": project, "name": format!("The {project}") })).await;
    }
    alex.ok("POST", "/api/v1/projects/secret/encryption", json!({ "enabled": true })).await;
    for project in ["ferry", "secret"] {
        for i in 0..40 {
            let body = json!({ "sprint": "s1", "targets": ["*"], "text": format!("{project} message {i}, grüße") });
            alex.ok("POST", &format!("/api/v1/projects/{project}/send"), body).await;
        }
        alex.ok("POST", &format!("/api/v1/projects/{project}/tasks"), json!({ "id": "T1", "owner": "Alex", "title": "Boat physics" })).await;
        hub.hub
            .state
            .store_scratch_blob(project, "notes.txt", format!("notes of {project}").as_bytes(), None, "Alex", None, true)
            .await
            .unwrap();
    }
    let big = noise(3_000_000);
    let put = alex.send("POST", "/api/v1/projects/secret/scratch?filename=build.zip", big.clone()).await;
    assert_eq!(put.status(), StatusCode::CREATED);

    // A friend, their guest link and a computer: the person comes along, the keys do not.
    let invite = alex.ok("POST", "/api/v1/projects/ferry/invites", json!({ "label": "Robin", "max_uses": 1 })).await;
    let robin = Browser::new(&hub);
    let join = json!({ "token": invite["token"], "name": "Robin", "password": "friend-test-password" });
    robin.ok("POST", "/api/v1/invites/accept", join).await;
    let code = alex.ok("POST", "/api/v1/computers/code", Value::Null).await;
    let computer = json!({ "code": code["code"], "name": "Studio", "device_fp": "aaaaaaaaaa11" });
    alex.ok("POST", "/api/v1/computers/connect", computer).await;
    assert_eq!(db.list_devices().unwrap().len(), 1);

    alex.ok("PATCH", "/api/v1/scratch/config", json!({ "max_size": "7GiB" })).await;
    alex.ok("PATCH", "/api/v1/wire/config", json!({ "max_msgs_per_5min": 77, "conversation_idle_hours": 5 })).await;
    alex.ok("PATCH", "/api/v1/memory/config", json!({ "provider": "deterministic", "model": "my-model" })).await;
    (hub, big)
}

#[tokio::test]
async fn a_hub_moves_into_a_new_one() {
    let (old, big) = used_hub().await;
    let alex = Browser::new(&old);
    alex.ok("POST", "/api/v1/auth/password", json!({ "name": "Alex", "password": OWNER })).await;
    let file = alex.backup().await;
    assert!(file.starts_with(b"SKEINBK1"));
    for secret in [&b"message 7"[..], b"Alex", b"notes of", old.hub.state.admin_key.as_bytes()] {
        assert!(!file.windows(secret.len()).any(|w| w == secret), "readable without the password");
    }

    let new = new_hub().await;
    let there = Browser::new(&new);
    let (end, backup_password) = there.claim().await;
    let (status, done) = there.restore(&end, PASSWORD, &file, 700_001).await;
    assert_eq!(status, 200, "{done}");
    assert_eq!((&done["user"]["name"], &done["contents"]["people"], &done["contents"]["messages"]), (&json!("Alex"), &json!(2), &json!(80)));
    assert_eq!((&done["contents"]["files"], &done["missing_files"]), (&json!(3), &json!([])));

    // Signed in right away, and everything looks the same.
    for project in ["ferry", "secret"] {
        assert_eq!(seen(&alex, project).await, seen(&there, project).await, "{project}");
    }
    let list = there.ok("GET", "/api/v1/projects/secret/scratch", Value::Null).await;
    let build = list["objects"].as_array().unwrap().iter().find(|o| o["filename"] == "build.zip").unwrap();
    let url = format!("/api/v1/projects/secret/scratch/{}", build["handle"].as_str().unwrap().trim_start_matches('#'));
    assert!(there.send("GET", &url, "").await.bytes().await.unwrap() == big);
    let settings = there.ok("GET", "/api/v1/info", Value::Null).await;
    assert_eq!((&settings["scratch_max_bytes"], &settings["byom_model"]), (&json!(7u64 << 30), &json!("my-model")));
    assert_eq!(there.ok("GET", "/api/v1/wire/config", Value::Null).await["max_msgs_per_5min"], 77);

    // The new Hub has keys of its own, and the old ones open nothing.
    let (a, b) = (&old.hub.state, &new.hub.state);
    let key = |s: &skein_hub::server::HubState| s.db.get_project_key("secret").unwrap().unwrap();
    assert!(key(b).enabled && key(a).key_fingerprint != key(b).key_fingerprint);
    assert_eq!((a.db.list_devices().unwrap().len(), b.db.list_devices().unwrap().len()), (1, 0));
    let old_key = Client::new().get(format!("{}/api/v1/projects", new.base)).header("X-Skein-Key", &a.admin_key).send().await.unwrap();
    assert_eq!(old_key.status(), StatusCode::UNAUTHORIZED);

    // Everybody signs in as before. The emergency password is the new one.
    for (name, password, works) in [("Alex", OWNER, true), ("Robin", "friend-test-password", true), ("Alex", "wrong-password-1", false)] {
        let (status, _) = Browser::new(&new).call("POST", "/api/v1/auth/password", json!({ "name": name, "password": password })).await;
        assert_eq!(status == 200, works, "{name}");
    }
    let (status, _) = Browser::new(&new).call("POST", "/api/v1/auth/backup", json!({ "password": backup_password })).await;
    assert_eq!(status, 200);

    // A restart changes nothing, and nothing is left lying around.
    let before = seen(&there, "secret").await;
    let dir = new.dir.clone();
    let cookies = there.cookies.borrow().clone();
    drop(there);
    new.hub.server_task.abort();
    drop(new);
    let again = hub_at(dir).await;
    let there = Browser { hub: &again, cookies: cookies.into() };
    assert_eq!(seen(&there, "secret").await, before);
    assert_eq!(there.ok("GET", "/api/v1/info", Value::Null).await["scratch_max_bytes"], 7u64 << 30);
    assert!(files_in(&again.dir.join("data")).iter().chain(&files_in(&again.dir.join("files"))).all(|f| !f.contains("restore")));

    // It is not empty any more.
    let (status, refused) = there.call("POST", "/api/v1/setup/restore", json!({ "recovery_key_end": end, "password": PASSWORD })).await;
    assert_eq!((status, refused["code"].as_str()), (409, Some("ERR:ALREADY_SET_UP")));
}

#[tokio::test]
async fn whatever_goes_wrong_the_new_hub_stays_empty() {
    let (old, _) = used_hub().await;
    let alex = Browser::new(&old);
    alex.ok("POST", "/api/v1/auth/password", json!({ "name": "Alex", "password": OWNER })).await;
    let file = alex.backup().await;

    let new = new_hub().await;
    let there = Browser::new(&new);
    let begin = |end: &str| json!({ "recovery_key_end": end, "password": PASSWORD });
    assert_eq!(there.call("POST", "/api/v1/setup/restore", begin("ABCDEF")).await.0, 401, "the setup code comes first");
    let (end, _) = there.claim().await;
    assert_eq!(there.call("POST", "/api/v1/setup/restore", begin("ABCDEF")).await.1["code"], "ERR:RECOVERY_KEY_MISMATCH");
    assert_eq!(there.call("POST", "/api/v1/setup/restore/finish", json!({})).await.1["code"], "ERR:RESTORE_GONE");

    let empty = || {
        assert!(new.hub.state.db.is_untouched().unwrap() && !new.hub.state.db.has_owner_user().unwrap());
        let left = [files_in(&new.dir.join("data")), files_in(&new.dir.join("files"))].concat();
        assert!(left.iter().all(|f| !f.contains("restore") && !f.ends_with(".zst")), "{left:?}");
    };
    let (status, wrong) = there.restore(&end, "not the right password", &file, 1 << 20).await;
    assert_eq!((status, wrong["code"].as_str()), (400, Some("ERR:BACKUP_PASSWORD_WRONG")));
    assert_eq!(wrong["error"], "This password does not open the backup, or the file is damaged.");
    empty();
    let mut damaged = file.clone();
    damaged[file.len() - 100] ^= 1;
    assert_eq!(there.restore(&end, PASSWORD, &damaged, 1 << 20).await.1["code"], "ERR:BACKUP_DAMAGED");
    empty();
    assert_eq!(there.restore(&end, PASSWORD, &file[..file.len() - 5000], 1 << 20).await.1["code"], "ERR:BACKUP_DAMAGED");
    empty();
    assert_eq!(there.restore(&end, PASSWORD, b"PK this is a zip", 1 << 20).await.1["error"], "This is not a Skein backup.");
    there.ok("POST", "/api/v1/setup/restore", begin(&end)).await;
    assert_eq!(there.send("PUT", "/api/v1/setup/restore/0", file[..500_000].to_vec()).await.status(), 200);
    assert_eq!(there.send("DELETE", "/api/v1/setup/restore", "").await.status(), 204);
    empty();

    // An answer gets lost and the piece comes twice, or one is skipped.
    there.ok("POST", "/api/v1/setup/restore", begin(&end)).await;
    let parts: Vec<_> = file.chunks(1 << 20).collect();
    let paths: Vec<_> = (0..parts.len()).map(|n| format!("/api/v1/setup/restore/{n}")).collect();
    let put = |n: usize| there.send("PUT", &paths[n], parts[n].to_vec());
    assert_eq!(put(0).await.status(), 200);
    assert_eq!(put(0).await.json::<Value>().await.unwrap()["next"], 1);
    assert_eq!(put(2).await.status(), 409);
    assert!(!new.hub.state.db.has_owner_user().unwrap());
    for n in 1..parts.len() {
        assert_eq!(put(n).await.status(), 200);
    }

    // Somebody used the Hub in the meantime.
    new.hub.state.db.ensure_project("other", None, skein_core::config::WireTier::T1, "").unwrap();
    assert_eq!(there.call("POST", "/api/v1/setup/restore/finish", json!({})).await.1["code"], "ERR:HUB_NOT_EMPTY");
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_restart_in_the_middle_leaves_nothing_behind() {
    let (old, _) = used_hub().await;
    let alex = Browser::new(&old);
    alex.ok("POST", "/api/v1/auth/password", json!({ "name": "Alex", "password": OWNER })).await;
    let file = alex.backup().await;
    let new = new_hub().await;
    let there = Browser::new(&new);
    let (end, _) = there.claim().await;
    there.ok("POST", "/api/v1/setup/restore", json!({ "recovery_key_end": end, "password": PASSWORD })).await;
    assert_eq!(there.send("PUT", "/api/v1/setup/restore/0", file[..file.len() - 9].to_vec()).await.status(), 200);
    let names = || [files_in(&new.dir.join("data")), files_in(&new.dir.join("files"))].concat();
    assert_eq!(names().iter().filter(|f| f.starts_with(".skein-restore-")).count(), 4, "database, its log and the files");
    // A power cut: nothing is tidied up.
    let copy = TestDir::new("full");
    copy_dir_all(&new.dir, &copy).unwrap();

    let after = hub_at(copy).await;
    let left = [files_in(&after.dir.join("data")), files_in(&after.dir.join("files"))].concat();
    assert!(left.iter().all(|f| !f.contains("restore")), "{left:?}");
    let there = Browser::new(&after);
    let (end, _) = there.claim().await;
    assert_eq!(there.restore(&end, PASSWORD, &file, 1 << 20).await.0, 200, "and the next try works");
}

#[tokio::test]
async fn only_the_owner_gets_a_backup_and_the_address_works_once() {
    let (hub, _) = used_hub().await;
    let robin = Browser::new(&hub);
    robin.ok("POST", "/api/v1/auth/password", json!({ "name": "Robin", "password": "friend-test-password" })).await;
    let wish = json!({ "password": PASSWORD });
    assert_eq!(robin.call("POST", "/api/v1/backup", wish.clone()).await.0, 403);
    assert_eq!(Browser::new(&hub).call("POST", "/api/v1/backup", wish.clone()).await.0, 401);

    let alex = Browser::new(&hub);
    alex.ok("POST", "/api/v1/auth/password", json!({ "name": "Alex", "password": OWNER })).await;
    assert_eq!(alex.call("POST", "/api/v1/backup", json!({ "password": "short" })).await.1["code"], "ERR:BACKUP_PASSWORD_SHORT");
    let made = alex.ok("POST", "/api/v1/backup", wish).await;
    let url = format!("{}{}", hub.base, made["url"].as_str().unwrap());
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 200);
    assert_eq!(reqwest::get(&url).await.unwrap().status(), 404);
    assert_eq!(reqwest::get(format!("{}/api/v1/backup/guess", hub.base)).await.unwrap().status(), 404);

    // A file that is gone from the disk does not stop the backup, and it is named.
    let gone = hub.hub.state.db.list_scratch(Some("ferry")).unwrap()[0].handle.clone();
    std::fs::remove_file(hub.dir.join(format!("files/{}.zst", gone.trim_start_matches('#')))).unwrap();
    let file = alex.backup().await;
    let new = new_hub().await;
    let there = Browser::new(&new);
    let (end, _) = there.claim().await;
    let (status, done) = there.restore(&end, PASSWORD, &file, 1 << 24).await;
    assert_eq!((status, &done["missing_files"]), (200, &json!(["notes.txt"])));
}

/// The memory of the old Hub went to a server of its own, with a key from a variable there. The new Hub reads no
/// variable because a file names it, and sends nothing to that address before its owner chose again.
#[tokio::test]
async fn a_backup_does_not_say_where_the_new_hub_sends_keys_and_notes() {
    use axum::{extract::State, http::HeaderMap, routing::get, Json, Router};
    use std::sync::{Arc, Mutex};
    type Seen = Arc<Mutex<Vec<String>>>;
    async fn models(State(seen): State<Seen>, headers: HeaderMap) -> Json<Value> {
        seen.lock().unwrap().push(format!("{:?}", headers.get("authorization")));
        Json(json!({ "data": [{ "id": "some-model" }] }))
    }
    const NAME: &str = "SKEIN_TEST_KEY_OF_THIS_MACHINE";
    std::env::set_var(NAME, "key-of-this-machine");
    let seen = Seen::default();
    let app = Router::new().fallback(get(models).post(models)).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let elsewhere = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let with_server = |cfg: &mut SkeinConfig| {
        cfg.memory.provider = "lmstudio".into();
        cfg.memory.base_url = elsewhere.clone();
        cfg.memory.api_key_env = Some(NAME.into());
    };

    let dir = TestDir::new("full_model");
    let old = hub_with(dir.clone(), with_server).await;
    let alex = Browser::new(&old);
    let (end, _) = alex.claim().await;
    alex.ok("POST", "/api/v1/setup/finish", json!({ "recovery_key_end": end, "name": "Alex", "password": OWNER })).await;
    alex.ok("PATCH", "/api/v1/memory/config", json!({ "model": "some-model" })).await;
    alex.ok("POST", "/api/v1/memory/test", json!({})).await;
    assert!(seen.lock().unwrap().iter().any(|key| key.contains("key-of-this-machine")), "the config file of a machine may name one");
    let file = alex.backup().await;

    let new = new_hub().await;
    let there = Browser::new(&new);
    let (end, _) = there.claim().await;
    let (status, answer) = there.restore(&end, PASSWORD, &file, 4 << 20).await;
    assert_eq!(status, 200, "{answer}");
    seen.lock().unwrap().clear();
    there.ok("POST", "/api/v1/memory/test", json!({})).await;
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
    assert!(new.hub.state.db.saved_settings().choose_memory, "the owner is asked once");

    // Also when they choose that server again: the variable stays out of it.
    there.send("PATCH", "/api/v1/memory/config", json!({ "provider": "lmstudio", "base_url": elsewhere, "model": "some-model" }).to_string()).await;
    there.ok("POST", "/api/v1/memory/test", json!({})).await;
    let sent = seen.lock().unwrap().clone();
    assert!(!sent.is_empty() && !sent.iter().any(|key| key.contains("key-of-this-machine")), "{sent:?}");
}
