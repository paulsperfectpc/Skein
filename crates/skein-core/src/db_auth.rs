//! Phase 2 SQLite Schema & Data Layer (`users`, `identities`, `web_sessions`, `project_members`,
//! `auth_providers`, `computer_codes`, per-project storage summary, and scoped readable export).

use anyhow::{bail, Result};
use chrono::{Duration, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::auth::{generate_computer_code, generate_session_token, normalize_code};
use crate::crypto::{open_text, seal_text};
use crate::db::SkeinDb;
use crate::security::{generate_api_key, sha256_hex, AGENT_KEY};
use crate::types::*;

const SESSION_TTL_DAYS: i64 = 30;
const SESSION_IDLE_DAYS: i64 = 14;
/// How exact "last seen" is.
const SEEN_EVERY_MINUTES: i64 = 5;

impl SkeinDb {
    pub fn init_phase2_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(crate::db_settings::TABLE)?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS users (
                id            TEXT PRIMARY KEY,
                name          TEXT NOT NULL,
                role          TEXT NOT NULL,
                password_hash TEXT NOT NULL DEFAULT '',
                disabled_at   TEXT,
                created_at    TEXT NOT NULL,
                updated_at    TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS identities (
                id            TEXT PRIMARY KEY,
                user_id       TEXT NOT NULL,
                provider      TEXT NOT NULL,
                subject       TEXT NOT NULL,
                display_label TEXT NOT NULL DEFAULT '',
                created_at    TEXT NOT NULL,
                UNIQUE (provider, subject)
            );
            CREATE INDEX IF NOT EXISTS idx_identities_user ON identities(user_id);

            CREATE TABLE IF NOT EXISTS web_sessions (
                id           TEXT PRIMARY KEY,
                user_id      TEXT NOT NULL,
                token_hash   TEXT UNIQUE NOT NULL,
                device       TEXT NOT NULL DEFAULT '',
                address      TEXT NOT NULL DEFAULT '',
                created_at   TEXT NOT NULL,
                last_seen_at TEXT NOT NULL,
                expires_at   TEXT NOT NULL,
                revoked_at   TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_web_sessions_user ON web_sessions(user_id);

            CREATE TABLE IF NOT EXISTS project_members (
                project     TEXT NOT NULL,
                user_id     TEXT NOT NULL,
                scopes_json TEXT NOT NULL,
                added_by    TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL,
                updated_at  TEXT NOT NULL,
                PRIMARY KEY (project, user_id)
            );
            CREATE INDEX IF NOT EXISTS idx_project_members_user ON project_members(user_id);

            CREATE TABLE IF NOT EXISTS auth_providers (
                id            TEXT PRIMARY KEY,
                enabled       INTEGER NOT NULL DEFAULT 0,
                client_id     TEXT NOT NULL DEFAULT '',
                secret_enc    TEXT NOT NULL DEFAULT '',
                tenant        TEXT NOT NULL DEFAULT '',
                last_test_ok  INTEGER,
                last_test_at  TEXT,
                last_test_msg TEXT NOT NULL DEFAULT '',
                updated_at    TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS computer_codes (
                id            TEXT PRIMARY KEY,
                code_hash     TEXT UNIQUE NOT NULL,
                owner_user_id TEXT NOT NULL,
                expires_at    TEXT NOT NULL,
                used_at       TEXT,
                created_at    TEXT NOT NULL,
                project       TEXT NOT NULL DEFAULT ''
            );

            -- Whoever joined still knows the token, so removing a person must also end their invite.
            CREATE TABLE IF NOT EXISTS invite_uses (
                invite_id TEXT NOT NULL,
                user_id   TEXT NOT NULL,
                PRIMARY KEY (invite_id, user_id)
            );

            -- Phase 3: Streamer-Safe & Delayed Read-Only Viewer Mode per project
            CREATE TABLE IF NOT EXISTS project_viewers (
                project            TEXT PRIMARY KEY,
                enabled            INTEGER NOT NULL DEFAULT 0,
                delay_secs         INTEGER NOT NULL DEFAULT 45,
                show_work          INTEGER NOT NULL DEFAULT 0,
                show_files         INTEGER NOT NULL DEFAULT 0,
                streamer_safe_mode INTEGER NOT NULL DEFAULT 0,
                token_prefix       TEXT NOT NULL DEFAULT '',
                token_hash         TEXT NOT NULL DEFAULT '',
                updated_at         TEXT NOT NULL
            );

            -- A person's own background picture. `version` changes with every new picture.
            CREATE TABLE IF NOT EXISTS user_backgrounds (
                user_id    TEXT PRIMARY KEY,
                version    TEXT NOT NULL,
                kind       TEXT NOT NULL,
                picture    BLOB NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        // Also track reported per-project `can_edit` metadata on wake_runners (read-only mirror of runner.toml)
        let _ = conn.execute(
            "ALTER TABLE wake_runners ADD COLUMN projects_meta_json TEXT NOT NULL DEFAULT '[]'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE wake_runners ADD COLUMN owner_user_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE devices ADD COLUMN owner_user_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE devices ADD COLUMN os TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE computer_codes ADD COLUMN project TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE project_viewers ADD COLUMN started_at TEXT NOT NULL DEFAULT ''",
            [],
        );
        conn.execute("UPDATE project_viewers SET started_at = updated_at WHERE started_at = ''", [])?;
        revoke_all_left_over_invites(&conn, &Utc::now().to_rfc3339())?;
        Ok(())
    }

    // ---------- Users & Setup ----------

    pub fn has_owner_user(&self) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'owner' AND disabled_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(cnt > 0)
    }

    pub fn create_owner_and_backup_users(
        &self,
        owner_name: &str,
        owner_password_hash: &str,
        backup_password_hash: &str,
    ) -> Result<UserSummary> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let existing: i64 = tx.query_row(
            "SELECT COUNT(*) FROM users WHERE role = 'owner' AND disabled_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        if existing > 0 {
            bail!("ERR:ALREADY_SET_UP");
        }
        ensure_name_free(&tx, owner_name, "")?;
        let now = Utc::now().to_rfc3339();
        let owner_id = format!("usr_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let backup_id = format!("usr_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        tx.execute(
            "INSERT INTO users (id, name, role, password_hash, created_at, updated_at)
             VALUES (?1, ?2, 'owner', ?3, ?4, ?4)",
            params![owner_id, owner_name.trim(), owner_password_hash, now],
        )?;
        tx.execute(
            "INSERT INTO users (id, name, role, password_hash, created_at, updated_at)
             VALUES (?1, 'Backup Admin', 'backup', ?2, ?3, ?3)",
            params![backup_id, backup_password_hash, now],
        )?;
        // Until now the Hub asked nobody who they are. Whoever was there first may have left a key for themselves, or a
        // start that would wait for the owner's first computer.
        tx.execute("UPDATE devices SET status = 'revoked', api_key_hash = '', api_key_enc = '', updated_at = ?1", params![now])?;
        tx.execute("UPDATE wake_runners SET wake_key_enc = '', status = 'offline'", [])?;
        tx.execute("DELETE FROM computer_codes", [])?;
        tx.execute(
            "UPDATE wake_requests SET status = 'failed', updated_at = ?1, result_note = 'From before this Skein was set up'
             WHERE status IN ('asking', 'queued', 'dispatched', 'running')",
            params![now],
        )?;
        tx.execute("UPDATE message_deliveries SET fallback_after_epoch = NULL", [])?;
        tx.commit()?;
        Ok(UserSummary {
            id: owner_id,
            name: owner_name.trim().to_string(),
            role: "owner".to_string(),
            identities: Vec::new(),
            has_password: !owner_password_hash.is_empty(),
            projects: Vec::new(),
            background: None,
        })
    }

    pub fn create_member_user(
        &self,
        name: &str,
        password_hash: &str,
    ) -> Result<UserRecord> {
        let now = Utc::now().to_rfc3339();
        let id = format!("usr_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let conn = self.conn.lock().unwrap();
        ensure_name_free(&conn, name, &id)?;
        conn.execute(
            "INSERT INTO users (id, name, role, password_hash, created_at, updated_at)
             VALUES (?1, ?2, 'member', ?3, ?4, ?4)",
            params![id, name.trim(), password_hash, now],
        )?;
        Ok(UserRecord {
            id,
            name: name.trim().to_string(),
            role: "member".to_string(),
            password_hash: password_hash.to_string(),
            disabled_at: None,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    /// For sign-in with a provider, where nobody is there to pick another name: "Robin", "Robin 2", …
    pub fn create_member_user_with_free_name(&self, name: &str) -> Result<UserRecord> {
        let mut n = 1;
        loop {
            let candidate = if n == 1 { name.trim().to_string() } else { format!("{} {n}", name.trim()) };
            match self.create_member_user(&candidate, "") {
                Err(e) if n < 1000 && e.to_string().contains("ERR:NAME_TAKEN") => n += 1,
                other => return other,
            }
        }
    }

    pub fn is_name_free(&self, name: &str) -> Result<bool> {
        Ok(ensure_name_free(&self.conn.lock().unwrap(), name, "").is_ok())
    }

    pub fn find_user_by_name_ci(&self, name: &str) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, role, password_hash, disabled_at, created_at, updated_at
             FROM users
             WHERE LOWER(name) = LOWER(?1) AND role != 'backup' AND disabled_at IS NULL
             LIMIT 1",
            params![name.trim()],
            |r| {
                Ok(UserRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    password_hash: r.get(3)?,
                    disabled_at: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn find_backup_user(&self) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, role, password_hash, disabled_at, created_at, updated_at
             FROM users
             WHERE role = 'backup' AND disabled_at IS NULL
             LIMIT 1",
            [],
            |r| {
                Ok(UserRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    password_hash: r.get(3)?,
                    disabled_at: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_user_record(&self, user_id: &str) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, name, role, password_hash, disabled_at, created_at, updated_at
             FROM users WHERE id = ?1 AND disabled_at IS NULL",
            params![user_id],
            |r| {
                Ok(UserRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    password_hash: r.get(3)?,
                    disabled_at: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_user_summary(&self, user_id: &str) -> Result<Option<UserSummary>> {
        let Some(rec) = self.get_user_record(user_id)? else {
            return Ok(None);
        };
        let identities = self.list_user_identities(user_id)?;
        let projects = if rec.role == "member" { self.list_user_project_memberships(user_id)? } else { Vec::new() };
        Ok(Some(UserSummary {
            projects,
            id: rec.id,
            name: rec.name,
            role: rec.role,
            identities,
            has_password: !rec.password_hash.trim().is_empty(),
            background: self.user_background_version(user_id)?,
        }))
    }

    // ---------- Own Background Picture ----------

    fn user_background_version(&self, user_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT version FROM user_backgrounds WHERE user_id = ?1", params![user_id], |r| r.get(0))
            .optional()
            .map_err(Into::into)
    }

    pub fn get_user_background(&self, user_id: &str) -> Result<Option<(String, Vec<u8>)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT kind, picture FROM user_backgrounds WHERE user_id = ?1", params![user_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(Into::into)
    }

    pub fn set_user_background(&self, user_id: &str, kind: &str, picture: &[u8]) -> Result<()> {
        let version = &sha256_hex(picture)[..16];
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO user_backgrounds (user_id, version, kind, picture, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id) DO UPDATE SET
                version = excluded.version, kind = excluded.kind, picture = excluded.picture, updated_at = excluded.updated_at",
            params![user_id, version, kind, picture, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete_user_background(&self, user_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM user_backgrounds WHERE user_id = ?1", params![user_id])?;
        Ok(())
    }

    pub fn update_user_name(&self, user_id: &str, name: &str) -> Result<Option<UserSummary>> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            ensure_name_free(&conn, name, user_id)?;
            let n = conn.execute(
                "UPDATE users SET name = ?2, updated_at = ?3 WHERE id = ?1 AND disabled_at IS NULL",
                params![user_id, name.trim(), now],
            )?;
            if n == 0 {
                return Ok(None);
            }
        }
        self.get_user_summary(user_id)
    }

    pub fn update_user_password(&self, user_id: &str, password_hash: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE users SET password_hash = ?2, updated_at = ?3 WHERE id = ?1 AND disabled_at IS NULL",
            params![user_id, password_hash, now],
        )?;
        Ok(n > 0)
    }

    pub fn delete_user(&self, user_id: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let role: Option<String> = tx
            .query_row(
                "SELECT role FROM users WHERE id = ?1 AND disabled_at IS NULL",
                params![user_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(role) = role else {
            return Ok(false);
        };
        if role == "owner" || role == "backup" {
            bail!("ERR:FORBIDDEN: cannot delete owner or backup account");
        }
        tx.execute(
            "UPDATE web_sessions SET revoked_at = ?2 WHERE user_id = ?1 AND revoked_at IS NULL",
            params![user_id, now],
        )?;
        tx.execute("DELETE FROM project_members WHERE user_id = ?1", params![user_id])?;
        tx.execute("DELETE FROM identities WHERE user_id = ?1", params![user_id])?;
        tx.execute("DELETE FROM user_backgrounds WHERE user_id = ?1", params![user_id])?;
        revoke_left_over_invites(&tx, user_id, &now)?;
        let computers: Vec<String> = tx
            .prepare("SELECT device_fp FROM devices WHERE owner_user_id = ?1")?
            .query_map(params![user_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for fp in &computers {
            switch_off_runner(&tx, fp, &now)?;
        }
        tx.execute(
            "UPDATE devices SET status = 'revoked', api_key_hash = '', api_key_enc = '', updated_at = ?2 WHERE owner_user_id = ?1",
            params![user_id, now],
        )?;
        tx.execute("DELETE FROM computer_codes WHERE owner_user_id = ?1", params![user_id])?;
        tx.execute(
            "UPDATE users SET disabled_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![user_id, now],
        )?;
        tx.commit()?;
        Ok(true)
    }

    // ---------- Identities ----------

    pub fn list_user_identities(&self, user_id: &str) -> Result<Vec<UserIdentitySummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT provider, display_label FROM identities WHERE user_id = ?1 ORDER BY provider",
        )?;
        let rows = stmt.query_map(params![user_id], |r| {
            Ok(UserIdentitySummary {
                provider: r.get(0)?,
                label: r.get(1)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn find_user_by_identity(&self, provider: &str, subject: &str) -> Result<Option<UserRecord>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT u.id, u.name, u.role, u.password_hash, u.disabled_at, u.created_at, u.updated_at
             FROM identities i
             JOIN users u ON u.id = i.user_id
             WHERE i.provider = ?1 AND i.subject = ?2 AND u.disabled_at IS NULL",
            params![provider.to_ascii_lowercase(), subject],
            |r| {
                Ok(UserRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    password_hash: r.get(3)?,
                    disabled_at: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn link_user_identity(
        &self,
        user_id: &str,
        provider: &str,
        subject: &str,
        display_label: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let id = format!("idn_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let conn = self.conn.lock().unwrap();
        let existing_owner: Option<String> = conn
            .query_row(
                "SELECT user_id FROM identities WHERE provider = ?1 AND subject = ?2",
                params![provider.to_ascii_lowercase(), subject],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(other) = existing_owner {
            if other != user_id {
                bail!("ERR:IDENTITY_IN_USE: this external account is already linked to another user");
            }
            conn.execute(
                "UPDATE identities SET display_label = ?3 WHERE provider = ?1 AND subject = ?2",
                params![provider.to_ascii_lowercase(), subject, display_label],
            )?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO identities (id, user_id, provider, subject, display_label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                user_id,
                provider.to_ascii_lowercase(),
                subject,
                display_label,
                now
            ],
        )?;
        Ok(())
    }

    /// Removes a linked provider identity, refusing if it is the user's last way to sign in.
    pub fn unlink_user_identity(&self, user_id: &str, provider: &str) -> Result<Result<bool, &'static str>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let pw: String = tx
            .query_row(
                "SELECT password_hash FROM users WHERE id = ?1 AND disabled_at IS NULL",
                params![user_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let has_pw = !pw.trim().is_empty();
        let id_cnt: i64 = tx.query_row(
            "SELECT COUNT(*) FROM identities WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        let matching_cnt: i64 = tx.query_row(
            "SELECT COUNT(*) FROM identities WHERE user_id = ?1 AND provider = ?2",
            params![user_id, provider.to_ascii_lowercase()],
            |r| r.get(0),
        )?;
        if matching_cnt == 0 {
            return Ok(Ok(false));
        }
        if !has_pw && (id_cnt - matching_cnt) <= 0 {
            return Ok(Err("ERR:LAST_SIGN_IN"));
        }
        tx.execute(
            "DELETE FROM identities WHERE user_id = ?1 AND provider = ?2",
            params![user_id, provider.to_ascii_lowercase()],
        )?;
        tx.commit()?;
        Ok(Ok(true))
    }

    // ---------- Web Sessions ----------

    pub fn create_web_session(
        &self,
        user_id: &str,
        device: &str,
        address: &str,
    ) -> Result<(String, String)> {
        let (raw_token, token_hash) = generate_session_token();
        let session_id = format!("ses_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let exp_s = (now + Duration::days(SESSION_TTL_DAYS)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO web_sessions (id, user_id, token_hash, device, address, created_at, last_seen_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
            params![session_id, user_id, token_hash, device, address, now_s, exp_s],
        )?;
        Ok((session_id, raw_token))
    }

    pub fn authenticate_web_session(
        &self,
        raw_token: &str,
    ) -> Result<Option<(UserSummary, String)>> {
        let trimmed = raw_token.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let hash = sha256_hex(trimmed.as_bytes());
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let found: Option<(String, String, String, String)> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT s.id, s.user_id, s.expires_at, s.last_seen_at
                 FROM web_sessions s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.token_hash = ?1 AND s.revoked_at IS NULL AND u.disabled_at IS NULL",
                params![hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
        };
        let Some((ses_id, user_id, exp_s, last_seen_s)) = found else {
            return Ok(None);
        };
        let expired = chrono::DateTime::parse_from_rfc3339(&exp_s)
            .map(|dt| dt.with_timezone(&Utc) < now)
            .unwrap_or(true);
        let idle_expired = chrono::DateTime::parse_from_rfc3339(&last_seen_s)
            .map(|dt| dt.with_timezone(&Utc) + Duration::days(SESSION_IDLE_DAYS) < now)
            .unwrap_or(false);
        if expired || idle_expired {
            let _ = self.revoke_web_session(&ses_id);
            return Ok(None);
        }
        // Not on every request: an open tab asks all the time, and a write each time keeps the disk and
        // every copy of the database busy although nothing happens.
        let seen = chrono::DateTime::parse_from_rfc3339(&last_seen_s).map(|dt| now.signed_duration_since(dt));
        if seen.map_or(true, |ago| ago > Duration::minutes(SEEN_EVERY_MINUTES)) {
            let conn = self.conn.lock().unwrap();
            let _ = conn.execute(
                "UPDATE web_sessions SET last_seen_at = ?2 WHERE id = ?1",
                params![ses_id, now_s],
            );
        }
        let Some(user) = self.get_user_summary(&user_id)? else {
            return Ok(None);
        };
        Ok(Some((user, ses_id)))
    }

    pub fn list_user_sessions(
        &self,
        user_id: &str,
        current_session_id: &str,
    ) -> Result<Vec<WebSessionInfo>> {
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, device, address, created_at, last_seen_at
             FROM web_sessions
             WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
             ORDER BY last_seen_at DESC",
        )?;
        let rows = stmt.query_map(params![user_id, now_s], |r| {
            let id: String = r.get(0)?;
            Ok(WebSessionInfo {
                current: id == current_session_id,
                id,
                device: r.get(1)?,
                address: r.get(2)?,
                created_at: r.get(3)?,
                last_seen_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn revoke_web_session(&self, session_id: &str) -> Result<bool> {
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE web_sessions SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
            params![session_id, now_s],
        )?;
        Ok(n > 0)
    }

    pub fn revoke_user_session(&self, user_id: &str, session_id: &str) -> Result<bool> {
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE web_sessions SET revoked_at = ?3 WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL",
            params![session_id, user_id, now_s],
        )?;
        Ok(n > 0)
    }

    pub fn revoke_other_user_sessions(&self, user_id: &str, keep_session_id: &str) -> Result<usize> {
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE web_sessions SET revoked_at = ?3
             WHERE user_id = ?1 AND id != ?2 AND revoked_at IS NULL",
            params![user_id, keep_session_id, now_s],
        )?;
        Ok(n)
    }

    // ---------- Project Members & People ----------

    pub fn upsert_project_member(
        &self,
        project: &str,
        user_id: &str,
        scopes: &InviteScopes,
        added_by: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let scopes_json = serde_json::to_string(scopes)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO project_members (project, user_id, scopes_json, added_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(project, user_id) DO UPDATE SET
               scopes_json = excluded.scopes_json,
               updated_at = excluded.updated_at",
            params![project, user_id, scopes_json, added_by, now],
        )?;
        Ok(())
    }

    pub fn record_invite_use(&self, invite_id: &str, user_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT OR IGNORE INTO invite_uses (invite_id, user_id) VALUES (?1, ?2)",
            params![invite_id, user_id],
        )?;
        Ok(())
    }

    /// Whether this account has already joined using `invite_id`.
    pub fn has_used_invite(&self, invite_id: &str, user_id: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM invite_uses WHERE invite_id = ?1 AND user_id = ?2)",
            params![invite_id, user_id],
            |r| r.get(0),
        )?)
    }

    /// Joins a member to a project via an invite and records the invite use.
    /// An existing membership row is only overwritten when the invite was created strictly after
    /// that row's `updated_at`, so an older link can never restore rights the owner took away.
    pub fn join_project_from_invite(
        &self,
        invite_id: &str,
        project: &str,
        user_id: &str,
        scopes: &InviteScopes,
        added_by: &str,
        invite_created_at: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let scopes_json = serde_json::to_string(scopes)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let existing_updated: Option<String> = tx
            .query_row(
                "SELECT updated_at FROM project_members WHERE project = ?1 AND user_id = ?2",
                params![project, user_id],
                |r| r.get(0),
            )
            .optional()?;
        match existing_updated {
            None => {
                tx.execute(
                    "INSERT INTO project_members (project, user_id, scopes_json, added_by, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![project, user_id, scopes_json, added_by, now],
                )?;
            }
            Some(existing_at) => {
                let newer = match (
                    chrono::DateTime::parse_from_rfc3339(invite_created_at),
                    chrono::DateTime::parse_from_rfc3339(&existing_at),
                ) {
                    (Ok(inv_dt), Ok(mem_dt)) => inv_dt > mem_dt,
                    _ => false,
                };
                if newer {
                    tx.execute(
                        "UPDATE project_members SET scopes_json = ?1, updated_at = ?2
                         WHERE project = ?3 AND user_id = ?4",
                        params![scopes_json, now, project, user_id],
                    )?;
                }
            }
        }
        tx.execute(
            "INSERT OR IGNORE INTO invite_uses (invite_id, user_id) VALUES (?1, ?2)",
            params![invite_id, user_id],
        )?;
        revoke_left_over_invites(&tx, user_id, &now)?;
        tx.commit()?;
        Ok(())
    }

    /// The person behind a computer's key, if that person is a `member`.
    pub fn member_by_api_key(&self, api_key: &str) -> Result<Option<UserSummary>> {
        let found: Option<(String, String)> = self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT u.id, d.projects FROM devices d JOIN users u ON u.id = d.owner_user_id
                 WHERE d.api_key_hash = ?1 AND d.status = 'approved' AND u.role = 'member'",
                params![sha256_hex(api_key.as_bytes())],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((id, projects)) = found else { return Ok(None) };
        let projects: Vec<String> = serde_json::from_str(&projects).unwrap_or_default();
        let mut user = self.get_user_summary(&id)?;
        // The key of a single agent opens one project, not all of its person.
        if let Some(user) = user.as_mut().filter(|_| !projects.iter().any(|p| p == "*")) {
            user.projects.retain(|p| projects.contains(&p.slug));
        }
        Ok(user)
    }

    /// The projects that the key of a computer or an agent opens, `*` for all. `None`: there is no such key any more.
    pub fn projects_of_api_key(&self, api_key: &str) -> Result<Option<Vec<String>>> {
        let found: Option<String> = self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT projects FROM devices WHERE api_key_hash = ?1 AND status = 'approved'",
                params![sha256_hex(api_key.as_bytes())],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.map(|projects| serde_json::from_str(&projects).unwrap_or_default()))
    }

    /// Whether this computer registered this worker, so one computer cannot act for another.
    pub fn runner_belongs_to(&self, runner_id: &str, device_fp: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM wake_runners WHERE runner_id = ?1 AND device_fp = ?2 AND device_fp != '')",
            params![runner_id, device_fp],
            |r| r.get(0),
        )?)
    }

    pub fn get_project_member_scopes(
        &self,
        project: &str,
        user_id: &str,
    ) -> Result<Option<InviteScopes>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT scopes_json FROM project_members WHERE project = ?1 AND user_id = ?2",
                params![project, user_id],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn list_user_project_memberships(&self, user_id: &str) -> Result<Vec<PersonProjectMembership>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, scopes_json FROM project_members WHERE user_id = ?1 ORDER BY project",
        )?;
        let rows = stmt.query_map(params![user_id], |r| {
            let slug: String = r.get(0)?;
            let sj: String = r.get(1)?;
            Ok((slug, sj))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (slug, sj) = r?;
            let scopes: InviteScopes = serde_json::from_str(&sj).unwrap_or_default();
            out.push(PersonProjectMembership { slug, scopes });
        }
        Ok(out)
    }

    pub fn replace_user_project_memberships(
        &self,
        user_id: &str,
        projects: &[PersonProjectMembership],
        updated_by: &str,
    ) -> Result<Option<PersonSummary>> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM users WHERE id = ?1 AND disabled_at IS NULL",
                    params![user_id],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let existing: std::collections::HashMap<
                String,
                (Option<InviteScopes>, String, String, String),
            > = {
                let mut stmt = tx.prepare(
                    "SELECT project, scopes_json, added_by, created_at, updated_at
                     FROM project_members WHERE user_id = ?1",
                )?;
                let rows = stmt.query_map(params![user_id], |r| {
                    let project: String = r.get(0)?;
                    let sj: String = r.get(1)?;
                    let added_by: String = r.get(2)?;
                    let created_at: String = r.get(3)?;
                    let updated_at: String = r.get(4)?;
                    Ok((
                        project,
                        (
                            serde_json::from_str::<InviteScopes>(&sj).ok(),
                            added_by,
                            created_at,
                            updated_at,
                        ),
                    ))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            tx.execute("DELETE FROM project_members WHERE user_id = ?1", params![user_id])?;
            for m in projects {
                let sj = serde_json::to_string(&m.scopes)?;
                let (added_by, created_at, updated_at) = match existing.get(&m.slug) {
                    Some((Some(old_scopes), old_added_by, old_created_at, old_updated_at))
                        if scopes_equal(old_scopes, &m.scopes) =>
                    {
                        (
                            old_added_by.as_str(),
                            old_created_at.as_str(),
                            old_updated_at.as_str(),
                        )
                    }
                    Some((_, _, old_created_at, _)) => {
                        (updated_by, old_created_at.as_str(), now.as_str())
                    }
                    None => (updated_by, now.as_str(), now.as_str()),
                };
                tx.execute(
                    "INSERT INTO project_members (project, user_id, scopes_json, added_by, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![m.slug, user_id, sj, added_by, created_at, updated_at],
                )?;
            }
            revoke_left_over_invites(&tx, user_id, &now)?;
            tx.commit()?;
        }
        let people = self.list_people()?;
        Ok(people.into_iter().find(|p| p.id == user_id))
    }

    /// Everybody with an account who can open this project.
    pub fn names_of_people(&self, project: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT name FROM users u
             WHERE disabled_at IS NULL AND role != 'backup'
               AND (role = 'owner' OR EXISTS (SELECT 1 FROM project_members m WHERE m.user_id = u.id AND m.project = ?1))",
        )?;
        let names = stmt.query_map(params![project], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok(names)
    }

    pub fn list_people(&self) -> Result<Vec<PersonSummary>> {
        let users: Vec<(String, String, String, Option<String>)> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT u.id, u.name, u.role,
                        (SELECT MAX(s.last_seen_at) FROM web_sessions s WHERE s.user_id = u.id)
                 FROM users u
                 WHERE u.disabled_at IS NULL AND u.role != 'backup'
                 ORDER BY CASE u.role WHEN 'owner' THEN 0 ELSE 1 END, u.created_at ASC",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            let mut v = Vec::new();
            for r in rows {
                v.push(r?);
            }
            v
        };
        let mut out = Vec::with_capacity(users.len());
        for (id, name, role, last_seen_at) in users {
            let projects = self.list_user_project_memberships(&id)?;
            out.push(PersonSummary {
                id,
                name,
                role,
                projects,
                last_seen_at,
            });
        }
        Ok(out)
    }

    pub fn list_all_invites(&self) -> Result<Vec<InviteRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, label, token_prefix, scopes_json, wire_tier, max_uses, use_count,
                    expires_at, revoked_at, last_used_at, created_by, created_at
             FROM project_invites
             ORDER BY created_at DESC",
        )?;
        let now = Utc::now();
        let rows = stmt.query_map([], |r| {
            let scopes_json: String = r.get(4)?;
            let tier_s: String = r.get(5)?;
            let expires_at: Option<String> = r.get(8)?;
            let revoked_at: Option<String> = r.get(9)?;
            let status = if revoked_at.is_some() {
                "revoked"
            } else if expires_at.as_deref().is_some_and(|e| {
                chrono::DateTime::parse_from_rfc3339(e)
                    .map(|dt| dt.with_timezone(&Utc) < now)
                    .unwrap_or(false)
            }) {
                "expired"
            } else {
                "active"
            };
            Ok(InviteRecord {
                id: r.get(0)?,
                project: r.get(1)?,
                label: r.get(2)?,
                token_prefix: r.get(3)?,
                scopes: serde_json::from_str(&scopes_json).unwrap_or_default(),
                wire_tier: crate::config::WireTier::parse_str(&tier_s).unwrap_or_default(),
                max_uses: r.get(6)?,
                use_count: r.get(7)?,
                expires_at,
                revoked_at,
                last_used_at: r.get(10)?,
                status: status.to_string(),
                created_by: r.get(11)?,
                created_at: r.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ---------- Auth Providers ----------

    pub fn get_auth_provider(&self, id: &str) -> Result<Option<AuthProviderStored>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, enabled, client_id, secret_enc, tenant, last_test_ok, last_test_at, last_test_msg, updated_at
             FROM auth_providers WHERE id = ?1",
            params![id.to_ascii_lowercase()],
            |r| {
                let en: i64 = r.get(1)?;
                let ok_i: Option<i64> = r.get(5)?;
                Ok(AuthProviderStored {
                    id: r.get(0)?,
                    enabled: en != 0,
                    client_id: r.get(2)?,
                    secret_enc: r.get(3)?,
                    tenant: r.get(4)?,
                    last_test_ok: ok_i.map(|v| v != 0),
                    last_test_at: r.get(6)?,
                    last_test_msg: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn upsert_auth_provider(
        &self,
        id: &str,
        enabled: bool,
        client_id: &str,
        raw_secret: Option<&str>,
        tenant: Option<&str>,
        master_key: &[u8; 32],
    ) -> Result<AuthProviderStored> {
        let pid = id.trim().to_ascii_lowercase();
        let existing = self.get_auth_provider(&pid)?;
        let secret_enc = match raw_secret {
            Some(s) if !s.trim().is_empty() => seal_text(master_key, s.trim())?,
            Some(_) => String::new(),
            None => existing.as_ref().map(|e| e.secret_enc.clone()).unwrap_or_default(),
        };
        let tenant_val = match tenant {
            Some(t) => t.trim().to_string(),
            None => existing.as_ref().map(|e| e.tenant.clone()).unwrap_or_default(),
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO auth_providers (id, enabled, client_id, secret_enc, tenant, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               enabled = excluded.enabled,
               client_id = excluded.client_id,
               secret_enc = excluded.secret_enc,
               tenant = excluded.tenant,
               updated_at = excluded.updated_at",
            params![pid, if enabled { 1 } else { 0 }, client_id.trim(), secret_enc, tenant_val, now],
        )?;
        drop(conn);
        Ok(self.get_auth_provider(&pid)?.expect("just upserted"))
    }

    pub fn open_auth_provider_secret(
        &self,
        prov: &AuthProviderStored,
        master_key: &[u8; 32],
    ) -> Result<String> {
        if prov.secret_enc.trim().is_empty() {
            return Ok(String::new());
        }
        open_text(master_key, &prov.secret_enc)
    }

    pub fn record_auth_provider_test(&self, id: &str, ok: bool, message: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let pid = id.trim().to_ascii_lowercase();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO auth_providers (id, enabled, client_id, secret_enc, tenant, last_test_ok, last_test_at, last_test_msg, updated_at)
             VALUES (?1, 0, '', '', '', ?2, ?3, ?4, ?3)
             ON CONFLICT(id) DO UPDATE SET
               last_test_ok = excluded.last_test_ok,
               last_test_at = excluded.last_test_at,
               last_test_msg = excluded.last_test_msg,
               updated_at = excluded.updated_at",
            params![pid, if ok { 1 } else { 0 }, now, message],
        )?;
        Ok(())
    }

    // ---------- Computer Connect Codes & Computers ----------

    /// With a project, the code is for one agent in it. Without (`""`), it is for a whole computer.
    pub fn create_computer_code(&self, owner_user_id: &str, ttl_secs: i64, project: &str) -> Result<(String, i64)> {
        let code = generate_computer_code();
        let hash = sha256_hex(normalize_code(&code).as_bytes());
        let id = format!("cc_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = Utc::now();
        let exp = (now + Duration::seconds(ttl_secs)).to_rfc3339();
        let conn = self.conn.lock().unwrap();
        // The page makes one whenever it shows the prompt. A day later nobody asks why it stopped working.
        conn.execute("DELETE FROM computer_codes WHERE expires_at < ?1", params![(now - Duration::days(1)).to_rfc3339()])?;
        conn.execute(
            "INSERT INTO computer_codes (id, code_hash, owner_user_id, expires_at, created_at, project)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, hash, owner_user_id, exp, now.to_rfc3339(), project],
        )?;
        Ok((code, ttl_secs))
    }

    /// It was a code for this project, and it is used up or too old. Says nothing about codes that never existed.
    pub fn is_spent_code(&self, raw_code: &str, project: &str) -> Result<bool> {
        let hash = sha256_hex(normalize_code(raw_code).as_bytes());
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT used_at IS NOT NULL OR expires_at < ?3 FROM computer_codes WHERE code_hash = ?1 AND project = ?2",
                params![hash, project, Utc::now().to_rfc3339()],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    /// Atomically validates and consumes a one-time computer connect code.
    /// Returns `Ok(Ok(owner_user_id))` on success, or `Ok(Err("ERR:CODE_EXPIRED"|"ERR:CODE_INVALID"))`.
    /// A code only works for what it was made for: the same project, or a computer (`""`).
    pub fn consume_computer_code(&self, raw_code: &str, project: &str) -> Result<Result<String, &'static str>> {
        let norm = normalize_code(raw_code);
        if norm.is_empty() {
            return Ok(Err("ERR:CODE_INVALID"));
        }
        let hash = sha256_hex(norm.as_bytes());
        let now = Utc::now();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let row: Option<(String, String, String, Option<String>)> = tx
            .query_row(
                "SELECT id, owner_user_id, expires_at, used_at FROM computer_codes WHERE code_hash = ?1 AND project = ?2",
                params![hash, project],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((id, owner_user_id, expires_at, used_at)) = row else {
            return Ok(Err("ERR:CODE_INVALID"));
        };
        if used_at.is_some() {
            return Ok(Err("ERR:CODE_EXPIRED"));
        }
        let expired = chrono::DateTime::parse_from_rfc3339(&expires_at)
            .map(|dt| dt.with_timezone(&Utc) < now)
            .unwrap_or(true);
        if expired {
            return Ok(Err("ERR:CODE_EXPIRED"));
        }
        tx.execute(
            "UPDATE computer_codes SET used_at = ?2 WHERE id = ?1 AND used_at IS NULL",
            params![id, now.to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(Ok(owner_user_id))
    }

    /// A key for one agent in one project, and for nothing that belongs to the whole Hub (`authorize`). The owner can end it under Settings, Security.
    pub fn connect_agent(&self, owner_user_id: &str, name: &str, runtime: &str, project: &str) -> Result<String> {
        let (api_key, prefix, hash) = generate_api_key();
        let id = format!("dev_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        self.conn.lock().unwrap().execute(
            "INSERT INTO devices (id, device_name, agent_runtime, device_fp, public_nkey, api_key_prefix, api_key_hash,
                                  api_key_enc, status, projects, wire_tier, allow_t3, owner_user_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?7, 'approved', ?8, 'T3', 1, ?9, ?10, ?10)",
            params![
                id,
                name,
                runtime,
                format!("{AGENT_KEY}{id}"),
                prefix,
                hash,
                api_key,
                serde_json::to_string(&[project])?,
                owner_user_id,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(api_key)
    }

    /// Creates an immediately-approved computer device + runner wake key in one atomic step (`skein login`).
    #[allow(clippy::too_many_arguments)]
    pub fn connect_computer(
        &self,
        owner_user_id: &str,
        owner_name: &str,
        computer_name: &str,
        os: &str,
        public_nkey: &str,
        device_fp: &str,
        agents: &[String],
        projects_meta: &[ComputerProjectInfo],
        master_key: &[u8; 32],
    ) -> Result<(String, String, String, String)> {
        let (api_key, key_prefix, key_hash) = generate_api_key();
        let wake_key = crate::security::generate_wake_key();
        let dev_id = format!("dev_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let fp = if device_fp.trim().is_empty() {
            sha256_hex(format!("{}|{}|{}", computer_name, public_nkey, dev_id).as_bytes())
        } else {
            device_fp.trim().to_string()
        };
        let runner_id = runner_id_for(&fp);
        let now = Utc::now().to_rfc3339();
        let proj_slugs: Vec<String> = projects_meta.iter().map(|p| p.slug.clone()).collect();
        let proj_json = serde_json::to_string(&proj_slugs)?;
        let meta_json = serde_json::to_string(projects_meta)?;
        let agents_json = serde_json::to_string(agents)?;
        let wake_key_enc = seal_text(master_key, &wake_key)?;

        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO devices (id, device_name, agent_runtime, device_fp, public_nkey,
                                      api_key_prefix, api_key_hash, api_key_enc, status, projects,
                                      wire_tier, allow_t3, owner_user_id, os, created_at, updated_at)
                 VALUES (?1, ?2, 'runner', ?3, ?4, ?5, ?6, ?7, 'approved', '[\"*\"]', 'T3', 1, ?8, ?9, ?10, ?10)",
                params![
                    dev_id,
                    computer_name.trim(),
                    fp,
                    public_nkey.trim(),
                    key_prefix,
                    key_hash,
                    api_key,
                    owner_user_id,
                    os.trim(),
                    now
                ],
            )?;
            tx.execute(
                "INSERT INTO wake_runners (runner_id, name, os, device_fp, projects_json, projects_meta_json,
                                           agents_json, transport, status, wake_key_enc, owner_user_id,
                                           last_heartbeat, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'http', 'online', ?8, ?9, ?10, ?10)
                 ON CONFLICT(runner_id) DO UPDATE SET
                   name = excluded.name,
                   os = excluded.os,
                   device_fp = excluded.device_fp,
                   projects_json = excluded.projects_json,
                   projects_meta_json = excluded.projects_meta_json,
                   agents_json = excluded.agents_json,
                   wake_key_enc = excluded.wake_key_enc,
                   owner_user_id = excluded.owner_user_id,
                   last_heartbeat = excluded.last_heartbeat",
                params![
                    runner_id,
                    computer_name.trim(),
                    os.trim(),
                    fp,
                    proj_json,
                    meta_json,
                    agents_json,
                    wake_key_enc,
                    owner_name,
                    now
                ],
            )?;
            tx.commit()?;
        }

        Ok((dev_id, runner_id, api_key, wake_key))
    }

    /// Everyone's computers, or only those of one person.
    pub fn list_computers(&self, owner_user_id: Option<&str>) -> Result<Vec<ComputerInfo>> {
        let now = Utc::now();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT d.id, d.device_name, COALESCE(NULLIF(r.os, ''), d.os, ''),
                    COALESCE(u.name, NULLIF(r.owner_user_id, ''), 'Owner'),
                    COALESCE(r.runner_id, ''),
                    r.last_heartbeat,
                    COALESCE(r.agents_json, '[]'),
                    COALESCE(r.projects_meta_json, '[]'),
                    COALESCE(r.projects_json, '[]'),
                    d.device_fp, d.projects,
                    r.runner_id IS NOT NULL AND COALESCE(r.wake_key_enc, '') = '',
                    COALESCE(r.version, '?'), d.owner_user_id
             FROM devices d
             LEFT JOIN wake_runners r ON r.device_fp = d.device_fp AND d.device_fp != ''
             LEFT JOIN users u ON u.id = d.owner_user_id
             WHERE d.status = 'approved' AND (?1 IS NULL OR d.owner_user_id = ?1)
             ORDER BY d.created_at DESC",
        )?;
        let rows = stmt.query_map(params![owner_user_id], |r| {
            let last_hb: Option<String> = r.get(5)?;
            let online = last_hb.as_deref().is_some_and(|ts| {
                chrono::DateTime::parse_from_rfc3339(ts)
                    .map(|dt| (now - dt.with_timezone(&Utc)).num_seconds() <= 60)
                    .unwrap_or(false)
            });
            let agents_s: String = r.get(6)?;
            let meta_s: String = r.get(7)?;
            let slugs_s: String = r.get(8)?;
            let agents: Vec<String> = serde_json::from_str(&agents_s).unwrap_or_default();
            let mut projects: Vec<ComputerProjectInfo> =
                serde_json::from_str(&meta_s).unwrap_or_default();
            if projects.is_empty() {
                let slugs: Vec<String> = serde_json::from_str(&slugs_s).unwrap_or_default();
                projects = slugs
                    .into_iter()
                    .map(|slug| ComputerProjectInfo { slug, can_edit: false, on: Vec::new() })
                    .collect();
            }
            Ok(ComputerInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                os: r.get(2)?,
                owner: r.get(3)?,
                runner_id: r.get(4)?,
                online,
                last_seen_at: last_hb,
                agents,
                projects,
                agent_in: r
                    .get::<_, String>(9)?
                    .starts_with(AGENT_KEY)
                    .then_some(r.get::<_, String>(10)?)
                    .and_then(|slugs| serde_json::from_str::<Vec<String>>(&slugs).ok()?.pop()),
                connect_again: r.get(11)?,
                old_version: Some(r.get::<_, String>(12)?).filter(|v| v != "?" && !crate::types::knows_who_asked(v)),
                mine: false,
                owner_id: r.get(13)?,
                start_with: Vec::new(),
                version: r.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        drop(stmt);
        drop(conn);
        for c in &mut out {
            // What is turned on is the Hub's to say, whatever the computer reported.
            let mut on = self.agents_turned_on(&c.runner_id)?;
            for p in &mut c.projects {
                p.on = on.remove(&p.slug).unwrap_or_default();
            }
            if crate::types::takes_a_model(&c.version) {
                let mut chosen = self.agent_models(&c.runner_id)?;
                let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
                c.start_with = (c.agents.iter())
                    .map(|agent| (agent, crate::models::choices(agent)))
                    .filter(|(_, (models, efforts))| !models.is_empty() || !efforts.is_empty())
                    .map(|(agent, (models, efforts))| {
                        let (model, effort) = chosen.remove(&crate::skills::canonical_runtime(agent)).unwrap_or_default();
                        StartChoice { agent: agent.clone(), models: words(models), efforts: words(efforts), model, effort }
                    })
                    .collect();
            }
        }
        Ok(out)
    }

    /// The account a computer belongs to, by the fingerprint its key carries. None: connected without an account.
    pub fn owner_of_device(&self, device_fp: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT owner_user_id FROM devices WHERE device_fp = ?1 AND device_fp != '' AND status = 'approved'
                 ORDER BY created_at DESC LIMIT 1",
                params![device_fp],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The account a worker's computer belongs to. None: it was connected without an account.
    pub fn owner_of_worker(&self, runner_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT d.owner_user_id FROM devices d JOIN wake_runners r ON r.device_fp = d.device_fp
                 WHERE r.runner_id = ?1 AND d.device_fp != '' AND d.status = 'approved'",
                params![runner_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn computer_owner(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT owner_user_id FROM devices WHERE id = ?1", params![id], |r| r.get(0))
            .optional()?)
    }

    /// The computer names its own fingerprint, so a member could send the owner's and take over
    /// that worker with everything it is sent. True when it already belongs to someone else.
    pub fn is_fingerprint_taken(&self, device_fp: &str, owner_user_id: &str) -> Result<bool> {
        let fp = device_fp.trim();
        let runner_id = runner_id_for(fp);
        Ok(!fp.is_empty()
            && self.conn.lock().unwrap().query_row(
                "SELECT EXISTS(SELECT 1 FROM devices
                               WHERE device_fp = ?1 AND status = 'approved' AND owner_user_id != ?3)
                     OR EXISTS(SELECT 1 FROM wake_runners r
                               WHERE (r.device_fp = ?1 OR r.runner_id = ?2) AND r.wake_key_enc != ''
                                 AND NOT EXISTS(SELECT 1 FROM devices d
                                                WHERE d.device_fp = r.device_fp AND d.owner_user_id = ?3))
                     -- The id is the start of the fingerprint. Another computer that begins the same would get the id of
                     -- one that was removed or never had a key for starts, and conversations and waiting starts name it.
                     OR EXISTS(SELECT 1 FROM wake_runners r
                               WHERE r.runner_id = ?2 AND r.device_fp != ?1 AND r.device_fp != '')",
                params![fp, runner_id, owner_user_id],
                |r| r.get(0),
            )?)
    }

    pub fn update_runner_projects_meta(
        &self,
        runner_id: &str,
        projects_meta: &[ComputerProjectInfo],
    ) -> Result<()> {
        if projects_meta.is_empty() {
            return Ok(());
        }
        let json = serde_json::to_string(projects_meta)?;
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE wake_runners SET projects_meta_json = ?2 WHERE runner_id = ?1",
            params![runner_id, json],
        );
        Ok(())
    }

    pub fn revoke_computer(&self, id_or_runner_id: &str) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let found: Option<(String, String)> = tx
            .query_row(
                "SELECT id, device_fp FROM devices WHERE id = ?1",
                params![id_or_runner_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((dev_id, fp)) = found else {
            return Ok(false);
        };
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE devices SET status = 'revoked', updated_at = ?2 WHERE id = ?1",
            params![dev_id, now],
        )?;
        switch_off_runner(&tx, &fp, &now)?;
        tx.commit()?;
        Ok(true)
    }

    /// After a device was revoked another way: stops its worker, unless it was connected again since.
    pub fn switch_off_runner(&self, device_fp: &str) -> Result<()> {
        switch_off_runner(&self.conn.lock().unwrap(), device_fp, &Utc::now().to_rfc3339())
    }

    // ---------- 64 GB Storage Summary & Overflow Purge (Section 10.12) ----------

    pub fn storage_summary(&self, max_bytes: u64) -> Result<StorageSummary> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project,
                    COALESCE(SUM(CASE WHEN kind = 'file' THEN stored_bytes ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN kind = 'overflow' THEN stored_bytes ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN kind = 'file' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN kind = 'overflow' THEN 1 ELSE 0 END), 0)
             FROM scratch_objects
             GROUP BY project
             ORDER BY project",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ProjectStorageSummary {
                slug: r.get(0)?,
                file_bytes: r.get::<_, i64>(1)?.max(0) as u64,
                overflow_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                file_count: r.get::<_, i64>(3)?.max(0) as u64,
                overflow_count: r.get::<_, i64>(4)?.max(0) as u64,
            })
        })?;
        let mut projects = Vec::new();
        let mut file_bytes = 0u64;
        let mut overflow_bytes = 0u64;
        for r in rows {
            let p = r?;
            file_bytes = file_bytes.saturating_add(p.file_bytes);
            overflow_bytes = overflow_bytes.saturating_add(p.overflow_bytes);
            projects.push(p);
        }
        Ok(StorageSummary {
            max_bytes,
            used_bytes: file_bytes.saturating_add(overflow_bytes),
            file_bytes,
            overflow_bytes,
            projects,
        })
    }

    /// Deletes all `kind = 'overflow'` rows and returns them so the Hub removes their files from disk/R2.
    /// Durable `kind = 'file'` working files are NEVER touched!
    pub fn purge_all_overflow_scratch(&self) -> Result<Vec<ScratchObject>> {
        let all = self.list_scratch(None)?;
        let mut removed = Vec::new();
        let conn = self.conn.lock().unwrap();
        for obj in all {
            if obj.kind == "overflow" && !obj.pinned {
                let n = conn.execute(
                    "DELETE FROM scratch_objects WHERE handle = ?1 AND kind = 'overflow'",
                    params![obj.handle],
                )?;
                if n > 0 {
                    removed.push(obj);
                }
            }
        }
        Ok(removed)
    }

    // ---------- Readable Export Helpers ----------

    pub fn list_project_slugs(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT slug FROM projects ORDER BY slug")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn export_project_metadata(&self, project: &str) -> Result<Value> {
        let settings = self.get_project_settings(project)?;
        let tasks = self.list_tasks(project, None, None, None)?;
        let plans = self.list_plans(project, None)?;
        let skills = self.list_skills(project, None, None)?;
        let files = self.list_scratch(Some(project))?;
        Ok(json!({
            "project": project,
            "settings": settings,
            "tasks": tasks,
            "plans": plans,
            "skills": skills,
            "files": files
        }))
    }

    // ---------- Phase 3: Pre-Edit File-Overlap Detection ----------

    /// Scans recent observations (`files_modified`) and recent `git_snapshots` for a project to warn
    /// before an agent edits a file another teammate or agent recently touched (especially if unpushed).
    pub fn find_file_overlaps(
        &self,
        project: &str,
        target_files: &[String],
        since_mins: u64,
        exclude_agent: Option<&str>,
    ) -> Result<Vec<FileOverlapWarning>> {
        let now = Utc::now().timestamp();
        let cutoff = now - (since_mins.clamp(1, 24 * 60) as i64) * 60;
        let norm_targets: Vec<String> = target_files
            .iter()
            .map(|f| normalize_rel_path(f))
            .filter(|f| !f.is_empty())
            .collect();
        let excl = exclude_agent
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();

        // Map agent_name -> (branch, unpushed) from latest git snapshots
        let git_ov = self.get_git_overview(project).ok();
        let ws_map: std::collections::HashMap<String, (String, bool)> = git_ov
            .map(|g| {
                g.workstations
                    .into_iter()
                    .map(|w| {
                        (
                            w.agent_name.to_ascii_lowercase(),
                            (w.current_branch, w.dirty_total > 0 || w.ahead > 0),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT o.agent_name, COALESCE(s.agent_id, ''), COALESCE(s.computer, ''),
                    o.files_modified, o.created_at_epoch
             FROM observations o
             LEFT JOIN sessions s ON s.memory_session_id = o.memory_session_id
             WHERE o.project = ?1
               AND o.created_at_epoch >= ?2
               AND o.files_modified != '[]'
               AND o.files_modified != ''
             ORDER BY o.created_at_epoch DESC
             LIMIT 250",
        )?;
        let rows = stmt.query_map(params![project, cutoff], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;

        let mut best: std::collections::BTreeMap<(String, String), FileOverlapWarning> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (agent_name, agent_id, computer, files_json, ts) = row?;
            let aid_eff = if agent_id.trim().is_empty() {
                agent_name.clone()
            } else {
                agent_id.clone()
            };
            if !excl.is_empty()
                && (aid_eff.eq_ignore_ascii_case(&excl) || agent_name.eq_ignore_ascii_case(&excl))
            {
                continue;
            }
            let files: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
            for raw_f in files {
                let norm_f = normalize_rel_path(&raw_f);
                if norm_f.is_empty() {
                    continue;
                }
                if !norm_targets.is_empty()
                    && !norm_targets
                        .iter()
                        .any(|t| paths_overlap(t, &norm_f))
                {
                    continue;
                }
                let mins_ago = ((now - ts).max(0) / 60) as u64;
                let (branch, unpushed) = ws_map
                    .get(&agent_name.to_ascii_lowercase())
                    .or_else(|| ws_map.get(&aid_eff.to_ascii_lowercase()))
                    .cloned()
                    .unwrap_or_else(|| (String::new(), true));
                let when = if mins_ago == 0 {
                    "just now".to_string()
                } else {
                    format!("{mins_ago}m ago")
                };
                let push_note = if unpushed {
                    if branch.is_empty() {
                        " and hasn't pushed yet".to_string()
                    } else {
                        format!(" on `{branch}` (unpushed)")
                    }
                } else if !branch.is_empty() {
                    format!(" on `{branch}`")
                } else {
                    String::new()
                };
                let who = if !computer.is_empty() {
                    format!("{agent_name} ({computer})")
                } else {
                    agent_name.clone()
                };
                let warning = format!("{who} changed `{norm_f}` {when}{push_note}.");
                let key = (norm_f.clone(), aid_eff.to_ascii_lowercase());
                best.entry(key).or_insert(FileOverlapWarning {
                    file: norm_f,
                    agent_name: agent_name.clone(),
                    agent_id: aid_eff.clone(),
                    computer: computer.clone(),
                    last_touched_at: chrono::DateTime::<Utc>::from_timestamp(ts, 0)
                        .map(|d| d.to_rfc3339())
                        .unwrap_or_default(),
                    mins_ago,
                    branch,
                    unpushed,
                    warning,
                });
            }
        }
        let mut out: Vec<FileOverlapWarning> = best.into_values().collect();
        out.sort_by_key(|w| w.mins_ago);
        Ok(out)
    }

    // ---------- Phase 3: Streamer-Safe & Delayed Read-Only Viewer Mode ----------

    pub fn get_project_viewer(&self, project: &str) -> Result<ProjectViewerConfig> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT project, enabled, delay_secs, show_work, show_files, streamer_safe_mode, token_prefix, updated_at, started_at
                 FROM project_viewers WHERE project = ?1",
                params![project],
                |r| {
                    Ok(ProjectViewerConfig {
                        project: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                        delay_secs: r.get::<_, i64>(2)?.clamp(0, 300) as u64,
                        show_work: r.get::<_, i64>(3)? != 0,
                        show_files: r.get::<_, i64>(4)? != 0,
                        streamer_safe_mode: r.get::<_, i64>(5)? != 0,
                        token_prefix: r.get(6)?,
                        watch_url: None,
                        token: None,
                        updated_at: r.get(7)?,
                        started_at: r.get(8)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or(ProjectViewerConfig {
            project: project.to_string(),
            enabled: false,
            delay_secs: 45,
            show_work: false,
            show_files: false,
            streamer_safe_mode: false,
            token_prefix: String::new(),
            watch_url: None,
            token: None,
            started_at: String::new(),
            updated_at: String::new(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_project_viewer(
        &self,
        project: &str,
        enabled: Option<bool>,
        delay_secs: Option<u64>,
        show_work: Option<bool>,
        show_files: Option<bool>,
        streamer_safe_mode: Option<bool>,
        rotate_token: bool,
        start_over: bool,
    ) -> Result<ProjectViewerConfig> {
        let prev = self.get_project_viewer(project)?;
        let next_enabled = enabled.unwrap_or(prev.enabled);
        let next_delay = delay_secs.unwrap_or(prev.delay_secs).min(300);
        let next_work = show_work.unwrap_or(prev.show_work);
        let next_files = show_files.unwrap_or(prev.show_files);
        let next_safe = streamer_safe_mode.unwrap_or(prev.streamer_safe_mode);
        let now = Utc::now().to_rfc3339();
        let switched_on = next_enabled && !prev.enabled;
        let started_at = if switched_on || start_over { now.clone() } else { prev.started_at };

        let existing_hash: String = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT token_hash FROM project_viewers WHERE project = ?1",
                params![project],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default()
        };

        let needs_new_tok = rotate_token || (next_enabled && existing_hash.is_empty());
        let (raw_token, prefix, hash) = if needs_new_tok {
            let (t, p, h) = crate::crypto::generate_watch_token();
            (Some(t), p, h)
        } else {
            (None, prev.token_prefix, existing_hash)
        };

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO project_viewers (project, enabled, delay_secs, show_work, show_files, streamer_safe_mode, token_prefix, token_hash, updated_at, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(project) DO UPDATE SET
               enabled = excluded.enabled,
               delay_secs = excluded.delay_secs,
               show_work = excluded.show_work,
               show_files = excluded.show_files,
               streamer_safe_mode = excluded.streamer_safe_mode,
               token_prefix = excluded.token_prefix,
               token_hash = excluded.token_hash,
               updated_at = excluded.updated_at,
               started_at = excluded.started_at",
            params![
                project,
                if next_enabled { 1 } else { 0 },
                next_delay as i64,
                if next_work { 1 } else { 0 },
                if next_files { 1 } else { 0 },
                if next_safe { 1 } else { 0 },
                prefix,
                hash,
                now,
                started_at
            ],
        )?;
        Ok(ProjectViewerConfig {
            project: project.to_string(),
            enabled: next_enabled,
            delay_secs: next_delay,
            show_work: next_work,
            show_files: next_files,
            streamer_safe_mode: next_safe,
            token_prefix: prefix,
            watch_url: None,
            token: raw_token,
            started_at,
            updated_at: now,
        })
    }

    pub fn authenticate_watch_token(&self, raw_token: &str) -> Result<Option<ProjectViewerConfig>> {
        let trimmed = raw_token.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let hash = sha256_hex(trimmed.as_bytes());
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT project, enabled, delay_secs, show_work, show_files, streamer_safe_mode, token_prefix, updated_at, started_at
             FROM project_viewers
             WHERE token_hash = ?1 AND enabled = 1",
            params![hash],
            |r| {
                Ok(ProjectViewerConfig {
                    project: r.get(0)?,
                    enabled: r.get::<_, i64>(1)? != 0,
                    delay_secs: r.get::<_, i64>(2)?.clamp(0, 300) as u64,
                    show_work: r.get::<_, i64>(3)? != 0,
                    show_files: r.get::<_, i64>(4)? != 0,
                    streamer_safe_mode: r.get::<_, i64>(5)? != 0,
                    token_prefix: r.get(6)?,
                    watch_url: None,
                    token: None,
                    updated_at: r.get(7)?,
                    started_at: r.get(8)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }
}

fn normalize_rel_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn paths_overlap(a: &str, b: &str) -> bool {
    let al = a.to_ascii_lowercase();
    let bl = b.to_ascii_lowercase();
    if al == bl {
        return true;
    }
    // Match repo-relative suffix cleanly (e.g. `src/player.gd` vs `/Users/.../game/src/player.gd`).
    // Two relative paths are different files: `README.md` is not `docs/README.md`.
    let full = |p: &str| p.starts_with('/') || p.as_bytes().get(1) == Some(&b':');
    (full(&al) && al.ends_with(&format!("/{bl}"))) || (full(&bl) && bl.ends_with(&format!("/{al}")))
}

fn runner_id_for(device_fp: &str) -> String {
    format!("runner-{}", device_fp.chars().take(10).collect::<String>())
}

/// Two people with the same name could write in each other's name, so names are unique ignoring case.
fn ensure_name_free(conn: &rusqlite::Connection, name: &str, own_id: &str) -> Result<()> {
    let wanted = name.trim().to_lowercase();
    let mut stmt = conn.prepare("SELECT name FROM users WHERE disabled_at IS NULL AND id != ?1")?;
    let taken = stmt
        .query_map(params![own_id], |r| r.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .any(|n| n.trim().to_lowercase() == wanted);
    if taken || wanted == "backup" {
        bail!("ERR:NAME_TAKEN: that name is already in use on this Skein");
    }
    Ok(())
}

/// A removed computer gets nothing more, and what waited for it does not wait forever.
fn switch_off_runner(conn: &rusqlite::Connection, device_fp: &str, now: &str) -> Result<()> {
    if device_fp.trim().is_empty() {
        return Ok(());
    }
    // Connected twice, the older entry can be tidied away: the worker belongs to the newest one.
    let newest: Option<String> = conn
        .query_row(
            "SELECT status FROM devices WHERE device_fp = ?1 AND status != 'pending'
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![device_fp],
            |r| r.get(0),
        )
        .optional()?;
    if newest.as_deref() == Some("approved") {
        return Ok(());
    }
    // Connected again later, it starts with every agent off.
    conn.execute(
        "DELETE FROM agent_models WHERE runner_id IN (SELECT runner_id FROM wake_runners WHERE device_fp = ?1)",
        [device_fp],
    )?;
    conn.execute(
        "DELETE FROM agent_switches WHERE runner_id IN (SELECT runner_id FROM wake_runners WHERE device_fp = ?1)",
        params![device_fp],
    )?;
    conn.execute(
        "UPDATE wake_requests SET status = 'failed', updated_at = ?2,
                result_note = 'The computer was removed from Skein before the agent finished'
         WHERE status IN ('asking', 'queued', 'dispatched', 'running')
           AND runner_id IN (SELECT runner_id FROM wake_runners WHERE device_fp = ?1)",
        params![device_fp, now],
    )?;
    conn.execute(
        "UPDATE wake_runners SET wake_key_enc = '', status = 'offline' WHERE device_fp = ?1",
        params![device_fp],
    )?;
    Ok(())
}

/// Whether `invite` grants any right that `member` does not have.
fn scopes_exceed(invite: &InviteScopes, member: &InviteScopes) -> bool {
    let InviteScopes {
        can_read_board,
        can_post_board,
        can_claim_tasks,
        can_use_scratch,
        can_view_skills,
        can_view_git,
        can_read_plans,
        can_read_memory,
        can_wake_runners,
    } = *invite;
    (can_read_board && !member.can_read_board)
        || (can_post_board && !member.can_post_board)
        || (can_claim_tasks && !member.can_claim_tasks)
        || (can_use_scratch && !member.can_use_scratch)
        || (can_view_skills && !member.can_view_skills)
        || (can_view_git && !member.can_view_git)
        || (can_read_plans && !member.can_read_plans)
        || (can_read_memory && !member.can_read_memory)
        || (can_wake_runners && !member.can_wake_runners)
}

/// Whether `a` and `b` grant the exact same set of rights.
fn scopes_equal(a: &InviteScopes, b: &InviteScopes) -> bool {
    !scopes_exceed(a, b) && !scopes_exceed(b, a)
}

/// Ends every invite this person joined with when they are no longer in that project
/// or when the link grants any right in that project that the person no longer has.
fn revoke_left_over_invites(conn: &rusqlite::Connection, user_id: &str, now: &str) -> Result<()> {
    let rows: Vec<(String, String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT i.id, i.scopes_json, m.scopes_json
             FROM project_invites i
             JOIN invite_uses u ON u.invite_id = i.id
             LEFT JOIN project_members m ON m.project = i.project AND m.user_id = u.user_id
             WHERE u.user_id = ?1 AND i.revoked_at IS NULL",
        )?;
        let out = stmt
            .query_map(params![user_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        out
    };
    for (invite_id, inv_json, mem_json) in rows {
        let should_revoke = match mem_json {
            None => true,
            Some(ms) => match (
                serde_json::from_str::<InviteScopes>(&inv_json),
                serde_json::from_str::<InviteScopes>(&ms),
            ) {
                (Ok(inv_scopes), Ok(mem_scopes)) => scopes_exceed(&inv_scopes, &mem_scopes),
                _ => true,
            },
        };
        if should_revoke {
            conn.execute(
                "UPDATE project_invites SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![invite_id, now],
            )?;
        }
    }
    Ok(())
}

/// Runs when opening a database so accounts whose rights were reduced before this update
/// also lose access via their older, broader invite links.
fn revoke_all_left_over_invites(conn: &rusqlite::Connection, now: &str) -> Result<()> {
    let users: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT u.user_id
             FROM invite_uses u
             JOIN project_invites i ON i.id = u.invite_id
             LEFT JOIN users usr ON usr.id = u.user_id
             WHERE i.revoked_at IS NULL
               AND (usr.id IS NULL OR usr.disabled_at IS NOT NULL OR usr.role = 'member')",
        )?;
        let out = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        out
    };
    for uid in users {
        revoke_left_over_invites(conn, &uid, now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{hash_password, verify_password};

    #[test]
    fn the_same_file_on_two_computers_overlaps() {
        assert!(paths_overlap("src/player.gd", "/home/b/game/src/player.gd"));
        assert!(paths_overlap("c:/game/src/player.gd", "src/player.gd"));
        assert!(!paths_overlap("README.md", "docs/README.md"));
    }

    #[test]
    fn an_open_tab_does_not_write_all_the_time() {
        let db = SkeinDb::open_in_memory().unwrap();
        let hash = hash_password("a password").unwrap();
        let owner = db.create_owner_and_backup_users("Alex", &hash, &hash).unwrap();
        let (_, token) = db.create_web_session(&owner.id, "Browser", "127.0.0.1").unwrap();
        let writes = || db.conn.lock().unwrap().query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0)).unwrap();
        let seen = || db.conn.lock().unwrap().query_row("SELECT last_seen_at FROM web_sessions", [], |r| r.get::<_, String>(0)).unwrap();
        let ago = |minutes| {
            let then = (Utc::now() - Duration::minutes(minutes)).to_rfc3339();
            db.conn.lock().unwrap().execute("UPDATE web_sessions SET last_seen_at = ?1", [&then]).unwrap();
            then
        };

        let before = writes();
        for _ in 0..20 {
            assert!(db.authenticate_web_session(&token).unwrap().is_some());
        }
        assert_eq!(writes(), before);

        let then = ago(SEEN_EVERY_MINUTES + 1);
        assert!(db.authenticate_web_session(&token).unwrap().is_some());
        assert!(seen() > then, "still noticed after a while");

        // Whoever stays away for too long is still signed out.
        ago((SESSION_IDLE_DAYS * 24 + 1) * 60);
        assert!(db.authenticate_web_session(&token).unwrap().is_none());
    }

    #[test]
    fn phase2_users_sessions_identities_and_computer_codes_work() {
        let db = SkeinDb::open_in_memory().unwrap();
        assert!(!db.has_owner_user().unwrap());

        let pw_h = hash_password("super-secret-owner-pw").unwrap();
        let bk_h = hash_password("backup-admin-secret-pw").unwrap();
        let owner = db
            .create_owner_and_backup_users("Paul", &pw_h, &bk_h)
            .unwrap();
        assert_eq!(owner.role, "owner");
        assert!(db.has_owner_user().unwrap());
        assert!(db.create_owner_and_backup_users("Second", &pw_h, &bk_h).is_err());

        // Session create -> auth -> revoke
        let (sid, tok) = db.create_web_session(&owner.id, "Safari macOS", "127.0.0.1").unwrap();
        let (authed, authed_sid) = db.authenticate_web_session(&tok).unwrap().unwrap();
        assert_eq!(authed.id, owner.id);
        assert_eq!(authed_sid, sid);
        assert!(db.revoke_web_session(&sid).unwrap());
        assert!(db.authenticate_web_session(&tok).unwrap().is_none());

        // Identity link + last sign-in guard
        let member = db.create_member_user("Alex", "").unwrap();
        db.link_user_identity(&member.id, "github", "991234", "alexdev").unwrap();
        assert_eq!(
            db.find_user_by_identity("github", "991234").unwrap().unwrap().id,
            member.id
        );
        // Member has no password and only 1 identity -> ERR:LAST_SIGN_IN!
        assert_eq!(
            db.unlink_user_identity(&member.id, "github").unwrap(),
            Err("ERR:LAST_SIGN_IN")
        );
        // Once member sets password, unlinking succeeds
        let mpw = hash_password("alex-password-1234").unwrap();
        assert!(verify_password("alex-password-1234", &mpw));
        db.update_user_password(&member.id, &mpw).unwrap();
        assert_eq!(db.unlink_user_identity(&member.id, "github").unwrap(), Ok(true));

        // Computer code single-use + connect + revoke
        let (code, _) = db.create_computer_code(&owner.id, 600, "").unwrap();
        assert_eq!(db.consume_computer_code(&code, "garden").unwrap(), Err("ERR:CODE_INVALID"));
        assert_eq!(db.consume_computer_code(&code, "").unwrap(), Ok(owner.id.clone()));
        assert_eq!(db.consume_computer_code(&code, "").unwrap(), Err("ERR:CODE_EXPIRED"));

        let master = crate::crypto::generate_dek();
        let (dev_id, runner_id, api_key, wake_key) = db
            .connect_computer(
                &owner.id,
                &owner.name,
                "MacBook Pro",
                "macos",
                "UABC123",
                "fp_macbook_1",
                &["claude".into(), "gemini".into()],
                &[ComputerProjectInfo {
                    slug: "default".into(),
                    can_edit: false, on: Vec::new(),
                }],
                &master,
            )
            .unwrap();
        assert!(api_key.starts_with("skn_"));
        assert!(wake_key.starts_with("skn_wk_"));
        assert!(runner_id.starts_with("runner-"));
        let comps = db.list_computers(None).unwrap();
        assert_eq!(comps.len(), 1);
        assert_eq!(comps[0].name, "MacBook Pro");
        assert!(!comps[0].projects[0].can_edit);
        assert!(db.revoke_computer(&dev_id).unwrap());
        assert!(db.list_computers(None).unwrap().is_empty());
    }
}
