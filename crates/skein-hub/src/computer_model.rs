//! The memory model on one of the owner's computers. The Hub cannot reach a computer, so its worker asks
//! for a text here, lets a model there write the note, and brings it back with the next question.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{anyhow, bail, Result};
use axum::{extract::State, http::{HeaderMap, Method, StatusCode}, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{sync::{oneshot, Notify}, time::{timeout_at, Instant}};

use crate::guest::{api_err, is_link_guest, ApiErr};
use crate::server::{authorize, err_500, HubState};

/// Shorter than the 100 seconds after which Cloudflare gives up on an answer.
const HOLD: Duration = Duration::from_secs(25);
/// Without a question for this long, the computer is gone.
const GONE_AFTER: Duration = Duration::from_secs(60);
const ANSWER_WITHIN: Duration = Duration::from_secs(180);

#[derive(Clone, Serialize)]
struct Job {
    id: String,
    system: String,
    prompt: String,
    schema: Value,
}

struct Computer {
    name: String,
    model: String,
    about: String,
    seen: Instant,
    jobs: VecDeque<Job>,
    open: HashMap<String, oneshot::Sender<Result<String, String>>>,
    news: Arc<Notify>,
}

impl Computer {
    /// While its model writes, it asks nothing.
    fn is_there(&self) -> bool {
        !self.open.is_empty() || self.seen.elapsed() < GONE_AFTER
    }
}

#[derive(Default)]
pub struct Computers(Mutex<HashMap<String, Computer>>);

impl Computers {
    /// What writes the notes there, like `claude haiku`.
    pub(crate) fn model_of(&self, runner_id: &str) -> Option<String> {
        self.0.lock().unwrap().get(runner_id).filter(|c| c.is_there()).map(|c| c.model.clone())
    }

    pub(crate) async fn ask(&self, runner_id: &str, system: &str, prompt: &str, schema: &Value) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let (answer, answered) = oneshot::channel();
        let name = {
            let mut computers = self.0.lock().unwrap();
            let Some(computer) = computers.get_mut(runner_id).filter(|c| c.is_there()) else {
                bail!("The computer that writes the notes is not connected.");
            };
            computer.jobs.push_back(Job { id: id.clone(), system: system.into(), prompt: prompt.into(), schema: schema.clone() });
            computer.open.insert(id.clone(), answer);
            computer.news.notify_one();
            computer.name.clone()
        };
        let result = tokio::time::timeout(ANSWER_WITHIN, answered).await;
        if let Some(computer) = self.0.lock().unwrap().get_mut(runner_id) {
            computer.open.remove(&id);
            computer.jobs.retain(|j| j.id != id);
        }
        match result {
            Ok(Ok(answer)) => answer.map_err(|e| anyhow!("{name}: {e}")),
            _ => bail!("{name} took too long to write a note."),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Work {
    runner_id: String,
    name: String,
    /// The tool and its model, like `claude haiku` or `ollama qwen3:4b`.
    model: String,
    /// What the owner should know before choosing it: the hardware, and how long a note takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done: Option<Done>,
}

#[derive(Serialize, Deserialize)]
struct Done {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn short(text: &str, most: usize) -> String {
    text.trim().chars().filter(|c| !c.is_control()).take(most).collect()
}

/// The worker brings a note, and waits for the next text.
pub(crate) async fn work(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    Json(req): Json<Work>,
) -> Result<Json<Value>, ApiErr> {
    let body = serde_json::to_vec(&req).map_err(err_500)?;
    let ctx = authorize(&state, &headers, &Method::POST, "/api/v1/memory/computers/work", &body, None, false)?;
    // The texts come from every project. The wall for members already keeps their computers out.
    if is_link_guest(&ctx) || !(ctx.is_admin || ctx.allowed_projects.iter().any(|p| p == "*")) {
        return Err(api_err(StatusCode::FORBIDDEN, "ERR:OWNER_REQUIRED", "only a computer of the owner can write the memory"));
    }
    if !ctx.is_admin && !state.db.runner_belongs_to(&req.runner_id, &ctx.device_fp).map_err(err_500)? {
        return Err(api_err(StatusCode::FORBIDDEN, "ERR:FORBIDDEN", "this Skein Connect belongs to another computer"));
    }
    let model = short(&req.model, 80);
    let until = Instant::now() + HOLD;
    let computers = &state.byom.computers;
    let news = {
        let mut computers = computers.0.lock().unwrap();
        let computer = computers.entry(req.runner_id.clone()).or_insert_with(|| Computer {
            name: String::new(),
            model: String::new(),
            about: String::new(),
            seen: Instant::now(),
            jobs: VecDeque::new(),
            open: HashMap::new(),
            news: Arc::default(),
        });
        computer.name = short(&req.name, 80);
        computer.model = model.clone();
        computer.about = short(req.about.as_deref().unwrap_or_default(), 200);
        computer.seen = Instant::now();
        if let Some(done) = req.done {
            if let Some(answer) = computer.open.remove(&done.id) {
                let error = || short(done.error.as_deref().unwrap_or("no note came back"), 300);
                let _ = answer.send(done.text.ok_or_else(error));
            }
        }
        computer.news.clone()
    };
    {
        let memory = &mut state.config.write().unwrap().memory;
        if memory.provider == "computer" && memory.computer.as_deref() == Some(&req.runner_id) && memory.model != model {
            // Another tool was chosen on the computer.
            memory.model = model;
            state.db.save_memory_config(memory).map_err(err_500)?;
        }
    }
    loop {
        if let Some(computer) = computers.0.lock().unwrap().get_mut(&req.runner_id) {
            computer.seen = Instant::now();
            if let Some(job) = computer.jobs.pop_front() {
                return Ok(Json(json!({ "job": job })));
            }
        }
        if timeout_at(until, news.notified()).await.is_err() {
            return Ok(Json(json!({ "job": null })));
        }
    }
}

/// The computers that are ready to write notes right now.
pub(crate) async fn list(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<Json<Value>, ApiErr> {
    authorize(&state, &headers, &Method::GET, "/api/v1/memory/computers", b"", None, true)?;
    let computers = state.byom.computers.0.lock().unwrap();
    let mut ready: Vec<_> = computers
        .iter()
        .filter(|(_, c)| c.is_there())
        .map(|(id, c)| json!({ "runner_id": id, "name": c.name, "model": c.model, "about": c.about }))
        .collect();
    ready.sort_by_key(|c| c["name"].to_string());
    Ok(Json(json!({ "computers": ready })))
}
