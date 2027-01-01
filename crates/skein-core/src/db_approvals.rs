//! An agent asks whether it may use a tool, and the owner of its computer answers in the chat.

use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use crate::db::SkeinDb;
use crate::types::Approval;

/// How long a question waits for its answer. After that it counts as "no".
pub const APPROVAL_SECS: i64 = 600;

const COLUMNS: &str = "id, project, agent_id, agent_name, computer, device_fp, session_id, tool, detail, status, started, created_at, expires_at_epoch, decided_by";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Approval> {
    let status: String = r.get(9)?;
    let expires: i64 = r.get(12)?;
    Ok(Approval {
        id: r.get(0)?,
        project: r.get(1)?,
        agent_id: r.get(2)?,
        agent_name: r.get(3)?,
        computer: r.get(4)?,
        device_fp: r.get(5)?,
        session_id: r.get(6)?,
        tool: r.get(7)?,
        detail: r.get(8)?,
        // Nobody answered in time: that is a no, and no later click changes it.
        status: if status == "pending" && expires <= Utc::now().timestamp() { "expired".to_string() } else { status },
        started: r.get(10)?,
        created_at: r.get(11)?,
        expires_at_epoch: expires,
        decided_by: r.get(13)?,
        mine: false,
    })
}

impl SkeinDb {
    /// `detail` is stored as it comes: the caller seals it with the key of the project.
    #[allow(clippy::too_many_arguments)]
    pub fn create_approval(
        &self,
        project: &str,
        agent_id: &str,
        agent_name: &str,
        computer: &str,
        device_fp: &str,
        session_id: &str,
        tool: &str,
        detail: &str,
        started: bool,
    ) -> Result<Approval> {
        let id = format!("apr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = Utc::now();
        self.conn.lock().unwrap().execute(
            "INSERT INTO approvals (id, project, agent_id, agent_name, computer, device_fp, session_id, tool, detail, status, started,
                                    created_at, expires_at_epoch, decided_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, ?11, ?12, '')",
            params![id, project, agent_id, agent_name, computer, device_fp, session_id, tool, detail, started, now.to_rfc3339(), now.timestamp() + APPROVAL_SECS],
        )?;
        Ok(self.get_approval(project, &id)?.expect("just stored"))
    }

    pub fn get_approval(&self, project: &str, id: &str) -> Result<Option<Approval>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(&format!("SELECT {COLUMNS} FROM approvals WHERE project = ?1 AND id = ?2"), params![project, id], row)
            .optional()?)
    }

    /// The questions of a project that still wait for an answer.
    pub fn pending_approvals(&self, project: &str) -> Result<Vec<Approval>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM approvals WHERE project = ?1 AND status = 'pending' AND expires_at_epoch > ?2 ORDER BY created_at"
        ))?;
        let rows = stmt.query_map(params![project, Utc::now().timestamp()], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The one answer a question gets. False when it was answered before, or its time is over.
    pub fn decide_approval(&self, project: &str, id: &str, allow: bool, decided_by: &str) -> Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE approvals SET status = ?3, decided_by = ?4
             WHERE project = ?1 AND id = ?2 AND status = 'pending' AND expires_at_epoch > ?5",
            params![project, id, if allow { "allowed" } else { "denied" }, decided_by, Utc::now().timestamp()],
        )?;
        Ok(changed == 1)
    }

    /// The agent went on, so what it asked is answered where it runs, or no longer wanted. Says how many were open.
    pub fn close_approvals(&self, project: &str, agent_id: &str, session_id: &str) -> Result<usize> {
        Ok(self.conn.lock().unwrap().execute(
            "UPDATE approvals SET status = 'closed' WHERE project = ?1 AND agent_id = ?2 AND session_id = ?3 AND status = 'pending'",
            params![project, agent_id, session_id],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_gets_one_answer_and_none_after_its_time() {
        let db = SkeinDb::open_in_memory().unwrap();
        let ask = || db.create_approval("garden", "claude@studio", "Claude", "studio", "fp", "s-1", "Bash", "ls", true).unwrap().id;
        let status = |id: &str| db.get_approval("garden", id).unwrap().unwrap().status;

        let first = ask();
        assert!(db.decide_approval("garden", &first, true, "user:alex").unwrap());
        assert!(!db.decide_approval("garden", &first, false, "user:alex").unwrap(), "the second click changes nothing");
        assert_eq!(status(&first), "allowed");
        assert!(!db.decide_approval("shed", &ask(), true, "user:alex").unwrap(), "not from another project");

        // Nobody answered in time: it is a no, and a late click does not turn it into a yes.
        let late = ask();
        db.conn.lock().unwrap().execute("UPDATE approvals SET expires_at_epoch = 1 WHERE id = ?1", params![late]).unwrap();
        assert_eq!(status(&late), "expired");
        assert!(!db.decide_approval("garden", &late, true, "user:alex").unwrap());
        assert!(db.pending_approvals("garden").unwrap().iter().all(|a| a.id != late));

        // The agent went on in its own window.
        let open = ask();
        assert!(db.close_approvals("garden", "claude@studio", "s-1").unwrap() >= 1);
        assert_eq!(status(&open), "closed");
    }
}
