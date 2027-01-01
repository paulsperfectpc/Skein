//! Memory notes that still have to be written, and the numbers for searching notes by meaning.

use anyhow::Result;
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use rusqlite::{named_params, params, OptionalExtension};

use crate::db::{SkeinDb, ITEM, NARROW, SHOWN};
use crate::types::{MemoryFilter, MemorySearchItem, MemorySession, Observation, Origin, SessionSummary, SAVED_SESSION};

const MAX_ATTEMPTS: i64 = 5;

pub struct MemoryJob {
    pub id: i64,
    pub project: String,
    pub kind: String, // note | summary
    pub payload: String,
    /// All jobs that wait, this one included.
    pub waiting: i64,
}

/// A session as the list shows it.
pub struct SessionLine {
    pub session: MemorySession,
    pub notes: i64,
    pub prompts: i64,
    /// The title of its first note, for a session that nobody started with a prompt.
    pub first_note: Option<String>,
}

/// What somebody wants to have deleted from the memory of a project.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct MemoryDelete {
    #[serde(default)]
    pub observation_ids: Vec<i64>,
    #[serde(default)]
    pub prompt_ids: Vec<i64>,
    /// With everything that belongs to them.
    #[serde(default)]
    pub session_ids: Vec<String>,
}

impl SkeinDb {
    /// Who wrote in which session of a project, and where. Notes and summaries name a session by its memory id, prompts
    /// by the other one, so both lead there.
    // shortcut: reads every session of the project, ask only for the ones on the page when a project has more than 20,000
    pub fn session_origins(&self, project: &str) -> Result<HashMap<String, Origin>> {
        const OWNER: &str = "(SELECT name FROM users WHERE role = 'owner' ORDER BY disabled_at IS NOT NULL, created_at LIMIT 1)";
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT s.content_session_id, s.memory_session_id, s.agent_name, s.computer, s.device_fp,
                    s.helpers,
                    COALESCE(CASE
                        WHEN s.asked_by LIKE 'user:%' THEN (SELECT name FROM users WHERE id = substr(s.asked_by, 6))
                        WHEN s.asked_by LIKE 'guest:%' THEN (SELECT label FROM project_invites WHERE id = substr(s.asked_by, 7))
                        WHEN s.asked_by = 'host' OR s.device_fp IN ('admin', 'web:owner') THEN {OWNER}
                        WHEN s.asked_by != '' THEN ''
                        ELSE (SELECT CASE d.owner_user_id WHEN '' THEN {OWNER} ELSE (SELECT name FROM users WHERE id = d.owner_user_id) END
                              FROM devices d WHERE d.device_fp = s.device_fp AND d.device_fp != ''
                              ORDER BY d.status = 'approved' DESC, d.updated_at DESC LIMIT 1)
                    END, '')
             FROM sessions s WHERE s.project = ?1"
        ))?;
        let rows = stmt.query_map(params![project], |r| {
            let ids: (String, String) = (r.get(0)?, r.get(1)?);
            let mut from = Origin { agent: r.get(2)?, computer: r.get(3)?, person: r.get(6)?, how: "recorded".to_string(), helper: r.get(5)? };
            if ids.0.starts_with(SAVED_SESSION) {
                from.how = "saved".to_string();
            }
            if from.agent == "claude-mem-import" {
                (from.agent, from.how) = ("claude-mem".to_string(), "imported".to_string());
            }
            // Who came with a link has no account. The Hub wrote the name of the link behind the name of the agent.
            if r.get::<_, String>(4)? == "guest" {
                if let Some((agent, link)) = from.agent.strip_suffix(')').and_then(|a| a.rsplit_once(" (guest:")) {
                    (from.agent, from.person) = (agent.to_string(), link.to_string());
                }
            }
            Ok((ids, from))
        })?;
        let mut all = HashMap::new();
        for row in rows {
            let ((session, memory), from) = row?;
            all.insert(memory, from.clone());
            all.insert(session, from);
        }
        Ok(all)
    }

    /// The computer a key belongs to and the person who owns it, by the fingerprint the key carries. None for a key
    /// that is no computer's, such as a link.
    pub fn computer_and_person(&self, device_fp: &str) -> Result<Option<(String, String)>> {
        const OWNER: &str = "(SELECT name FROM users WHERE role = 'owner' ORDER BY disabled_at IS NOT NULL, created_at LIMIT 1)";
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT d.device_name, COALESCE(CASE d.owner_user_id WHEN '' THEN {OWNER}
                            ELSE (SELECT name FROM users WHERE id = d.owner_user_id) END, '')
                     FROM devices d WHERE d.device_fp = ?1 AND d.device_fp != '' AND d.status = 'approved'
                     ORDER BY d.created_at DESC LIMIT 1"
                ),
                params![device_fp],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// For whom an agent worked in this session, when that is not the person whose computer it is.
    pub fn set_asked_by(&self, session_id: &str, who: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE sessions SET asked_by = ?1 WHERE content_session_id = ?2", params![who, session_id])?;
        Ok(())
    }

    /// The newest sessions that have something in them, or only the named ones.
    pub fn session_lines(&self, project: &str, only: Option<&[String]>, limit: usize) -> Result<Vec<SessionLine>> {
        let conn = self.conn.lock().unwrap();
        let notes = format!("FROM observations o WHERE o.memory_session_id = s.memory_session_id AND o.project = s.project AND {SHOWN}");
        let mut stmt = conn.prepare(&format!(
            "SELECT id, content_session_id, memory_session_id, project, agent_runtime, agent_name, agent_id, computer, device_fp,
                    initial_prompt, started_at_epoch, ended_at_epoch, status, prompt_counter,
                    (SELECT COUNT(*) {notes}) AS notes, (SELECT o.title {notes} ORDER BY o.id LIMIT 1),
                    (SELECT COUNT(*) FROM user_prompts p WHERE p.content_session_id = s.content_session_id) AS prompts
             FROM sessions s
             WHERE project = ?1 AND (?2 = 'null' OR content_session_id IN (SELECT value FROM json_each(?2)))
               AND (notes > 0 OR prompts > 0 OR EXISTS (SELECT 1 FROM session_summaries x WHERE x.memory_session_id = s.memory_session_id))
             ORDER BY started_at_epoch DESC, id DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![project, serde_json::to_string(&only)?, limit.clamp(1, 200) as i64], |r| {
            Ok(SessionLine { session: Self::row_to_session(r)?, notes: r.get(14)?, first_note: r.get(15)?, prompts: r.get(16)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The session an app saved into last, for a conversation that got a new id because the app connected again.
    /// `whose` is the part of the id that belongs to one agent of one person.
    pub fn saved_session_since(&self, project: &str, whose: &str, since: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let found = conn.query_row(
            "SELECT s.content_session_id FROM sessions s
             WHERE s.project = ?1 AND substr(s.content_session_id, 1, length(?2)) = ?2
               AND MAX(s.started_at_epoch, COALESCE((SELECT MAX(o.created_at_epoch) FROM observations o
                                                     WHERE o.memory_session_id = s.memory_session_id), 0)) >= ?3
             ORDER BY s.id DESC LIMIT 1",
            params![project, whose, since],
            |r| r.get(0),
        );
        Ok(found.optional()?)
    }

    /// The sessions that ran on the computers of one person, by both of their ids.
    pub fn sessions_on_computers_of(&self, project: &str, user_id: &str) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT s.content_session_id, s.memory_session_id FROM sessions s JOIN devices d ON d.device_fp = s.device_fp
             WHERE s.project = ?1 AND s.device_fp != '' AND d.owner_user_id = ?2 AND d.status = 'approved'",
        )?;
        let rows = stmt.query_map(params![project, user_id], |r| Ok([r.get::<_, String>(0)?, r.get(1)?]))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().collect())
    }

    /// Deletes notes, prompts and whole sessions. `own`: only what is in these sessions. Returns how many entries are gone.
    pub fn delete_memory(&self, project: &str, what: &MemoryDelete, own: Option<&HashSet<String>>) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let allowed = |session: &str| own.is_none_or(|own| own.contains(session));
        let mut gone = 0;
        for id in &what.observation_ids {
            let session: Option<String> = tx
                .query_row("SELECT memory_session_id FROM observations WHERE id = ?1 AND project = ?2", params![id, project], |r| r.get(0))
                .optional()?;
            if session.is_some_and(|s| allowed(&s)) {
                gone += tx.execute("DELETE FROM observations WHERE id = ?1", params![id])?;
            }
        }
        for id in &what.prompt_ids {
            let prompt: Option<(String, i64)> = tx
                .query_row(
                    "SELECT content_session_id, prompt_number FROM user_prompts WHERE id = ?1 AND project = ?2",
                    params![id, project],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((session, number)) = prompt.filter(|(s, _)| allowed(s)) else { continue };
            gone += tx.execute("DELETE FROM user_prompts WHERE id = ?1", params![id])?;
            // The first prompt is also what its session is called.
            tx.execute(
                "UPDATE sessions SET initial_prompt = NULL WHERE content_session_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM user_prompts WHERE content_session_id = ?1 AND prompt_number < ?2)",
                params![session, number],
            )?;
        }
        for session in what.session_ids.iter().filter(|s| allowed(s)) {
            let memory: Option<String> = tx
                .query_row(
                    "SELECT memory_session_id FROM sessions WHERE content_session_id = ?1 AND project = ?2",
                    params![session, project],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(memory) = memory else { continue };
            // What still waits for the memory model would bring the session back.
            tx.execute("DELETE FROM memory_jobs WHERE session_id = ?1 AND project = ?2", params![session, project])?;
            for (table, column, id) in [
                ("observations", "memory_session_id", &memory),
                ("session_summaries", "memory_session_id", &memory),
                ("user_prompts", "content_session_id", session),
                ("sessions", "content_session_id", session),
            ] {
                gone += tx.execute(&format!("DELETE FROM {table} WHERE {column} = ?1 AND project = ?2"), params![id, project])?;
            }
        }
        tx.execute(
            "DELETE FROM observation_vectors WHERE project = ?1 AND observation_id NOT IN (SELECT id FROM observations WHERE project = ?1)",
            params![project],
        )?;
        tx.commit()?;
        Ok(gone)
    }

    /// Notes by the fixed rules that name no changed file, newest first. The Hub decides which of them are worth keeping.
    pub fn notes_by_rules(&self, project: &str) -> Result<Vec<Observation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch
             FROM observations o WHERE project = ?1 AND subtitle LIKE 'tool=%' AND files_modified = '[]' AND {SHOWN} ORDER BY id DESC"
        ))?;
        let rows = stmt.query_map(params![project], Self::row_to_observation)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A computer sends an event again when the Hub did not answer in time.
    pub fn hook_event_seen(&self, event_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM memory_events WHERE event_id = ?1)", params![event_id], |r| r.get(0))?)
    }

    pub fn mark_hook_event(&self, event_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM memory_events WHERE seen_at_epoch < ?1", params![now - 7 * 86_400])?;
        conn.execute("INSERT OR IGNORE INTO memory_events (event_id, seen_at_epoch) VALUES (?1, ?2)", params![event_id, now])?;
        Ok(())
    }

    pub fn queue_memory_job(&self, project: &str, session_id: &str, kind: &str, payload: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if kind == "summary" {
            // A newer summary covers the whole session again.
            conn.execute(
                "DELETE FROM memory_jobs WHERE project = ?1 AND session_id = ?2 AND kind = 'summary'",
                params![project, session_id],
            )?;
        }
        conn.execute(
            "INSERT INTO memory_jobs (project, session_id, kind, payload) VALUES (?1, ?2, ?3, ?4)",
            params![project, session_id, kind, payload],
        )?;
        Ok(())
    }

    /// The summary of this session that no model has written yet.
    pub fn waiting_summary(&self, project: &str, session_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT payload FROM memory_jobs WHERE project = ?1 AND session_id = ?2 AND kind = 'summary' ORDER BY id DESC LIMIT 1",
                params![project, session_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn next_memory_job(&self) -> Result<Option<MemoryJob>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT id, project, kind, payload, (SELECT COUNT(*) FROM memory_jobs)
                 FROM memory_jobs ORDER BY attempts, id LIMIT 1",
                [],
                |r| {
                    Ok(MemoryJob { id: r.get(0)?, project: r.get(1)?, kind: r.get(2)?, payload: r.get(3)?, waiting: r.get(4)? })
                },
            )
            .optional()?)
    }

    pub fn finish_memory_job(&self, id: i64) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM memory_jobs WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Puts a job that failed behind the others. Returns false when it was given up.
    pub fn retry_memory_job(&self, id: i64) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE memory_jobs SET attempts = attempts + 1 WHERE id = ?1", params![id])?;
        Ok(conn.execute("DELETE FROM memory_jobs WHERE id = ?1 AND attempts >= ?2", params![id, MAX_ATTEMPTS])? == 0)
    }

    /// The newest notes that `model` has not turned into numbers yet, imported ones included.
    pub fn notes_without_vector(&self, model: &str, limit: usize) -> Result<Vec<Observation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT o.id, o.memory_session_id, o.project, o.agent_name, o.type, o.title, o.subtitle, o.facts, o.narrative, o.concepts, o.files_read, o.files_modified, o.prompt_number, o.discovery_tokens, o.created_at_epoch
             FROM observations o LEFT JOIN observation_vectors v ON v.observation_id = o.id AND v.model = ?1
             WHERE v.observation_id IS NULL ORDER BY o.id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![model, limit as i64], Self::row_to_observation)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn store_note_vector(&self, observation_id: i64, project: &str, model: &str, vector: &[f32]) -> Result<()> {
        let bytes: Vec<u8> = unit(vector).iter().flat_map(|x| x.to_le_bytes()).collect();
        self.conn.lock().unwrap().execute(
            "INSERT OR REPLACE INTO observation_vectors (observation_id, project, model, vector) VALUES (?1, ?2, ?3, ?4)",
            params![observation_id, project, model, bytes],
        )?;
        Ok(())
    }

    /// The summary of one session, sealed as it is stored.
    pub fn session_summary(&self, project: &str, session: &str) -> Result<Option<SessionSummary>> {
        let conn = self.conn.lock().unwrap();
        let found = conn.query_row(
            "SELECT id, memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch
             FROM session_summaries WHERE project = ?1 AND memory_session_id = ?2",
            params![project, session],
            Self::row_to_summary,
        );
        Ok(found.optional()?)
    }

    /// Notes closest in meaning, best first, each with its similarity from -1 to 1.
    // shortcut: compares with every note of the project, add an index when a project passes about 50,000 notes
    pub fn nearest_notes(
        &self,
        project: &str,
        model: &str,
        filter: &MemoryFilter,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(MemorySearchItem, f32)>> {
        let query = unit(query);
        let (since, until) = filter.span()?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT v.observation_id, v.vector FROM observation_vectors v JOIN observations o ON o.id = v.observation_id
             WHERE v.project = :project AND v.model = :model AND {NARROW} AND {SHOWN}"
        ))?;
        let mut near: Vec<(i64, f32)> = stmt
            .query_map(named_params! {":project": project, ":model": model, ":types": filter.types.replace(' ', ""),
                ":file": filter.file.trim(), ":since": since, ":until": until, ":sessions": serde_json::to_string(&filter.sessions)?}, |r| {
                let bytes = r.get_ref(1)?.as_blob()?;
                let likeness = if bytes.len() == query.len() * 4 {
                    bytes.as_chunks::<4>().0.iter().zip(&query).map(|(b, q)| f32::from_le_bytes(*b) * q).sum()
                } else {
                    -1.0
                };
                Ok((r.get(0)?, likeness))
            })?
            .collect::<rusqlite::Result<_>>()?;
        near.sort_by(|a, b| b.1.total_cmp(&a.1));
        near.truncate(limit.clamp(1, 100));
        let mut item = conn.prepare(&format!("SELECT {ITEM} FROM observations o WHERE o.id = ?1"))?;
        near.into_iter()
            .map(|(id, likeness)| Ok((item.query_row(params![id], Self::row_to_search_item)?, likeness)))
            .collect()
    }
}

