//! Memory: a hook only stores what happened, and a worker writes the notes, so no agent waits for a model.

use anyhow::Result;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tracing::warn;

use skein_core::{
    config::MemoryConfig,
    db::search_words,
    db_memory::SessionLine,
    guardrails::{count_tokens, redact_sensitive, tidy_event, PRIVATE},
    mem_save::{MAX_FILES, MAX_NOTES, MAX_NOTE_CHARS, MAX_SUMMARY_CHARS, MAX_TITLE_CHARS, NOTE_TYPES},
    security::sha256_hex,
    skills::canonical_runtime,
    types::{HookEventPayload, MemoryFilter, MemorySearchItem, Observation, Origin, SessionSummary, SAVED_SESSION},
};

use crate::{
    byom::{embedding_model, ExtractedObservation, ExtractedSummary, NOTHING},
    meaning,
    server::HubState,
};

/// With more jobs than this waiting, the fixed rules write the notes until the model has caught up.
const MAX_WAITING: i64 = 200;
/// Models from Ollama score unrelated texts well above 0, so less than this is not a match.
// shortcut: one limit for all of them and never measured, the built-in model has its own
const MIN_LIKENESS_OLLAMA: f32 = 0.55;

pub(crate) fn is_instant(cfg: &MemoryConfig) -> bool {
    matches!(cfg.provider.as_str(), "deterministic" | "none")
}

/// As long as one message of an agent may be. The newest words stay.
const MAX_SAID_CHARS: usize = 4000;

fn costs_money(cfg: &MemoryConfig) -> bool {
    let free = match cfg.provider.as_str() {
        // Any other tool there uses up the plan of its owner.
        "computer" => cfg.model.starts_with("ollama"),
        provider => matches!(provider, "ollama" | "lmstudio"),
    };
    !is_instant(cfg) && !free
}

/// Asks for what one agent wrote, on one computer, or for one person. An empty field asks for nothing.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct Wrote {
    #[serde(default)]
    agent: String,
    #[serde(default)]
    computer: String,
    #[serde(default)]
    person: String,
}

impl Wrote {
    /// The sessions it leaves, or `None` for all of them.
    pub(crate) fn sessions(&self, from: &HashMap<String, Origin>) -> Option<Vec<String>> {
        let asks = [&self.agent, &self.computer, &self.person];
        let fits = |o: &Origin| asks.iter().zip([&o.agent, &o.computer, &o.person]).all(|(asked, is)| asked.is_empty() || *asked == is);
        (!asks.iter().all(|a| a.is_empty())).then(|| from.iter().filter(|(_, o)| fits(o)).map(|(id, _)| id.clone()).collect())
    }
}

/// Writes on each entry of an answer who it is `from`. Entries name their session in one of three ways.
pub(crate) fn say_from(mut answer: Value, from: &HashMap<String, Origin>) -> Value {
    let lists = answer.as_object_mut().into_iter().flat_map(|o| o.values_mut()).filter_map(Value::as_array_mut);
    for entry in lists.flatten() {
        let session = ["session_id", "memory_session_id", "content_session_id"].iter().find_map(|k| entry[*k].as_str());
        if let Some(origin) = session.and_then(|s| from.get(s)) {
            entry["from"] = json!(origin);
        }
    }
    answer
}

impl HubState {
    /// Sessions for the list, each with a name: what the person asked for, what the summary says, or its first note.
    pub(crate) fn session_list(
        &self,
        project: &str,
        only: Option<&[String]>,
        limit: usize,
        may_delete: impl Fn(&str) -> bool,
    ) -> Result<Vec<Value>> {
        let mut found = Vec::new();
        for SessionLine { mut session, notes, prompts, first_note } in self.db.session_lines(project, only, limit)? {
            self.open(project, session.initial_prompt.as_mut());
            let mut title = session.initial_prompt.clone().unwrap_or_default();
            if title.trim().is_empty() {
                if let Some(mut summary) = self.db.session_summary(project, &session.memory_session_id)? {
                    self.open(project, [&mut summary.request]);
                    title = summary.request;
                }
            }
            if title.trim().is_empty() {
                title = first_note.unwrap_or_default();
            }
            let mut line = json!(session);
            line["title"] = json!(title);
            line["notes"] = json!(notes);
            line["prompts"] = json!(prompts);
            line["may_delete"] = json!(may_delete(&session.content_session_id));
            found.push(line);
        }
        Ok(found)
    }

