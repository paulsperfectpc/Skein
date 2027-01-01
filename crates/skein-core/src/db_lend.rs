//! Somebody else wants a person's agents to work. What that person decided for a project, and what waits for their OK.
//!
//! People are named as in `owner_key`: `host` (the owner of the Hub), `user:<id>` or `guest:<invite id>`.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{Duration, Utc};
use rusqlite::{params, OptionalExtension};

use crate::db::SkeinDb;
use crate::types::{Message, WakeRequest};

/// "Allow for this session" ends with the conversation, and after this time in any case.
pub const LEND_SESSION_SECS: i64 = 8 * 3600;
/// A question that nobody answered is a no after this time.
const LATE_HOURS: i64 = 24;
/// The state of a wake that waits for the OK of the person whose agent it is. No worker gets it.
pub const ASKING: &str = "asking";

/// `ask`, `allow` or `never`.
pub const LEND_MODES: [&str; 3] = ["ask", "allow", "never"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LendAnswer {
    Once,
    Session,
    No,
}

impl SkeinDb {
    /// What a person decided for a project about other people and their own agents. Nothing decided means `ask`.
    pub fn lend_mode(&self, project: &str, person: &str) -> Result<String> {
        let mode: Option<String> = self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT mode FROM lending WHERE project = ?1 AND person = ?2", params![project, person], |r| r.get(0))
            .optional()?;
        Ok(mode.unwrap_or_else(|| "ask".to_string()))
    }

    pub fn set_lend_mode(&self, project: &str, person: &str, mode: &str) -> Result<()> {
        anyhow::ensure!(LEND_MODES.contains(&mode), "unknown choice `{mode}`");
        self.conn.lock().unwrap().execute(
            "INSERT INTO lending (project, person, mode) VALUES (?1, ?2, ?3)
             ON CONFLICT(project, person) DO UPDATE SET mode = excluded.mode",
            params![project, person, mode],
        )?;
        Ok(())
    }

    /// Whether `lender` gave their OK for this wake, or for the conversation it belongs to.
    pub fn is_lent(&self, wake: &WakeRequest, lender: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM lend_asks WHERE lender = ?1 AND (
                (wake_id = ?2 AND answer IN ('once', 'session'))
                OR (answer = 'session' AND conversation_id = ?3 AND conversation_id != '' AND answered_epoch > ?4)))",
            params![lender, wake.id, wake.conversation_id, Utc::now().timestamp() - LEND_SESSION_SECS],
            |r| r.get(0),
        )?)
    }

    /// Puts a wake aside until `lender` decides. `false`: it is not waiting for a computer any more.
    pub fn ask_to_lend(&self, wake: &WakeRequest, lender: &str, runner_id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let put_aside = conn.execute(
            "UPDATE wake_requests SET status = ?1, runner_id = ?2, updated_at = ?3
             WHERE id = ?4 AND status IN ('queued', 'dispatched') AND (runner_id = '' OR runner_id = ?2)",
            params![ASKING, runner_id, Utc::now().to_rfc3339(), wake.id],
        )?;
        if put_aside > 0 {
            conn.execute(
                "INSERT INTO lend_asks (wake_id, project, lender, conversation_id) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(wake_id) DO UPDATE SET lender = excluded.lender, answer = '', answered_epoch = 0",
                params![wake.id, wake.project, lender, wake.conversation_id],
            )?;
        }
        Ok(put_aside > 0)
    }

    /// What waits for the OK of this person, the oldest first.
    pub fn lend_asks(&self, project: &str, lender: &str) -> Result<Vec<WakeRequest>> {
        let ids: Vec<String> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT w.id FROM lend_asks a JOIN wake_requests w ON w.id = a.wake_id
                 WHERE a.project = ?1 AND a.lender = ?2 AND a.answer = '' AND w.status = ?3 ORDER BY w.created_at",
            )?;
            let rows = stmt.query_map(params![project, lender, ASKING], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        ids.iter().filter_map(|id| self.get_wake_request(project, id).transpose()).collect()
    }

    /// Writes down the answer of `lender` and gives back every wake it decides. `Once` is for this wake alone. The
    /// others are also for what the same person already waits for with the same agent.
    pub fn answer_lend(&self, project: &str, lender: &str, wake_id: &str, answer: LendAnswer) -> Result<Vec<WakeRequest>> {
        let open = self.lend_asks(project, lender)?;
        let Some(asked) = open.iter().find(|w| w.id == wake_id).cloned() else { return Ok(Vec::new()) };
        let same = |w: &WakeRequest| {
            w.id == asked.id
                || (answer != LendAnswer::Once
                    && w.owner_key == asked.owner_key
                    && w.target_agent_id.eq_ignore_ascii_case(&asked.target_agent_id)
                    && w.conversation_id == asked.conversation_id)
        };
        let (word, status) = match answer {
            LendAnswer::Once => ("once", "dispatched"),
            LendAnswer::Session => ("session", "dispatched"),
            LendAnswer::No => ("no", "failed"),
        };
        let now = Utc::now();
        let mut decided = Vec::new();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for mut wake in open.into_iter().filter(same) {
            // Two clicks at the same time count once.
            let moved = tx.execute(
                "UPDATE wake_requests SET status = ?1, updated_at = ?2 WHERE id = ?3 AND status = ?4",
                params![status, now.to_rfc3339(), wake.id, ASKING],
            )?;
            if moved > 0 {
                tx.execute(
                    "UPDATE lend_asks SET answer = ?1, answered_epoch = ?2 WHERE wake_id = ?3",
                    params![word, now.timestamp(), wake.id],
                )?;
                wake.status = status.to_string();
                decided.push(wake);
            }
        }
        tx.commit()?;
        Ok(decided)
    }

    /// What waited longer than a day for an OK, as project, wake and whose OK it was.
    pub fn late_lend_asks(&self) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT a.project, a.wake_id, a.lender FROM lend_asks a JOIN wake_requests w ON w.id = a.wake_id
             WHERE a.answer = '' AND w.status = ?1 AND w.created_at < ?2",
        )?;
        let before = (Utc::now() - Duration::hours(LATE_HOURS)).to_rfc3339();
        let rows = stmt.query_map(params![ASKING, before], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// For whom else than `lender` this agent works or has an open conversation: the person and the worker.
    pub fn borrowers(&self, project: &str, agent_id: &str, lender: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT owner_key, runner_id FROM wake_requests
             WHERE project = ?1 AND LOWER(target_agent_id) = LOWER(?2) AND owner_key != ?3 AND runner_id != ''
               AND status IN ('asking', 'queued', 'dispatched', 'running')
             UNION SELECT owner_key, runner_id FROM agent_conversations
             WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key != ?3 AND runner_id != '' AND state != 'ended'",
        )?;
        let rows = stmt.query_map(params![project, agent_id, lender], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Who may give an agent of `lender` work for the session right now, as agent and person.
    pub fn lent_sessions(&self, project: &str, lender: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT c.agent_id, c.owner_key FROM lend_asks a
             JOIN agent_conversations c ON c.id = a.conversation_id AND c.state != 'ended'
             WHERE a.project = ?1 AND a.lender = ?2 AND a.answer = 'session' AND a.answered_epoch > ?3",
        )?;
        let since = Utc::now().timestamp() - LEND_SESSION_SECS;
        let rows = stmt.query_map(params![project, lender, since], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The next message of this person asks again.
    pub fn end_lent_session(&self, lender: &str, conversation_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE lend_asks SET answer = 'ended' WHERE lender = ?1 AND conversation_id = ?2 AND answer = 'session'",
            params![lender, conversation_id],
        )?;
        Ok(())
    }

    /// Notes for whom a message was written: by the person, or by an agent that works for them.
    pub fn note_owner(&self, owner_key: &str, stored: (bool, Message)) -> Result<(bool, Message)> {
        if stored.0 {
            self.conn
                .lock()
                .unwrap()
                .execute("UPDATE messages SET owner_key = ?1 WHERE id = ?2", params![owner_key, stored.1.id])?;
        }
        Ok(stored)
    }

    /// Whether a message to everyone made this wake.
    pub fn is_talk(&self, wake_id: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM message_deliveries d JOIN messages m ON m.id = d.message_id
             WHERE d.wake_id = ?1 AND m.recipient = 'Everyone')",
            params![wake_id],
            |r| r.get(0),
        )?)
    }

    /// Whose messages these are, by id, and whether a person wrote them and not an agent. Empty for lines of Skein itself and for everything from before version 3.2.
    pub fn owners_of_messages(&self, ids: impl IntoIterator<Item = i64>) -> Result<HashMap<i64, (String, bool)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT owner_key, sender_type = 'human' FROM messages WHERE id = ?1")?;
        let mut owners = HashMap::new();
        for id in ids {
            if let Some(owner) = stmt.query_row(params![id], |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
                owners.insert(id, owner);
            }
        }
        Ok(owners)
    }

    /// Everybody with an account as in `owner_key`, for tests.
    #[doc(hidden)]
    pub fn names_in_owner_keys(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT 'host' UNION SELECT 'user:' || id FROM users WHERE role = 'member'")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The name of the owner of this Hub.
    pub fn owner_name(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT name FROM users WHERE role = 'owner' ORDER BY disabled_at IS NOT NULL, created_at LIMIT 1", [], |r| r.get(0))
            .optional()?)
    }
}
