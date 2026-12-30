//! Memory notes that still have to be written, and the numbers for searching notes by meaning.

use anyhow::Result;
use chrono::Utc;
use rusqlite::{named_params, params, OptionalExtension};

use crate::db::{SkeinDb, NARROW};
use crate::types::{MemoryFilter, MemorySearchItem, Observation, SessionSummary};

const MAX_ATTEMPTS: i64 = 5;

pub struct MemoryJob {
    pub id: i64,
    pub project: String,
    pub kind: String, // note | summary
    pub payload: String,
    /// All jobs that wait, this one included.
    pub waiting: i64,
}

impl SkeinDb {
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
             WHERE v.project = :project AND v.model = :model AND {NARROW}"
        ))?;
        let mut near: Vec<(i64, f32)> = stmt
            .query_map(named_params! {":project": project, ":model": model, ":types": filter.types.replace(' ', ""),
                ":file": filter.file.trim(), ":since": since, ":until": until}, |r| {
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
        let mut item = conn.prepare(
            "SELECT id, type, title, agent_name, narrative, facts, created_at_epoch FROM observations WHERE id = ?1",
        )?;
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