    pub(crate) fn use_memory_config(&self, next: MemoryConfig) -> Result<()> {
        self.db.save_memory_config(&next)?;
        self.db.update_saved_settings(|s| s.choose_memory = false)?;
        *self.byom.problem.write().unwrap() = None;
        self.config.write().unwrap().memory = next;
        Ok(())
    }

    pub(crate) fn queue_memory(&self, project: &str, kind: &str, payload: &HookEventPayload) -> Result<()> {
        let mut event = serde_json::to_value(payload)?;
        tidy_event(&mut event);
        {
            let _no_rotation = self.dek_lock.read().unwrap();
            if kind == "summary" {
                // The new job takes the place of the one that still waits, so it also takes over what the agent said.
                if let Some(mut waiting) = self.db.waiting_summary(project, &payload.session_id)? {
                    self.open(project, [&mut waiting]);
                    let earlier: Value = serde_json::from_str(&waiting).unwrap_or_default();
                    let said = [&earlier, &event].map(|e| e["last_assistant_message"].as_str().unwrap_or_default().trim().to_string());
                    let said = said.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
                    let too_many = said.chars().count().saturating_sub(MAX_SAID_CHARS);
                    event["last_assistant_message"] = json!(said.chars().skip(too_many).collect::<String>());
                }
            }
            let sealed = self.seal(project, &event.to_string())?;
            self.db.queue_memory_job(project, &payload.session_id, kind, &sealed)?;
        }
        self.memory_wake.notify_one();
        Ok(())
    }

    /// Finds notes and sessions with the same words, and notes that mean the same.
    pub(crate) async fn search_memory(
        &self,
        project: &str,
        query: Option<&str>,
        filter: &MemoryFilter,
        limit: usize,
    ) -> Result<Vec<MemorySearchItem>> {
        let query = query.map(str::trim).unwrap_or_default();
        let words = self.db.search_memory_index(project, Some(query), filter, limit)?;
        let texts = self.search_texts(project, query, filter, limit)?;
        if query.is_empty() {
            return Ok(merge([words, texts, Vec::new()], limit));
        }
        let cfg = self.config.read().unwrap().memory.clone();
        let vector = tokio::time::timeout(Duration::from_secs(3), self.byom.embed_text(&cfg, query, true)).await;
        let mut near = Vec::new();
        if let Ok(Some(vector)) = vector {
            let model = embedding_model(&cfg);
            let enough = if model == meaning::MODEL { meaning::MIN_LIKENESS } else { MIN_LIKENESS_OLLAMA };
            near = self.db.nearest_notes(project, model, filter, &vector, limit)?;
            near.retain(|(_, likeness)| *likeness >= enough);
        }
        Ok(merge([words, texts, near.into_iter().map(|(item, _)| item).collect()], limit))
    }

    /// Summaries and prompts can be sealed with the key of the project, so the database cannot search them.
    // shortcut: reads the newest 200, add a sealed index when somebody misses an older session
    fn search_texts(&self, project: &str, query: &str, filter: &MemoryFilter, limit: usize) -> Result<Vec<MemorySearchItem>> {
        let (since, until) = filter.span()?;
        let asks = |kind: &str| filter.types.split(',').any(|t| t.trim().eq_ignore_ascii_case(kind));
        let item = |id, session: &str, kind: &str, title: &str, text: String, at| {
            let title = title.chars().take(160).collect();
            let found = MemorySearchItem { id, session_id: session.into(), kind: kind.into(), obs_type: kind.into(), title,
                agent_name: String::new(), est_tokens: count_tokens(&text), created_at_epoch: at };
            (text.to_lowercase(), found)
        };
        let mut all = Vec::new();
        // Not in the plain list, and not with a file: a summary belongs to a session, not to a file.
        if filter.file.trim().is_empty() && (asks("summary") || (filter.types.trim().is_empty() && !query.is_empty())) {
            for s in self.summaries(project, 200)? {
                let text = [&*s.request, &s.investigated, &s.learned, &s.completed, &s.next_steps].join("\n");
                all.push(item(s.id, &s.memory_session_id, "summary", &s.request, text, s.created_at_epoch));
            }
        }
        // Only when asked for: the best match for a question would be the question itself.
        if asks("prompt") {
            for p in self.prompts(project, None, 200)? {
                all.push(item(p.id, &p.content_session_id, "prompt", &p.prompt_text, p.prompt_text.clone(), p.created_at_epoch));
            }
        }
        let words: Vec<String> = search_words(query).iter().map(|w| w.to_lowercase()).collect();
        let mut found: Vec<(usize, MemorySearchItem)> = all
            .into_iter()
            .filter(|(_, item)| (since..=until).contains(&item.created_at_epoch))
            .filter(|(_, item)| filter.sessions.as_ref().is_none_or(|only| only.contains(&item.session_id)))
            .map(|(text, item)| (words.iter().filter(|w| text.contains(*w)).count(), item))
            .filter(|(hits, _)| hits * 2 >= words.len())
            .collect();
        found.sort_by_key(|(hits, item)| (std::cmp::Reverse(*hits), std::cmp::Reverse(item.created_at_epoch)));
        Ok(found.into_iter().take(limit).map(|(_, item)| item).collect())
    }

