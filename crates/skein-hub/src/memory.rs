//! Memory: a hook only stores what happened, and a worker writes the notes, so no agent waits for a model.

use anyhow::Result;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tracing::warn;

use skein_core::{
    config::MemoryConfig,
    guardrails::redact_sensitive,
    types::{HookEventPayload, MemorySearchItem},
};

use crate::{byom::embedding_model, meaning, server::HubState};

/// With more jobs than this waiting, the fixed rules write the notes until the model has caught up.
const MAX_WAITING: i64 = 200;
/// Models from Ollama score unrelated texts well above 0, so less than this is not a match.
// shortcut: one limit for all of them and never measured, the built-in model has its own
const MIN_LIKENESS_OLLAMA: f32 = 0.55;

pub(crate) fn is_instant(cfg: &MemoryConfig) -> bool {
    matches!(cfg.provider.as_str(), "deterministic" | "none")
}

fn costs_money(cfg: &MemoryConfig) -> bool {
    !is_instant(cfg) && !matches!(cfg.provider.as_str(), "ollama" | "lmstudio")
}

/// Removes secrets and cuts long texts before an event waits in the database.
fn tidy(value: &mut Value) {
    match value {
        Value::String(s) => *s = redact_sensitive(s).chars().take(4000).collect(),
        Value::Array(items) => items.iter_mut().for_each(tidy),
        Value::Object(map) => map.values_mut().for_each(tidy),
        _ => {}
    }
}

impl HubState {
    pub(crate) fn queue_memory(&self, project: &str, kind: &str, payload: &HookEventPayload) -> Result<()> {
        let mut event = serde_json::to_value(payload)?;
        tidy(&mut event);
        {
            let _no_rotation = self.dek_lock.read().unwrap();
            let sealed = self.seal(project, &event.to_string())?;
            self.db.queue_memory_job(project, &payload.session_id, kind, &sealed)?;
        }
        self.memory_wake.notify_one();
        Ok(())
    }

    /// Finds notes with the same words and notes that mean the same.
    pub(crate) async fn search_memory(
        &self,
        project: &str,
        query: Option<&str>,
        obs_type: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MemorySearchItem>> {
        let words = self.db.search_memory_index(project, query, obs_type, limit)?;
        let Some(query) = query.map(str::trim).filter(|q| !q.is_empty()) else {
            return Ok(words);
        };
        let cfg = self.config.read().unwrap().memory.clone();
        let vector = tokio::time::timeout(Duration::from_secs(3), self.byom.embed_text(&cfg, query, true)).await;
        let Ok(Some(vector)) = vector else {
            return Ok(words);
        };
        let model = embedding_model(&cfg);
        let enough = if model == meaning::MODEL { meaning::MIN_LIKENESS } else { MIN_LIKENESS_OLLAMA };
        let near = self.db.nearest_notes(project, model, obs_type, &vector, limit)?;
        let near = near.into_iter().filter(|(_, likeness)| *likeness >= enough).map(|(item, _)| item);
        Ok(merge(words, near.collect(), limit))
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

/// Reciprocal rank fusion: a note that both searches found comes before one that only one found.
fn merge(words: Vec<MemorySearchItem>, near: Vec<MemorySearchItem>, limit: usize) -> Vec<MemorySearchItem> {
    let mut found: HashMap<i64, (f32, MemorySearchItem)> = HashMap::new();
    for list in [words, near] {
        for (rank, item) in list.into_iter().enumerate() {
            found.entry(item.id).or_insert((0.0, item)).0 += 1.0 / (60.0 + rank as f32);
        }
    }
    let mut all: Vec<_> = found.into_values().collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.id.cmp(&a.1.id)));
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
    let (extracted, byom_tokens, primary_tokens) =
        state.byom.extract_observation(cfg, payload).await;
    if state.db.is_project_deleted(project).unwrap_or(false) {
        return Ok(json!({ "skipped": true, "reason": "project_deleted" }));
    }
    let mut obs = {
        let _no_rotation = state.dek_lock.read().unwrap();
        let narrative = state.seal(project, &extracted.narrative)?;
        state.db.insert_observation(
            &payload.session_id,
            project,
            &payload.agent_name,
            &extracted.r#type,
            &extracted.title,
            extracted.subtitle.as_deref(),
            &extracted.facts,
            &narrative,
            &extracted.concepts,
            &payload.files_read,
            &payload.files_modified,
            None,
            byom_tokens,
        )
    }?;
    obs.narrative = extracted.narrative;

    let offloaded = byom_tokens.saturating_sub(primary_tokens);
    let _ = state.db.record_savings(
        project,
        Some(&payload.agent_name),
        primary_tokens,
        0,
        0,
        offloaded,
        0,
        0,
        primary_tokens,
        false,
    );
    state.sync_metrics_kv(project).await;
    state.emit_event("memory", project, json!({"kind": "observation", "record": obs}));
    state.memory_wake.notify_one(); // for the meaning of this note
    Ok(json!({ "observation": obs, "byom_tokens": byom_tokens, "primary_quota_tokens": primary_tokens }))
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
    let (extracted, byom_tokens, primary_tokens) =
        state.byom.synthesize_summary(cfg, &prompts, &obs).await;
    if state.db.is_project_deleted(project).unwrap_or(false) {
        return Ok(json!({ "skipped": true, "reason": "project_deleted" }));
    }
    let mut summary = {
        let _no_rotation = state.dek_lock.read().unwrap();
        let seal = |t: &str| state.seal(project, t);
        state.db.upsert_session_summary(
            &payload.session_id,
            project,
            &seal(&extracted.request)?,
            &seal(&extracted.investigated)?,
            &seal(&extracted.learned)?,
            &seal(&extracted.completed)?,
            &seal(&extracted.next_steps)?,
        )
    }?;
    state.open(project, crate::vault::summary_texts(&mut summary));
    let offloaded = byom_tokens.saturating_sub(primary_tokens);
    let _ = state.db.record_savings(
        project,
        Some(&payload.agent_name),
        primary_tokens,
        0,
        0,
        offloaded,
        0,
        0,
        primary_tokens,
        false,
    );
    state.sync_metrics_kv(project).await;
    state.emit_event("memory", project, json!({"kind": "summary", "record": summary}));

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
        "primary_quota_tokens": primary_tokens,
        "skills_evolved": evolved_skills.len()
    }))
}