fn unit(v: &[f32]) -> Vec<f32> {
    let length = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(f32::EPSILON);
    v.iter().map(|x| x / length).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_match_comes_first_in_both_searches() {
        let db = SkeinDb::open_in_memory().unwrap();
        for title in ["Changed colors", "Fixed login", "Wrote docs"] {
            let facts = [title.to_string()];
            let id = db.insert_observation("s", "p", "a", "change", title, None, &facts, "", &[], &[], &[], None, 0).unwrap().id;
            let vector = if title == "Fixed login" { [5.0, 1.0] } else { [0.0, 1.0] };
            db.store_note_vector(id, "p", "m", &vector).unwrap();
        }
        let titles = |items: Vec<MemorySearchItem>| items.into_iter().map(|i| i.title).collect::<Vec<_>>();
        // "Fixed login" is newer, but the other note has two of the words.
        let words = db.search_memory_index("p", Some("colors changed login"), &Default::default(), 10).unwrap();
        assert_eq!(titles(words), ["Changed colors", "Fixed login"]);

        let words = db.search_memory_index("p", Some("where is the login?"), &Default::default(), 10).unwrap();
        assert_eq!(titles(words), ["Fixed login"]);

        let near = db.nearest_notes("p", "m", &Default::default(), &[2.0, 0.0], 1).unwrap();
        assert!(near[0].1 > 0.9 && near[0].1 <= 1.0, "{}", near[0].1);
        assert_eq!(titles(near.into_iter().map(|n| n.0).collect()), ["Fixed login"]);
        assert!(db.nearest_notes("other", "m", &Default::default(), &[2.0, 0.0], 5).unwrap().is_empty(), "never from another project");
        assert_eq!(db.notes_without_vector("m", 5).unwrap().len(), 0);
        assert_eq!(db.notes_without_vector("new-model", 5).unwrap().len(), 3);
    }
}