    /// Turns one batch of notes into numbers. Returns false when there is nothing to do or Ollama does not answer.
    async fn add_vectors(&self) -> bool {
        let cfg = self.config.read().unwrap().memory.clone();
        let model = embedding_model(&cfg);
        let notes = self.db.notes_without_vector(model, 64).unwrap_or_default();
        let mut progressed = false;
        for note in &notes {
            if self.db.is_project_deleted(&note.project).unwrap_or(false) {
                continue;
            }
            // Not the narrative: it is sealed with the key of the project, and the numbers would give parts of it away.
            let text = format!("{}\n{}", note.title, note.facts.join("\n"));
            let vector = match self.byom.embed_text(&cfg, &text, false).await {
                Some(vector) => vector,
                // No known word. Stored empty, so that the note does not come up again.
                None if model == meaning::MODEL => Vec::new(),
                None => return false,
            };
            if let Err(e) = self.db.store_note_vector(note.id, &note.project, model, &vector) {
                warn!("cannot store the meaning of note {}: {e:#}", note.id);
                return false;
            }
            progressed = true;
        }
        progressed
    }
}

/// Reciprocal rank fusion: what several searches found comes before what only one found.
fn merge(lists: [Vec<MemorySearchItem>; 3], limit: usize) -> Vec<MemorySearchItem> {
    let mut found: HashMap<(String, i64), (f32, MemorySearchItem)> = HashMap::new();
    for list in lists {
        for (rank, item) in list.into_iter().enumerate() {
            found.entry((item.kind.clone(), item.id)).or_insert((0.0, item)).0 += 1.0 / (60.0 + rank as f32);
        }
    }
    let mut all: Vec<_> = found.into_values().collect();
    // On a tie the summary: at least half of the words are in it, a note may have only one of them.
    let order = |item: &MemorySearchItem| (item.kind == "summary", item.created_at_epoch, item.id);
    all.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| order(&b.1).cmp(&order(&a.1))));
    all.into_iter().take(limit).map(|(_, item)| item).collect()
}

