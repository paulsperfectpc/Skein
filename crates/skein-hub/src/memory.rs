//! Memory: a hook only stores what happened, and a worker writes the notes, so no agent waits for a model.

use anyhow::Result;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tracing::warn;

use skein_core::{
    config::MemoryConfig,
    db::search_words,
    guardrails::{count_tokens, redact_sensitive, tidy_event},
    types::{HookEventPayload, MemoryFilter, MemorySearchItem},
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

impl HubState {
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
        let item = |id, kind: &str, title: &str, text: String, at| {
            let title = title.chars().take(160).collect();
            let found = MemorySearchItem { id, kind: kind.into(), obs_type: kind.into(), title, agent_name: String::new(),
                est_tokens: count_tokens(&text), created_at_epoch: at };
            (text.to_lowercase(), found)
        };
        let mut all = Vec::new();
        // Not in the plain list, and not with a file: a summary belongs to a session, not to a file.
        if filter.file.trim().is_empty() && (asks("summary") || (filter.types.trim().is_empty() && !query.is_empty())) {
            for s in self.summaries(project, 200)? {
                let text = [&*s.request, &s.investigated, &s.learned, &s.completed, &s.next_steps].join("\n");
                all.push(item(s.id, "summary", &s.request, text, s.created_at_epoch));
            }
        }
        // Only when asked for: the best match for a question would be the question itself.
        if asks("prompt") {
            for p in self.prompts(project, None, 200)? {
                all.push(item(p.id, "prompt", &p.prompt_text, p.prompt_text.clone(), p.created_at_epoch));
            }
        }
        let words: Vec<String> = search_words(query).iter().map(|w| w.to_lowercase()).collect();
        let mut found: Vec<(usize, MemorySearchItem)> = all
            .into_iter()
            .filter(|(_, item)| (since..=until).contains(&item.created_at_epoch))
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

    let _ = state.db.record_savings(
        project,
        Some(&payload.agent_name),
        0,
        0,
        0,
        byom_tokens,
        0,
        0,
        0,
        false,
    );
    state.sync_metrics_kv(project).await;
    state.emit_event("memory", project, json!({"kind": "observation", "record": obs}));
    state.memory_wake.notify_one(); // for the meaning of this note
    Ok(json!({ "observation": obs, "byom_tokens": byom_tokens, "primary_quota_tokens": 0 }))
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
    let _ = state.db.record_savings(
        project,
        Some(&payload.agent_name),
        0,
        0,
        0,
        byom_tokens,
        0,
        0,
        0,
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
        "primary_quota_tokens": 0,
        "skills_evolved": evolved_skills.len()
    }))
}
