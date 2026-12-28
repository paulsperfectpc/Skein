//! Memory with a slow model: no agent waits, nothing gets lost, nothing is stored twice.

use axum::{extract::State, routing::post, Json, Router};
use serde_json::{json, Value};
use skein_core::config::{MemoryConfig, SecurityMode, SkeinConfig};
use skein_hub::{start_hub, RunningHub};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::{AtomicUsize, Ordering}, Arc},
    time::{Duration, Instant},
};

const P: &str = "/api/v1/projects/demo";

struct Model {
    /// How often it was asked to write a note.
    notes: AtomicUsize,
    delay: Duration,
}

/// Stands in for Ollama. It knows two meanings: signing in, and everything else.
async fn model(delay_ms: u64) -> (String, Arc<Model>) {
    let model = Arc::new(Model { notes: AtomicUsize::new(0), delay: Duration::from_millis(delay_ms) });
    async fn chat(State(m): State<Arc<Model>>, Json(q): Json<Value>) -> Json<Value> {
        let q = q.to_string();
        m.notes.fetch_add(q.contains("Tool: Edit") as usize, Ordering::SeqCst);
        tokio::time::sleep(m.delay).await;
        let title = ["Fixed login", "Changed colors", "Wrote docs"].into_iter().find(|t| q.contains(t)).unwrap_or("Other");
        let note = json!({"type": "bugfix", "title": title, "facts": ["a fact"], "narrative": format!("About {title}."), "concepts": ["gotcha"],
            "request": "r", "investigated": "i", "learned": "l", "completed": "c", "next_steps": "n"});
        Json(json!({"message": {"content": note.to_string()}}))
    }
    async fn embed(Json(q): Json<Value>) -> Json<Value> {
        let text = q["prompt"].as_str().unwrap().to_lowercase();
        let sign_in = text.contains("login") || text.contains("authentication");
        Json(json!({"embedding": if sign_in { [3.0, 0.1] } else { [0.1, 3.0] }}))
    }
    let app = Router::new().route("/api/chat", post(chat)).route("/api/embeddings", post(embed)).with_state(model.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, model)
}

fn folder() -> PathBuf {
    std::env::temp_dir().join(format!("skein-memory-{}", uuid::Uuid::new_v4()))
}

async fn hub(dir: &Path, model_url: &str) -> (RunningHub, String) {
    hub_with(dir, |memory| {
        memory.provider = "ollama".to_string();
        memory.base_url = model_url.to_string();
        memory.enable_vectors = true;
    })
    .await
}

async fn hub_with(dir: &Path, change: impl FnOnce(&mut MemoryConfig)) -> (RunningHub, String) {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.data_dir = dir.to_string_lossy().to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.security.mode = SecurityMode::Open;
    cfg.memory.provider = "deterministic".to_string();
    change(&mut cfg.memory);
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    (hub, base)
}

async fn send(base: &str, path: &str, body: Value) -> Value {
    static HTTP: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(reqwest::Client::new);
    let r = HTTP.post(format!("{base}{path}")).json(&body).send().await.unwrap();
    assert!(r.status().is_success(), "{path}: {}", r.status());
    r.json().await.unwrap()
}

fn step(output: &str, id: &str) -> Value {
    json!({"session_id": "s1", "event_id": id, "agent_name": "C", "agent_runtime": "claude", "tool_name": "Edit", "tool_output": output})
}

async fn titles(base: &str, query: &str) -> Vec<String> {
    let r: Value = reqwest::get(format!("{base}{P}/memory/search?q={query}")).await.unwrap().json().await.unwrap();
    r["results"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap().to_string()).collect()
}

async fn until(what: &str, base: &str, query: &str, want: &[&str]) {
    for _ in 0..200 {
        if titles(base, query).await == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what}: {:?}", titles(base, query).await);
}

#[tokio::test]
async fn an_agent_never_waits_and_a_repeated_event_is_stored_once() {
    let (url, model) = model(1500).await;
    let dir = folder();
    let (_hub, base) = hub(&dir, &url).await;
    let hooks = format!("{P}/memory/hooks");
    // The worker loads the token counter once. In a test it shares one thread with the answers, in a real Hub it does not.
    skein_core::guardrails::count_tokens("load it now");
    for (n, output) in ["Fixed login", "Changed colors", "Wrote docs", "Wrote docs"].into_iter().enumerate() {
        let start = Instant::now();
        // The last one is the third event again.
        let answer = send(&base, &format!("{hooks}/post_tool_use"), step(output, &format!("e{}", n.min(2)))).await;
        assert!(start.elapsed() < Duration::from_millis(1200), "the agent waited {:?}", start.elapsed());
        assert_eq!(answer["repeated"] == true, n == 3, "{answer}");
    }
    let end = send(&base, &format!("{hooks}/session_end"), step("", "end")).await;
    assert_eq!((&end["queued"], &end["completed"]), (&json!(true), &json!(true)));

    until("all notes, newest first", &base, "", &["Wrote docs", "Changed colors", "Fixed login"]).await;
    until("same meaning, other word, nothing unrelated", &base, "authentication", &["Fixed login"]).await;
    let sums: Value = reqwest::get(format!("{base}{P}/memory/summaries")).await.unwrap().json().await.unwrap();
    assert_eq!(sums["summaries"][0]["learned"], "l", "the summary comes after the notes");
    assert_eq!(model.notes.load(Ordering::SeqCst), 3, "each note is written once");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn waiting_notes_survive_a_restart_and_a_new_project_key() {
    let (slow, _) = model(60_000).await;
    let (fast, _) = model(0).await;
    let dir = folder();
    let (hub1, base) = hub(&dir, &slow).await;
    let key = |rotate: bool| json!({"enabled": true, "rotate": rotate});
    send(&base, &format!("{P}/encryption"), key(false)).await;
    send(&base, &format!("{P}/memory/hooks/post_tool_use"), step("Fixed login", "e1")).await;
    send(&base, &format!("{P}/memory/hooks/post_tool_use"), step("Changed colors", "e2")).await;
    send(&base, &format!("{P}/encryption"), key(true)).await;
    let job = hub1.state.db.next_memory_job().unwrap().unwrap();
    assert!(job.payload.starts_with("ENC:v1:"), "a waiting event is sealed: {}", job.payload);
    assert_eq!(job.waiting, 2);
    hub1.server_task.abort();
    drop(hub1);

    let (_hub2, base) = hub(&dir, &fast).await;
    until("both notes after the restart", &base, "", &["Changed colors", "Fixed login"]).await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn search_by_meaning_works_without_any_model_server() {
    let dir = folder();
    let (hub, base) = hub_with(&dir, |_| {}).await;
    let project = P.rsplit('/').next().unwrap();
    let old_notes = ["Users can recover their account by email", "Bumped tokio to 1.40", "\u{1F9F6}"];
    for title in old_notes {
        hub.state.db.insert_observation("s0", project, "C", "change", title, None, &[], "", &[], &[], &[], None, 0).unwrap();
    }
    // Fixed rules write this note, and it wakes the worker, which also takes the notes from before.
    send(&base, &format!("{P}/memory/hooks/post_tool_use"), step("ok", "e1")).await;
    until("found by meaning, past a note without words", &base, "password%20reset", &old_notes[..1]).await;
    let _ = std::fs::remove_dir_all(dir);
}