/// Writes the waiting notes one after the other, oldest first, also after a restart of the Hub.
pub(crate) async fn run_worker(state: Arc<HubState>) {
    // shortcut: starts at 0 again when the Hub restarts, store it when the limit has to hold to the token
    let mut spent = (chrono::Utc::now().date_naive(), 0u64);
    loop {
        let Some(job) = state.db.next_memory_job().unwrap_or_default() else {
            if !state.add_vectors().await {
                tokio::select! {
                    _ = state.memory_wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
            }
            continue;
        };
        let mut cfg = state.config.read().unwrap().memory.clone();
        let today = chrono::Utc::now().date_naive();
        if spent.0 != today {
            spent = (today, 0);
        }
        let over_limit = costs_money(&cfg) && cfg.daily_token_cap > 0 && spent.1 >= cfg.daily_token_cap;
        if over_limit {
            state.byom.report("Today's token limit is used up, so the fixed rules write the notes until midnight UTC.");
        }
        if over_limit || job.waiting > MAX_WAITING {
            cfg.provider = "deterministic".to_string();
        }
        match write(&state, &job, &cfg).await {
            // shortcut: a crash between the note and this line writes the note twice
            Ok(done) => {
                spent.1 += done["byom_tokens"].as_u64().unwrap_or(0);
                if let Err(e) = state.db.finish_memory_job(job.id) {
                    warn!("cannot remove a finished memory job: {e:#}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
            Err(e) => {
                let again = state.db.retry_memory_job(job.id).unwrap_or(true);
                warn!("a memory {} of project {} failed, trying again: {again}: {e:#}", job.kind, job.project);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

async fn write(state: &Arc<HubState>, job: &skein_core::db_memory::MemoryJob, cfg: &MemoryConfig) -> Result<Value> {
    if state.db.is_project_deleted(&job.project).unwrap_or(false) {
        return Ok(json!({ "skipped": true, "reason": "project_deleted" }));
    }
    let mut text = job.payload.clone();
    state.open(&job.project, [&mut text]);
    let payload: HookEventPayload = serde_json::from_str(&text)?;
    match job.kind.as_str() {
        "summary" => write_summary(state, &job.project, &payload, cfg).await,
        _ => write_note(state, &job.project, &payload, cfg).await,
    }
}

pub(crate) async fn write_note(
    state: &Arc<HubState>,
    project: &str,
    payload: &HookEventPayload,
    cfg: &MemoryConfig,
) -> Result<Value> {
    let (extracted, byom_tokens) = state.byom.extract_observation(cfg, payload).await;
    if state.db.is_project_deleted(project).unwrap_or(false) {
        return Ok(json!({ "skipped": true, "reason": "project_deleted" }));
    }
    if extracted.r#type == NOTHING {
        return Ok(json!({ "skipped": true, "reason": "nothing_to_remember", "byom_tokens": byom_tokens }));
    }
    let obs = store_note(state, project, &payload.session_id, &payload.agent_name, &extracted, &payload.files_read, &payload.files_modified, byom_tokens).await?;
    Ok(json!({ "observation": obs, "byom_tokens": byom_tokens, "primary_quota_tokens": 0 }))
}

/// Stores a note that is written already, by the memory model or by the agent itself.
#[allow(clippy::too_many_arguments)]
async fn store_note(
    state: &Arc<HubState>,
    project: &str,
    session_id: &str,
    agent_name: &str,
    note: &ExtractedObservation,
    files_read: &[String],
    files_modified: &[String],
    byom_tokens: u64,
) -> Result<Observation> {
    let mut obs = {
        let _no_rotation = state.dek_lock.read().unwrap();
        let narrative = state.seal(project, &note.narrative)?;
        state.db.insert_observation(
            session_id,
            project,
            agent_name,
            &note.r#type,
            &note.title,
            note.subtitle.as_deref(),
            &note.facts,
            &narrative,
            &note.concepts,
            files_read,
            files_modified,
            None,
            byom_tokens,
        )
    }?;
    obs.narrative = note.narrative.clone();
    let _ = state.db.record_savings(project, Some(agent_name), 0, 0, 0, byom_tokens, 0, 0, 0, false);
    state.sync_metrics_kv(project).await;
    state.emit_event("memory", project, json!({"kind": "observation", "record": obs}));
    state.memory_wake.notify_one(); // for the meaning of this note
    Ok(obs)
}

pub(crate) async fn write_summary(
    state: &Arc<HubState>,
    project: &str,
    payload: &HookEventPayload,
    cfg: &MemoryConfig,
) -> Result<Value> {
    let prompts = state
        .prompts(project, Some(&payload.session_id), 100)
        .unwrap_or_default();
    let obs = state
        .session_observations(project, &payload.session_id)
        .unwrap_or_default();
    let last_message = payload.last_assistant_message.as_deref().map(redact_sensitive);
    let mut before = state.db.session_summary(project, &payload.session_id)?;
    if let Some(before) = &mut before {
        state.open(project, crate::vault::summary_texts(before));
        // The end of a session tells nothing that its last turn did not tell.
        let newest = prompts.iter().map(|p| p.created_at_epoch).chain(obs.iter().map(|o| o.created_at_epoch)).max();
        if last_message.is_none() && newest < Some(before.created_at_epoch) {
            return Ok(json!({ "summary": before, "unchanged": true }));
        }
    }
    let (extracted, byom_tokens) =
        state.byom.synthesize_summary(cfg, &prompts, &obs, last_message.as_deref(), before.as_ref()).await;
    if state.db.is_project_deleted(project).unwrap_or(false) {
        return Ok(json!({ "skipped": true, "reason": "project_deleted" }));
    }
    let summary = store_summary(state, project, &payload.session_id, &payload.agent_name, &extracted, byom_tokens).await?;

    let (evolved_skills, _, _) = crate::v2_routes::maybe_auto_evolve_skills(
        state,
        project,
        Some(&summary),
        &obs,
        "Auto-evolved from session summary",
    )
    .await;
    Ok(json!({
        "summary": summary,
        "byom_tokens": byom_tokens,
        "primary_quota_tokens": 0,
        "skills_evolved": evolved_skills.len()
    }))
}

/// Stores the summary of a session that is written already, by the memory model or by the agent itself.
async fn store_summary(
    state: &Arc<HubState>,
    project: &str,
    session_id: &str,
    agent_name: &str,
    text: &ExtractedSummary,
    byom_tokens: u64,
) -> Result<SessionSummary> {
    let mut summary = {
        let _no_rotation = state.dek_lock.read().unwrap();
        let seal = |t: &str| state.seal(project, t);
        state.db.upsert_session_summary(
            session_id,
            project,
            &seal(&text.request)?,
            &seal(&text.investigated)?,
            &seal(&text.learned)?,
            &seal(&text.completed)?,
            &seal(&text.next_steps)?,
        )
    }?;
    state.open(project, crate::vault::summary_texts(&mut summary));
    let _ = state.db.record_savings(project, Some(agent_name), 0, 0, 0, byom_tokens, 0, 0, 0, false);
    state.sync_metrics_kv(project).await;
    state.emit_event("memory", project, json!({"kind": "summary", "record": summary}));
    Ok(summary)
}

// ---------- mem_save: an agent writes its own notes ----------

const MAX_FILE_CHARS: usize = 300;

/// What one call of `mem_save` asks to store, checked and without secrets or private parts.
pub(crate) struct NotesToSave {
    notes: Vec<(ExtractedObservation, Vec<String>)>,
    summary: Option<ExtractedSummary>,
    private: usize,
    /// The kind of helper inside the agent that saved this, or empty.
    helper: String,
}

/// Checks the arguments of `mem_save`. The error names the limit, so that the agent can send it again shorter.
pub(crate) fn read_notes(args: &Value) -> std::result::Result<NotesToSave, String> {
    let text = |value: &Value, name: &str, what: &str, max: usize| -> std::result::Result<String, String> {
        let text = match &value[name] {
            Value::Null => "",
            Value::String(text) => text.trim(),
            _ => return Err(format!("{what}: `{name}` has to be text")),
        };
        let chars = text.chars().count();
        if chars > max {
            return Err(format!("{what}: `{name}` has {chars} characters, the limit is {max}"));
        }
        Ok(redact_sensitive(text))
    };
    let empty = Vec::new();
    let list = match &args["notes"] {
        Value::Null => &empty,
        Value::Array(list) => list,
        _ => return Err("`notes` has to be a list".to_string()),
    };
    if list.len() > MAX_NOTES {
        return Err(format!("{} notes in one call, the limit is {MAX_NOTES}. Send the rest in a second call", list.len()));
    }
    let (mut notes, mut private) = (Vec::new(), 0);
    for (i, note) in list.iter().enumerate() {
        let what = format!("note {}", i + 1);
        let kind = note["type"].as_str().unwrap_or("discovery").trim().to_lowercase();
        if !NOTE_TYPES.contains(&kind.as_str()) {
            return Err(format!("{what}: the type `{kind}` is not known, use one of {}", NOTE_TYPES.join(", ")));
        }
        let title = text(note, "title", &what, MAX_TITLE_CHARS)?;
        let narrative = text(note, "text", &what, MAX_NOTE_CHARS)?;
        if title.is_empty() || narrative.is_empty() {
            return Err(format!("{what}: `title` and `text` are both needed"));
        }
        let files = match &note["files"] {
            Value::Null => &empty,
            Value::Array(files) if files.len() <= MAX_FILES => files,
            Value::Array(files) => return Err(format!("{what}: {} files, the limit is {MAX_FILES}", files.len())),
            _ => return Err(format!("{what}: `files` has to be a list of paths")),
        };
        let files = files.iter().filter_map(Value::as_str).map(|f| redact_sensitive(&f.chars().take(MAX_FILE_CHARS).collect::<String>()));
        // What the person marked as private is not stored, and neither is a note that is nothing else.
        if [&title, &narrative].iter().any(|t| t.replace(PRIVATE, "").trim().is_empty()) {
            private += 1;
            continue;
        }
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let found = ExtractedObservation { r#type: kind, title, subtitle: None, facts: vec![], narrative, concepts: vec![] };
        notes.push((found, files.collect()));
    }
    let summary = match &args["summary"] {
        Value::Null => None,
        said @ Value::Object(_) => {
            let part = |name: &str| text(said, name, "summary", MAX_SUMMARY_CHARS);
            let found = ExtractedSummary { request: part("request")?, investigated: String::new(), learned: part("learned")?,
                completed: part("completed")?, next_steps: part("next_steps")? };
            let all = [&found.request, &found.learned, &found.completed, &found.next_steps];
            (!all.iter().all(|t| t.is_empty())).then_some(found)
        }
        _ => return Err("`summary` has to be an object with request, learned, completed and next_steps".to_string()),
    };
    if list.is_empty() && summary.is_none() {
        return Err(format!("nothing to save: give `notes` (1 to {MAX_NOTES}) or a `summary`"));
    }
    let helper = skein_core::models::tidy_name(args["helper"].as_str().unwrap_or_default());
    Ok(NotesToSave { notes, summary, private, helper })
}

/// The memory session of a conversation over MCP. Its first half is made from the key of the caller, so nobody writes into
/// a session of somebody else, and no app chooses one. An app that sends no session id has one session a day.
pub(crate) fn own_session(key_owner: &str, project: &str, agent: &str, conversation: Option<&str>) -> String {
    let conversation = match conversation.map(str::trim).filter(|c| !c.is_empty()) {
        Some(id) => format!("id\n{id}"),
        None => format!("day\n{}", chrono::Utc::now().date_naive()),
    };
    let half = |text: String| sha256_hex(text.as_bytes())[..16].to_string();
    let whose = half(format!("{key_owner}\n{project}\n{agent}"));
    format!("{SAVED_SESSION}{whose}{}", half(format!("{key_owner}\n{project}\n{agent}\n{conversation}")))
}

/// Many apps connect again in the middle of a conversation and get a new id then. What comes within two hours goes on
/// with the last session of the same agent and person. Not with a summary: it could be another conversation, and each
/// session has only one.
fn goes_on_with(state: &HubState, project: &str, session_id: &str, save: &NotesToSave) -> Result<String> {
    if save.summary.is_none() && state.db.session_device(session_id)?.is_none() {
        let whose = &session_id[..SAVED_SESSION.len() + 16];
        if let Some(last) = state.db.saved_session_since(project, whose, chrono::Utc::now().timestamp() - 2 * 3600)? {
            return Ok(last);
        }
    }
    Ok(session_id.to_string())
}

/// Stores the notes an agent wrote itself. No memory model is asked, so this works without one and costs nothing.
pub(crate) async fn save_notes(
    state: &Arc<HubState>,
    project: &str,
    session_id: &str,
    agent_name: &str,
    computer: &str,
    device_fp: &str,
    save: NotesToSave,
) -> Result<Value> {
    let session_id = &goes_on_with(state, project, session_id, &save)?;
    let tier = state.config.read().unwrap().wire.default_tier;
    let _ = state.db.ensure_project(project, None, tier, "");
    if !save.notes.is_empty() || save.summary.is_some() {
        let runtime = canonical_runtime(agent_name);
        // The list of sessions shows what the person asked for. No hook tells it here, the summary does.
        let asked = save.summary.as_ref().map(|s| s.request.as_str()).filter(|asked| !asked.is_empty());
        let _no_rotation = state.dek_lock.read().unwrap();
        let asked = asked.map(|asked| state.seal(project, asked)).transpose()?;
        state.db.upsert_session_with_identity(session_id, project, &runtime, agent_name, "", computer, device_fp, asked.as_deref())?;
        state.db.note_session_helper(session_id, &save.helper)?;
    }
    let (mut saved, mut repeated) = (Vec::new(), 0);
    for (note, files) in &save.notes {
        // An app that got no answer in time sends the same call again.
        // shortcut: two of the same call at the same moment store the note twice, check inside one transaction when that happens
        let sent = format!("note/{session_id}/{}", sha256_hex(format!("{}\n{}\n{}", note.r#type, note.title, note.narrative).as_bytes()));
        if state.db.hook_event_seen(&sent)? {
            repeated += 1;
            continue;
        }
        let only_read = matches!(note.r#type.as_str(), "discovery" | "decision");
        let (read, modified): (&[String], &[String]) = if only_read { (files, &[]) } else { (&[], files) };
        let obs = store_note(state, project, session_id, agent_name, note, read, modified, 0).await?;
        state.db.mark_hook_event(&sent)?;
        saved.push(json!({"id": obs.id, "type": obs.obs_type, "title": obs.title}));
    }
    let mut answer = json!({ "saved": saved, "session": session_id });
    if repeated > 0 {
        answer["already_saved"] = json!(repeated);
    }
    if save.private > 0 {
        answer["left_out_as_private"] = json!(save.private);
    }
    if let Some(summary) = &save.summary {
        let stored = store_summary(state, project, session_id, agent_name, summary, 0).await?;
        answer["summary"] = json!({"id": stored.id});
    }
    Ok(answer)
}
