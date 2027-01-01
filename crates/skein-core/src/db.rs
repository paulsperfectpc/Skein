use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use crate::config::WireTier;
use crate::guardrails::{count_tokens, parse_markdown_sections, preview_words};
use crate::security::{generate_api_key, sha256_hex};
use crate::types::*;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("revision conflict: current revision is {0}")]
    RevisionConflict(u64),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("project deleted: {0}")]
    ProjectDeleted(String),
    #[error("last project: {0}")]
    LastProject(String),
    #[error("agent running: {0}")]
    AgentRunning(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

#[derive(Debug, Clone)]
pub struct DeletedProjectSummary {
    pub slug: String,
    pub name: String,
    pub files: Vec<ScratchObject>,
    pub rows_deleted: BTreeMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct PendingDelete {
    pub id: i64,
    pub kind: String,
    pub target: String,
    pub scope: String,
    pub created_at: String,
}

pub struct SkeinDb {
    pub(crate) conn: Mutex<Connection>,
}

impl SkeinDb {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening sqlite db {}", path.display()))?;
        let db = Self::init_conn(conn)?;
        crate::auth::enforce_owner_only_perms(path);
        let s = path.display().to_string();
        crate::auth::enforce_owner_only_perms(Path::new(&format!("{s}-wal")));
        crate::auth::enforce_owner_only_perms(Path::new(&format!("{s}-shm")));
        Ok(db)
    }

    /// Opens (or safely migrates from plaintext into) a full-database SQLCipher-encrypted SQLite file.
    /// - Fresh file: creates SQLCipher AES-256-CBC + HMAC-SHA512 encrypted DB (`0600`).
    /// - Existing plaintext SQLite file: copies & converts via `sqlcipher_export`, verifies row counts across
    ///   all tables, atomically swaps into place, and preserves `<path>.plaintext.bak` (`0600`) until deleted.
    /// - Existing encrypted file: refuses to start if `master_key` cannot decrypt it!
    pub fn open_encrypted(path: &Path, master_key: &[u8; 32]) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let key_hex = crate::crypto::derive_sqlcipher_key_hex(master_key);
        let pragma_key = format!("PRAGMA key = \"x'{key_hex}'\";");

        let file_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if file_len > 0 && is_plaintext_sqlite_file(path) {
            migrate_plaintext_file_to_sqlcipher(path, &key_hex)?;
        }

        let conn = Connection::open(path)
            .with_context(|| format!("opening encrypted sqlite db {}", path.display()))?;
        conn.execute_batch(&pragma_key)
            .context("applying SQLCipher key pragma")?;

        // Verify SQLCipher compiled in and key unlocks the file (refuses wrong key immediately!)
        let cipher_ver: String = conn
            .query_row("PRAGMA cipher_version;", [], |r| r.get(0))
            .context("SQLCipher cipher_version unavailable")?;
        if cipher_ver.trim().is_empty() {
            anyhow::bail!("SQLCipher is not active in this build");
        }
        let _: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get(0))
            .map_err(|e| {
                anyhow!(
                    "failed to unlock encrypted database {} (wrong master key or corrupted file): {e}",
                    path.display()
                )
            })?;

        let db = Self::init_conn(conn)?;
        crate::auth::enforce_owner_only_perms(path);
        let s = path.display().to_string();
        crate::auth::enforce_owner_only_perms(Path::new(&format!("{s}-wal")));
        crate::auth::enforce_owner_only_perms(Path::new(&format!("{s}-shm")));
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;

        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
                slug TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                default_sprint TEXT NOT NULL DEFAULT 's1',
                wire_tier TEXT NOT NULL DEFAULT 'T1',
                repo_fingerprint TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS deleted_projects (
                slug TEXT PRIMARY KEY,
                deleted_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pending_deletes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                target TEXT NOT NULL,
                scope TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                UNIQUE(kind, target)
            );

            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project TEXT NOT NULL,
                sprint TEXT NOT NULL DEFAULT 's1',
                sender TEXT NOT NULL,
                sender_agent_id TEXT NOT NULL DEFAULT '',
                sender_type TEXT NOT NULL DEFAULT 'agent',
                recipient TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'handoff',
                tag TEXT NOT NULL DEFAULT '',
                task_id TEXT,
                tier TEXT NOT NULL DEFAULT 'T1',
                text TEXT NOT NULL,
                audience TEXT NOT NULL DEFAULT 'chat',
                attachments_json TEXT NOT NULL DEFAULT '[]',
                wake_id TEXT,
                conversation_id TEXT,
                spilled_handle TEXT,
                tokens_actual INTEGER NOT NULL DEFAULT 0,
                tokens_saved INTEGER NOT NULL DEFAULT 0,
                reply_to INTEGER,
                request_id TEXT UNIQUE,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_proj_id ON messages(project, sprint, id);

            CREATE TABLE IF NOT EXISTS tasks (
                project TEXT NOT NULL,
                sprint TEXT NOT NULL DEFAULT 's1',
                id TEXT NOT NULL,
                owner TEXT NOT NULL,
                branch TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                sha TEXT NOT NULL DEFAULT '',
                note TEXT NOT NULL DEFAULT '',
                depends_on TEXT NOT NULL DEFAULT '[]',
                scratch_refs TEXT NOT NULL DEFAULT '[]',
                sort_order INTEGER NOT NULL DEFAULT 0,
                revision INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (project, sprint, id)
            );

            CREATE TABLE IF NOT EXISTS scratch_objects (
                handle TEXT PRIMARY KEY,
                project TEXT NOT NULL,
                filename TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                raw_bytes INTEGER NOT NULL,
                stored_bytes INTEGER NOT NULL,
                task_id TEXT,
                uploader TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'file',
                pinned INTEGER NOT NULL DEFAULT 0,
                ttl_secs INTEGER NOT NULL,
                expires_at_epoch INTEGER NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_scratch_proj ON scratch_objects(project, created_at);

            CREATE TABLE IF NOT EXISTS plans (
                id TEXT PRIMARY KEY,
                project TEXT NOT NULL,
                sprint TEXT NOT NULL,
                version INTEGER NOT NULL,
                title TEXT NOT NULL,
                format TEXT NOT NULL,
                sha256 TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                content TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_plans_proj ON plans(project, sprint, version);

            CREATE TABLE IF NOT EXISTS plan_sections (
                plan_id TEXT NOT NULL,
                idx INTEGER NOT NULL,
                slug TEXT NOT NULL,
                level INTEGER NOT NULL,
                heading TEXT NOT NULL,
                est_tokens INTEGER NOT NULL,
                content TEXT NOT NULL,
                PRIMARY KEY (plan_id, slug)
            );

            -- Exact 4-table claude-mem-faithful schema (agent-agnostic)
            CREATE TABLE IF NOT EXISTS sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_session_id TEXT UNIQUE NOT NULL,
                memory_session_id TEXT UNIQUE NOT NULL,
                project TEXT NOT NULL,
                agent_runtime TEXT NOT NULL,
                agent_name TEXT NOT NULL,
                agent_id TEXT NOT NULL DEFAULT '',
                computer TEXT NOT NULL DEFAULT '',
                device_fp TEXT NOT NULL DEFAULT '',
                initial_prompt TEXT,
                started_at_epoch INTEGER NOT NULL,
                ended_at_epoch INTEGER,
                status TEXT NOT NULL DEFAULT 'active',
                prompt_counter INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS user_prompts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_session_id TEXT NOT NULL,
                project TEXT NOT NULL,
                prompt_number INTEGER NOT NULL,
                prompt_text TEXT NOT NULL,
                created_at_epoch INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_prompts_proj ON user_prompts(project, created_at_epoch);
            CREATE INDEX IF NOT EXISTS idx_prompts_session ON user_prompts(content_session_id, prompt_number);

            CREATE TABLE IF NOT EXISTS observations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                memory_session_id TEXT NOT NULL,
                project TEXT NOT NULL,
                agent_name TEXT NOT NULL,
                type TEXT NOT NULL,
                title TEXT NOT NULL,
                subtitle TEXT,
                facts TEXT NOT NULL DEFAULT '[]',
                narrative TEXT NOT NULL DEFAULT '',
                concepts TEXT NOT NULL DEFAULT '[]',
                files_read TEXT NOT NULL DEFAULT '[]',
                files_modified TEXT NOT NULL DEFAULT '[]',
                prompt_number INTEGER,
                discovery_tokens INTEGER NOT NULL DEFAULT 0,
                created_at_epoch INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_obs_proj ON observations(project, created_at_epoch);
            CREATE INDEX IF NOT EXISTS idx_obs_session ON observations(memory_session_id, title);

            CREATE TABLE IF NOT EXISTS session_summaries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                memory_session_id TEXT UNIQUE NOT NULL,
                project TEXT NOT NULL,
                request TEXT NOT NULL DEFAULT '',
                investigated TEXT NOT NULL DEFAULT '',
                learned TEXT NOT NULL DEFAULT '',
                completed TEXT NOT NULL DEFAULT '',
                next_steps TEXT NOT NULL DEFAULT '',
                created_at_epoch INTEGER NOT NULL
            );

            -- Written by older versions and never read. observation_vectors is filled again from the notes.
            DROP TABLE IF EXISTS observation_embeddings;
            CREATE TABLE IF NOT EXISTS observation_vectors (
                observation_id INTEGER PRIMARY KEY,
                project TEXT NOT NULL,
                model TEXT NOT NULL,
                vector BLOB NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_vectors_project ON observation_vectors(project, model);

            CREATE TABLE IF NOT EXISTS memory_jobs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project TEXT NOT NULL,
                session_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS memory_events (
                event_id TEXT PRIMARY KEY,
                seen_at_epoch INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS observations_fts USING fts5(
                title, subtitle, facts, narrative, concepts,
                content='observations', content_rowid='id'
            );
            CREATE TRIGGER IF NOT EXISTS obs_ai AFTER INSERT ON observations BEGIN
                INSERT INTO observations_fts(rowid, title, subtitle, facts, narrative, concepts)
                VALUES (new.id, new.title, coalesce(new.subtitle,''), new.facts, new.narrative, new.concepts);
            END;
            DROP TRIGGER IF EXISTS obs_au;
            CREATE TRIGGER obs_au AFTER UPDATE ON observations BEGIN
                INSERT INTO observations_fts(observations_fts, rowid, title, subtitle, facts, narrative, concepts)
                VALUES ('delete', old.id, old.title, coalesce(old.subtitle,''), old.facts, old.narrative, old.concepts);
                INSERT INTO observations_fts(rowid, title, subtitle, facts, narrative, concepts)
                VALUES (new.id, new.title, coalesce(new.subtitle,''), new.facts, new.narrative, new.concepts);
            END;
            DROP TRIGGER IF EXISTS obs_ad;
            CREATE TRIGGER obs_ad AFTER DELETE ON observations BEGIN
                INSERT INTO observations_fts(observations_fts, rowid, title, subtitle, facts, narrative, concepts)
                VALUES ('delete', old.id, old.title, coalesce(old.subtitle,''), old.facts, old.narrative, old.concepts);
            END;

            CREATE VIRTUAL TABLE IF NOT EXISTS user_prompts_fts USING fts5(
                prompt_text,
                content='user_prompts', content_rowid='id'
            );
            CREATE TRIGGER IF NOT EXISTS prompts_ai AFTER INSERT ON user_prompts BEGIN
                INSERT INTO user_prompts_fts(rowid, prompt_text) VALUES (new.id, new.prompt_text);
            END;
            DROP TRIGGER IF EXISTS prompts_au;
            CREATE TRIGGER prompts_au AFTER UPDATE ON user_prompts BEGIN
                INSERT INTO user_prompts_fts(user_prompts_fts, rowid, prompt_text)
                VALUES ('delete', old.id, old.prompt_text);
                INSERT INTO user_prompts_fts(rowid, prompt_text) VALUES (new.id, new.prompt_text);
            END;
            DROP TRIGGER IF EXISTS prompts_ad;
            CREATE TRIGGER prompts_ad AFTER DELETE ON user_prompts BEGIN
                INSERT INTO user_prompts_fts(user_prompts_fts, rowid, prompt_text)
                VALUES ('delete', old.id, old.prompt_text);
            END;

            CREATE VIRTUAL TABLE IF NOT EXISTS session_summaries_fts USING fts5(
                request, investigated, learned, completed, next_steps,
                content='session_summaries', content_rowid='id'
            );
            CREATE TRIGGER IF NOT EXISTS summaries_ai AFTER INSERT ON session_summaries BEGIN
                INSERT INTO session_summaries_fts(rowid, request, investigated, learned, completed, next_steps)
                VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps);
            END;
            DROP TRIGGER IF EXISTS summaries_au;
            CREATE TRIGGER summaries_au AFTER UPDATE ON session_summaries BEGIN
                INSERT INTO session_summaries_fts(session_summaries_fts, rowid, request, investigated, learned, completed, next_steps)
                VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps);
                INSERT INTO session_summaries_fts(rowid, request, investigated, learned, completed, next_steps)
                VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps);
            END;
            DROP TRIGGER IF EXISTS summaries_ad;
            CREATE TRIGGER summaries_ad AFTER DELETE ON session_summaries BEGIN
                INSERT INTO session_summaries_fts(session_summaries_fts, rowid, request, investigated, learned, completed, next_steps)
                VALUES ('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps);
            END;

            -- Metrics & savings accounting
            CREATE TABLE IF NOT EXISTS savings_counters (
                project TEXT PRIMARY KEY,
                tokens_actual INTEGER NOT NULL DEFAULT 0,
                tokens_baseline INTEGER NOT NULL DEFAULT 0,
                wire_compression INTEGER NOT NULL DEFAULT 0,
                snapshot_sync INTEGER NOT NULL DEFAULT 0,
                byom_memory_offload INTEGER NOT NULL DEFAULT 0,
                scratch_offload INTEGER NOT NULL DEFAULT 0,
                polls_avoided INTEGER NOT NULL DEFAULT 0,
                primary_quota_mem_tokens INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS agent_savings (
                project TEXT NOT NULL,
                agent_name TEXT NOT NULL,
                tokens_actual INTEGER NOT NULL DEFAULT 0,
                tokens_saved INTEGER NOT NULL DEFAULT 0,
                messages INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (project, agent_name)
            );

            -- Phase-5 Devices allowlist & append-only audit log
            CREATE TABLE IF NOT EXISTS devices (
                id TEXT PRIMARY KEY,
                device_name TEXT NOT NULL,
                agent_runtime TEXT NOT NULL,
                device_fp TEXT NOT NULL,
                public_nkey TEXT NOT NULL DEFAULT '',
                api_key_prefix TEXT NOT NULL DEFAULT '',
                api_key_hash TEXT NOT NULL DEFAULT '',
                api_key_enc TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending',
                projects TEXT NOT NULL DEFAULT '["*"]',
                wire_tier TEXT NOT NULL DEFAULT 'T1',
                allow_t3 INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS audit_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_utc TEXT NOT NULL,
                user_id TEXT NOT NULL,
                agent_name TEXT NOT NULL,
                agent_runtime TEXT NOT NULL,
                device_fp TEXT NOT NULL,
                key_fp TEXT NOT NULL,
                source_ip TEXT NOT NULL,
                transport TEXT NOT NULL,
                action TEXT NOT NULL,
                project TEXT NOT NULL,
                payload_sha256 TEXT NOT NULL,
                bytes INTEGER NOT NULL,
                tokens INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_audit_proj ON audit_events(project, id DESC);
            "#,
        )?;

        // Idempotent v3 Phase 1b column migrations for existing databases.
        let added_msg_audience = conn
            .execute("ALTER TABLE messages ADD COLUMN audience TEXT NOT NULL DEFAULT 'chat'", [])
            .is_ok();
        let _ = conn.execute(
            "ALTER TABLE messages ADD COLUMN sender_agent_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE messages ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]'",
            [],
        );
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN wake_id TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN conversation_id TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN made_json TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN owner_key TEXT NOT NULL DEFAULT ''", []);
        if added_msg_audience {
            let _ = conn.execute(
                "UPDATE messages SET audience = 'internal'
                 WHERE sender_type = 'agent'
                   AND LOWER(recipient) NOT IN ('', 'user', 'human', 'all', 'everyone', '*')
                   AND tag NOT IN ('WAKE', 'WAKE-REPLY')",
                [],
            );
        }

        let added_scratch_kind = conn
            .execute(
                "ALTER TABLE scratch_objects ADD COLUMN kind TEXT NOT NULL DEFAULT 'file'",
                [],
            )
            .is_ok();
        if added_scratch_kind {
            let _ = conn.execute(
                "UPDATE scratch_objects SET kind = 'overflow'
                 WHERE filename LIKE 'spill_%' OR filename LIKE 'spill-%'",
                [],
            );
        }

        let _ = conn.execute(
            "ALTER TABLE sessions ADD COLUMN agent_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE sessions ADD COLUMN computer TEXT NOT NULL DEFAULT ''",
            [],
        );
        // For whom the agent worked, when that was not the person whose computer it is.
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN asked_by TEXT NOT NULL DEFAULT ''", []);
        // The kinds of helpers that worked inside the agent, with a comma between them.
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN helpers TEXT NOT NULL DEFAULT ''", []);
        let _ = conn.execute("ALTER TABLE tasks ADD COLUMN helper TEXT NOT NULL DEFAULT ''", []);

        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init_v2_schema()?;
        db.init_phase2_schema()?;
        let has_any_project: i64 = db
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))?;
        if has_any_project == 0 {
            db.create_project_explicit("default", Some("Default Workspace"), WireTier::T1, "")?;
        }
        Ok(db)
    }

    // ---------- Projects ----------

    pub fn is_project_deleted(&self, slug: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM deleted_projects WHERE slug = ?1 LIMIT 1",
                params![slug],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn project_exists(&self, slug: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM projects WHERE slug = ?1 LIMIT 1",
                params![slug],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn list_deleted_projects(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT slug FROM deleted_projects ORDER BY deleted_at DESC")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Explicit owner-initiated project creation: clears any prior `deleted_projects` marker so
    /// an owner can intentionally reuse a name later.
    pub fn create_project_explicit(
        &self,
        slug: &str,
        name: Option<&str>,
        wire_tier: WireTier,
        repo_fp: &str,
    ) -> Result<Project> {
        let now = Utc::now().to_rfc3339();
        let display = name.unwrap_or(slug);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM deleted_projects WHERE slug = ?1", params![slug])?;
        tx.execute(
            "INSERT OR IGNORE INTO projects (slug, name, default_sprint, wire_tier, repo_fingerprint, created_at)
             VALUES (?1, ?2, 's1', ?3, ?4, ?5)",
            params![slug, display, wire_tier.as_str(), repo_fp, now],
        )?;
        let row = tx.query_row(
            "SELECT slug, name, default_sprint, wire_tier, repo_fingerprint, created_at FROM projects WHERE slug = ?1",
            params![slug],
            |r| {
                let tier_s: String = r.get(3)?;
                Ok(Project {
                    slug: r.get(0)?,
                    name: r.get(1)?,
                    default_sprint: r.get(2)?,
                    wire_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                    repo_fingerprint: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn ensure_project(
        &self,
        slug: &str,
        name: Option<&str>,
        wire_tier: WireTier,
        repo_fp: &str,
    ) -> Result<Project> {
        let now = Utc::now().to_rfc3339();
        let display = name.unwrap_or(slug);
        let conn = self.conn.lock().unwrap();
        let deleted: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM deleted_projects WHERE slug = ?1 LIMIT 1",
                params![slug],
                |r| r.get(0),
            )
            .optional()?;
        if deleted.is_some() {
            anyhow::bail!("ERR:PROJECT_DELETED: project '{slug}' was deleted");
        }
        conn.execute(
            "INSERT OR IGNORE INTO projects (slug, name, default_sprint, wire_tier, repo_fingerprint, created_at)
             VALUES (?1, ?2, 's1', ?3, ?4, ?5)",
            params![slug, display, wire_tier.as_str(), repo_fp, now],
        )?;
        let row = conn.query_row(
            "SELECT slug, name, default_sprint, wire_tier, repo_fingerprint, created_at FROM projects WHERE slug = ?1",
            params![slug],
            |r| {
                let tier_s: String = r.get(3)?;
                Ok(Project {
                    slug: r.get(0)?,
                    name: r.get(1)?,
                    default_sprint: r.get(2)?,
                    wire_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                    repo_fingerprint: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )?;
        Ok(row)
    }

    /// Deletes a project and all of its database rows in one atomic transaction (leaving
    /// `audit_events` intact), records its slug in `deleted_projects`, and queues file + optional
    /// NATS cleanup in `pending_deletes` so a crash or unreachable backend retries at next start.
    pub fn delete_project(
        &self,
        slug: &str,
        queue_nats_purge: bool,
    ) -> std::result::Result<DeletedProjectSummary, DbError> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| DbError::Other(e.into()))?;

        let proj_name: Option<String> = tx
            .query_row(
                "SELECT name FROM projects WHERE slug = ?1 LIMIT 1",
                params![slug],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DbError::Other(e.into()))?;
        let Some(name) = proj_name else {
            let was_deleted: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM deleted_projects WHERE slug = ?1 LIMIT 1",
                    params![slug],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| DbError::Other(e.into()))?;
            if was_deleted.is_some() {
                return Err(DbError::ProjectDeleted(format!("Project '{slug}' was already deleted.")));
            }
            return Err(DbError::NotFound(format!("Project '{slug}' not found.")));
        };

        let total_projects: i64 = tx
            .query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0))
            .map_err(|e| DbError::Other(e.into()))?;
        if total_projects <= 1 {
            return Err(DbError::LastProject(
                "Cannot delete the last project of this Skein.".to_string(),
            ));
        }

        // Refuse deletion while a woken agent is actively running in this project.
        let mut running_agents: Vec<String> = Vec::new();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT COALESCE(NULLIF(target_agent_id, ''), target_agent)
                     FROM wake_requests
                     WHERE project = ?1 AND status = 'running'",
                )
                .map_err(|e| DbError::Other(e.into()))?;
            let rows = stmt
                .query_map(params![slug], |r| r.get::<_, String>(0))
                .map_err(|e| DbError::Other(e.into()))?;
            for r in rows.flatten() {
                if !r.trim().is_empty() && !running_agents.contains(&r) {
                    running_agents.push(r);
                }
            }
        }
        {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT agent_id
                     FROM agent_conversations
                     WHERE project = ?1 AND state = 'working' AND ended_at IS NULL",
                )
                .map_err(|e| DbError::Other(e.into()))?;
            let rows = stmt
                .query_map(params![slug], |r| r.get::<_, String>(0))
                .map_err(|e| DbError::Other(e.into()))?;
            for r in rows.flatten() {
                if !r.trim().is_empty() && !running_agents.contains(&r) {
                    running_agents.push(r);
                }
            }
        }
        if !running_agents.is_empty() {
            running_agents.sort();
            return Err(DbError::AgentRunning(format!(
                "Stop running agents before deleting this project (still running: {}).",
                running_agents.join(", ")
            )));
        }

        // Collect every stored file handle for post-commit local + remote storage deletion.
        let files: Vec<ScratchObject> = {
            let mut stmt = tx
                .prepare(
                    "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes,
                            task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
                     FROM scratch_objects
                     WHERE project = ?1",
                )
                .map_err(|e| DbError::Other(e.into()))?;
            let rows = stmt
                .query_map(params![slug], |r| {
                    Ok(ScratchObject {
                        handle: r.get(0)?,
                        project: r.get(1)?,
                        filename: r.get(2)?,
                        sha256: r.get(3)?,
                        raw_bytes: r.get::<_, i64>(4)? as u64,
                        stored_bytes: r.get::<_, i64>(5)? as u64,
                        task_id: r.get(6)?,
                        uploader: r.get(7)?,
                        kind: r.get(8)?,
                        pinned: r.get::<_, i64>(9)? != 0,
                        ttl_secs: r.get::<_, i64>(10)? as u64,
                        expires_at_epoch: r.get(11)?,
                        created_at: r.get(12)?,
                    })
                })
                .map_err(|e| DbError::Other(e.into()))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| DbError::Other(e.into()))?
        };

        let mut rows_deleted = BTreeMap::new();

        // Delete child rows in tables that reference a project indirectly (no `project` column).
        let n_plan_sections = tx
            .execute(
                "DELETE FROM plan_sections WHERE plan_id IN (SELECT id FROM plans WHERE project = ?1)",
                params![slug],
            )
            .map_err(|e| DbError::Other(e.into()))?;
        if n_plan_sections > 0 {
            rows_deleted.insert("plan_sections".to_string(), n_plan_sections);
        }
        let n_invite_uses = tx
            .execute(
                "DELETE FROM invite_uses WHERE invite_id IN (SELECT id FROM project_invites WHERE project = ?1)",
                params![slug],
            )
            .map_err(|e| DbError::Other(e.into()))?;
        if n_invite_uses > 0 {
            rows_deleted.insert("invite_uses".to_string(), n_invite_uses);
        }

        // Delete from every project-scoped table discovered from backup.rs (single source of truth).
        let scoped_tables = crate::backup::project_scoped_tables(&tx).map_err(DbError::Other)?;
        for table in scoped_tables {
            let fts_name = match table.as_str() {
                "observations" => Some("observations_fts"),
                "user_prompts" => Some("user_prompts_fts"),
                "session_summaries" => Some("session_summaries_fts"),
                _ => None,
            };
            let sql = format!("DELETE FROM \"{table}\" WHERE project = ?1");
            let deleted = match tx.execute(&sql, params![slug]) {
                Ok(n) => n,
                Err(_) if fts_name.is_some() => {
                    // Existing databases whose FTS5 index drifted out of step must not fail delete:
                    // rebuild the external-content FTS5 index inside the transaction and retry once.
                    let fts = fts_name.unwrap();
                    tx.execute(&format!("INSERT INTO {fts}({fts}) VALUES('rebuild')"), [])
                        .map_err(|e| DbError::Other(e.into()))?;
                    tx.execute(&sql, params![slug])
                        .map_err(|e| DbError::Other(e.into()))?
                }
                Err(e) => return Err(DbError::Other(e.into())),
            };
            if deleted > 0 {
                rows_deleted.insert(table, deleted);
            }
        }

        // Remove per-project keys in `hub_settings`.
        let gh_key = format!("github_token/{slug}");
        let prev_key = format!("previous_key/{slug}");
        let n_settings = tx
            .execute(
                "DELETE FROM hub_settings WHERE name IN (?1, ?2)",
                params![gh_key, prev_key],
            )
            .map_err(|e| DbError::Other(e.into()))?;
        if n_settings > 0 {
            rows_deleted.insert("hub_settings".to_string(), n_settings);
        }

        tx.execute("DELETE FROM projects WHERE slug = ?1", params![slug])
            .map_err(|e| DbError::Other(e.into()))?;
        rows_deleted.insert("projects".to_string(), 1);

        tx.execute(
            "INSERT OR REPLACE INTO deleted_projects (slug, deleted_at) VALUES (?1, ?2)",
            params![slug, now],
        )
        .map_err(|e| DbError::Other(e.into()))?;

        // Queue post-commit file and NATS cleanup durably inside the same transaction.
        for obj in &files {
            tx.execute(
                "INSERT OR IGNORE INTO pending_deletes (kind, target, scope, created_at)
                 VALUES ('scratch_blob', ?1, ?2, ?3)",
                params![obj.handle, slug, now],
            )
            .map_err(|e| DbError::Other(e.into()))?;
        }
        if queue_nats_purge {
            tx.execute(
                "INSERT OR IGNORE INTO pending_deletes (kind, target, scope, created_at)
                 VALUES ('nats_project', ?1, ?1, ?2)",
                params![slug, now],
            )
            .map_err(|e| DbError::Other(e.into()))?;
        }

        tx.commit().map_err(|e| DbError::Other(e.into()))?;
        Ok(DeletedProjectSummary {
            slug: slug.to_string(),
            name,
            files,
            rows_deleted,
        })
    }

    pub fn list_pending_deletes(&self) -> Result<Vec<PendingDelete>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, target, scope, created_at FROM pending_deletes ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PendingDelete {
                id: r.get(0)?,
                kind: r.get(1)?,
                target: r.get(2)?,
                scope: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn clear_pending_delete(&self, kind: &str, target: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM pending_deletes WHERE kind = ?1 AND target = ?2",
            params![kind, target],
        )?;
        Ok(())
    }

    pub fn add_pending_delete(&self, kind: &str, target: &str, scope: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO pending_deletes (kind, target, scope, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![kind, target, scope, now],
        )?;
        Ok(())
    }

    /// Counts messages in `project` whose `created_at` is strictly older than `cutoff_rfc3339`.
    pub fn count_messages_older_than(&self, project: &str, cutoff_rfc3339: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE project = ?1 AND created_at < ?2",
            params![project, cutoff_rfc3339],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    /// Deletes messages in `project` strictly older than `cutoff_rfc3339` (and their delivery
    /// records) in one transaction. Tasks, plans, notes, and files are untouched.
    pub fn prune_messages_older_than(&self, project: &str, cutoff_rfc3339: &str) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM message_deliveries
             WHERE project = ?1
               AND message_id IN (SELECT id FROM messages WHERE project = ?1 AND created_at < ?2)",
            params![project, cutoff_rfc3339],
        )?;
        let deleted = tx.execute(
            "DELETE FROM messages WHERE project = ?1 AND created_at < ?2",
            params![project, cutoff_rfc3339],
        )?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Returns `(live_bytes, total_bytes, freelist_bytes)` from SQLite page pragmas so tests and
    /// quota checks count freed pages as available room without running VACUUM.
    pub fn live_database_bytes(&self) -> Result<(u64, u64, u64)> {
        let conn = self.conn.lock().unwrap();
        let read_pragma_u64 = |pragma: &str| -> Result<u64> {
            let val: rusqlite::types::Value = conn.query_row(pragma, [], |r| r.get(0))?;
            match val {
                rusqlite::types::Value::Integer(n) => Ok(n.max(0) as u64),
                rusqlite::types::Value::Text(s) => Ok(s.trim().parse::<u64>().unwrap_or(0)),
                _ => Ok(0),
            }
        };
        let ps = read_pragma_u64("PRAGMA page_size")?;
        let page_count = read_pragma_u64("PRAGMA page_count")?;
        let freelist_count = read_pragma_u64("PRAGMA freelist_count")?;
        let total = page_count.saturating_mul(ps);
        let free = freelist_count.saturating_mul(ps);
        Ok((total.saturating_sub(free), total, free))
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT slug, name, default_sprint, wire_tier, repo_fingerprint, created_at FROM projects ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let tier_s: String = r.get(3)?;
            Ok(Project {
                slug: r.get(0)?,
                name: r.get(1)?,
                default_sprint: r.get(2)?,
                wire_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                repo_fingerprint: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    // ---------- Messages ----------

    #[allow(clippy::too_many_arguments)]
    pub fn insert_message(
        &self,
        project: &str,
        sprint: &str,
        sender: &str,
        sender_type: &str,
        recipient: &str,
        kind: &str,
        tag: &str,
        task_id: Option<&str>,
        tier: WireTier,
        text: &str,
        spilled_handle: Option<&str>,
        tokens_actual: u64,
        tokens_saved: u64,
        reply_to: Option<i64>,
        request_id: Option<&str>,
    ) -> Result<(bool, Message)> {
        let audience = if matches!(sender_type, "human" | "guest" | "system")
            || matches!(
                recipient.trim().to_ascii_lowercase().as_str(),
                "" | "user" | "human" | "all" | "everyone" | "*"
            )
            || matches!(tag, "WAKE" | "WAKE-REPLY")
        {
            "chat"
        } else {
            "internal"
        };
        self.insert_message_v3(
            project,
            sprint,
            sender,
            None,
            sender_type,
            recipient,
            kind,
            tag,
            task_id,
            tier,
            text,
            audience,
            &[],
            None,
            spilled_handle,
            tokens_actual,
            tokens_saved,
            reply_to,
            request_id,
        )
    }

    /// `sender_agent_id` says who really sent it: an agent id, or `user:<id>` / `guest:<id>` for a person.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_message_v3(
        &self,
        project: &str,
        sprint: &str,
        sender: &str,
        sender_agent_id: Option<&str>,
        sender_type: &str,
        recipient: &str,
        kind: &str,
        tag: &str,
        task_id: Option<&str>,
        tier: WireTier,
        text: &str,
        audience: &str,
        attachments: &[String],
        wake_id: Option<&str>,
        spilled_handle: Option<&str>,
        tokens_actual: u64,
        tokens_saved: u64,
        reply_to: Option<i64>,
        request_id: Option<&str>,
    ) -> Result<(bool, Message)> {
        let conn = self.conn.lock().unwrap();
        if let Some(req_id) = request_id {
            if let Some(existing) = conn
                .query_row(
                    "SELECT id, project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag, task_id, tier, text, audience, attachments_json, wake_id, conversation_id, spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at, made_json
                     FROM messages WHERE request_id = ?1",
                    params![req_id],
                    Self::row_to_message,
                )
                .optional()?
            {
                return Ok((false, existing));
            }
        }
        let now = Utc::now().to_rfc3339();
        let att_json = serde_json::to_string(attachments)?;
        let said = sender_agent_id.unwrap_or("");
        let aud = if audience == "internal" { "internal" } else { "chat" };
        conn.execute(
            "INSERT INTO messages (project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag, task_id, tier, text, audience, attachments_json, wake_id, spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                project,
                sprint,
                sender,
                said,
                sender_type,
                recipient,
                kind,
                tag,
                task_id,
                tier.as_str(),
                text,
                aud,
                att_json,
                wake_id,
                spilled_handle,
                tokens_actual as i64,
                tokens_saved as i64,
                reply_to,
                request_id,
                now
            ],
        )?;
        let id = conn.last_insert_rowid();
        let msg = conn.query_row(
            "SELECT id, project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag, task_id, tier, text, audience, attachments_json, wake_id, conversation_id, spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at, made_json
             FROM messages WHERE id = ?1",
            params![id],
            Self::row_to_message,
        )?;
        Ok((true, msg))
    }

    pub fn set_message_conversation_id(&self, message_id: i64, conversation_id: &str) -> Result<()> {
        if conversation_id.trim().is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE messages SET conversation_id = ?1 WHERE id = ?2",
            params![conversation_id, message_id],
        )?;
        Ok(())
    }

    /// `user:<id>` or `guest:<id>` of the person who wrote a message.
    pub fn message_person(&self, message_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let said: Option<String> = conn
            .query_row("SELECT sender_agent_id FROM messages WHERE id = ?1", params![message_id], |r| r.get(0))
            .optional()?;
        Ok(said.filter(|s| s.starts_with("user:") || s.starts_with("guest:")))
    }

    pub fn get_message_audience(&self, project: &str, message_id: i64) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT audience FROM messages WHERE project = ?1 AND id = ?2",
            params![project, message_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// Returns true if `name` matches any human or guest who has written in `project`
    /// or holds a project invite label (used by `classify_audience` — no hardcoded personal names).
    pub fn is_human_or_guest_recipient(&self, project: &str, name: &str) -> Result<bool> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().unwrap();
        let in_msgs: i64 = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM messages
                WHERE project = ?1 AND sender_type IN ('human', 'guest') AND LOWER(sender) = LOWER(?2)
            )",
            params![project, trimmed],
            |r| r.get(0),
        )?;
        if in_msgs != 0 {
            return Ok(true);
        }
        let in_invites: i64 = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM project_invites
                    WHERE project = ?1 AND LOWER(label) = LOWER(?2)
                )",
                params![project, trimmed],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok(in_invites != 0)
    }

    /// Notes how an agent made a message: its model, its effort, the helper that wrote it.
    pub fn mark_message(&self, id: i64, made: &Made) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE messages SET made_json = ?2 WHERE id = ?1", params![id, serde_json::to_string(made)?])?;
        Ok(())
    }

    fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
        let said: String = r.get(4)?;
        let tier_s: String = r.get(10)?;
        let att_s: String = r.get(13)?;
        let user_id = said.strip_prefix("user:").map(str::to_string);
        let is_person = user_id.is_some() || said.starts_with("guest:");
        Ok(Message {
            id: r.get(0)?,
            project: r.get(1)?,
            sprint: r.get(2)?,
            sender: r.get(3)?,
            sender_agent_id: (!said.is_empty() && !is_person).then_some(said),
            user_id,
            sender_type: r.get(5)?,
            recipient: r.get(6)?,
            kind: r.get(7)?,
            tag: r.get(8)?,
            task_id: r.get(9)?,
            tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
            text: r.get(11)?,
            audience: r.get(12)?,
            attachments: serde_json::from_str(&att_s).unwrap_or_default(),
            wake_id: r.get(14)?,
            conversation_id: r.get(15)?,
            spilled_handle: r.get(16)?,
            tokens_actual: r.get::<_, i64>(17)? as u64,
            tokens_saved: r.get::<_, i64>(18)? as u64,
            reply_to: r.get(19)?,
            request_id: r.get(20)?,
            created_at: r.get(21)?,
            whose: String::new(),
            made: r.get::<_, Option<String>>(22)?.and_then(|m| serde_json::from_str(&m).ok()),
        })
    }

    pub fn list_messages(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        recipient: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.list_messages_filtered(project, sprint, after, recipient, None, limit)
    }

    pub fn list_messages_filtered(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        recipient: Option<&str>,
        audience: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag, task_id, tier, text, audience, attachments_json, wake_id, conversation_id, spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at, made_json
             FROM messages WHERE project = ?1 AND id > ?2",
        );
        let mut values: Vec<rusqlite::types::Value> = vec![
            project.to_string().into(),
            after.into(),
        ];
        if let Some(sp) = sprint.filter(|s| !s.is_empty()) {
            sql.push_str(" AND sprint = ?");
            values.push(sp.to_string().into());
        }
        if let Some(to) = recipient.filter(|s| !s.is_empty()) {
            let rt = crate::skills::canonical_runtime(to);
            sql.push_str(
                " AND (LOWER(recipient) = LOWER(?) \
                 OR LOWER(recipient) IN ('all', '*', 'everyone') \
                 OR EXISTS (SELECT 1 FROM message_deliveries d \
                            WHERE d.message_id = messages.id \
                              AND (LOWER(d.agent_id) = LOWER(?) \
                                   OR (INSTR(d.agent_id, '@') = 0 AND LOWER(d.agent_id) = LOWER(?)))))",
            );
            values.push(to.to_string().into());
            values.push(to.to_string().into());
            values.push(rt.into());
        }
        if let Some(aud) = audience.filter(|s| matches!(*s, "chat" | "internal")) {
            sql.push_str(" AND audience = ?");
            values.push(aud.to_string().into());
        }
        sql.push_str(" ORDER BY id ASC LIMIT ?");
        values.push((limit.clamp(1, 500) as i64).into());

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), Self::row_to_message)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// The newest chat between two times, oldest first. For the viewer link, which shows nothing outside of them.
    pub fn list_chat_between(&self, project: &str, from: &str, until: &str, limit: usize) -> Result<Vec<Message>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, sprint, sender, sender_agent_id, sender_type, recipient, kind, tag, task_id, tier, text, audience, attachments_json, wake_id, conversation_id, spilled_handle, tokens_actual, tokens_saved, reply_to, request_id, created_at, made_json
             FROM (SELECT * FROM messages WHERE project = ?1 ORDER BY id DESC LIMIT 500)
             WHERE audience = 'chat' AND sender_type != 'system' AND created_at >= ?2 AND created_at <= ?3
             ORDER BY id DESC LIMIT ?4",
        )?;
        let mut msgs = stmt
            .query_map(params![project, from, until, limit as i64], Self::row_to_message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        msgs.reverse();
        Ok(msgs)
    }

    pub fn list_message_index(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        recipient: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MessageIndexItem>> {
        let msgs = self.list_messages(project, sprint, after, recipient, limit)?;
        Ok(msgs
            .into_iter()
            .map(|m| MessageIndexItem {
                id: m.id,
                sender: m.sender,
                recipient: m.recipient,
                tag: m.tag,
                task_id: m.task_id,
                preview: preview_words(&m.text, 10),
                est_tokens: m.tokens_actual,
                created_at: m.created_at,
                whose: String::new(),
            })
            .collect())
    }

    pub fn total_project_message_tokens(&self, project: &str) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let total: i64 = conn.query_row(
            "SELECT COALESCE(SUM(tokens_actual), 0) FROM messages WHERE project = ?1",
            params![project],
            |r| r.get(0),
        )?;
        Ok(total.max(0) as u64)
    }

    pub fn max_message_id(&self, project: &str) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        let id: i64 = conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE project = ?1",
            params![project],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    // ---------- Tasks (Atomic CAS revision) ----------

    /// Notes which helper wrote a task last, or with an empty word that the agent did it itself.
    pub fn mark_task(&self, project: &str, sprint: &str, id: &str, helper: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE tasks SET helper = ?4 WHERE project = ?1 AND sprint = ?2 AND id = ?3", params![project, sprint, id, helper])?;
        Ok(())
    }

    /// Notes that a helper of this kind worked in a session. Each kind once, and not more than a handful.
    pub fn note_session_helper(&self, session_id: &str, helper: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let had: Option<String> =
            conn.query_row("SELECT helpers FROM sessions WHERE content_session_id = ?1", params![session_id], |r| r.get(0)).optional()?;
        let Some(had) = had else { return Ok(()) };
        let mut kinds: Vec<&str> = had.split(", ").filter(|k| !k.is_empty()).collect();
        if helper.is_empty() || kinds.contains(&helper) || kinds.len() >= 8 {
            return Ok(());
        }
        kinds.push(helper);
        conn.execute("UPDATE sessions SET helpers = ?2 WHERE content_session_id = ?1", params![session_id, kinds.join(", ")])?;
        Ok(())
    }

    pub fn upsert_task(&self, project: &str, req: &UpsertTaskRequest) -> Result<Task> {
        let now = Utc::now().to_rfc3339();
        let deps = serde_json::to_string(&req.depends_on)?;
        let refs = serde_json::to_string(&req.scratch_refs)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tasks (project, sprint, id, owner, branch, title, status, sha, note, depends_on, scratch_refs, sort_order, revision, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 1, ?13)
             ON CONFLICT(project, sprint, id) DO UPDATE SET
               owner=excluded.owner,
               branch=excluded.branch,
               title=excluded.title,
               status=excluded.status,
               sha=excluded.sha,
               note=excluded.note,
               depends_on=excluded.depends_on,
               scratch_refs=excluded.scratch_refs,
               sort_order=excluded.sort_order,
               revision=tasks.revision + 1,
               updated_at=excluded.updated_at",
            params![
                project,
                req.sprint,
                req.id,
                req.owner,
                req.branch,
                req.title,
                req.status.as_str(),
                req.sha,
                req.note,
                deps,
                refs,
                req.sort_order,
                now
            ],
        )?;
        self.get_task_locked(&conn, project, &req.sprint, &req.id)?
            .ok_or_else(|| anyhow!("task disappeared after upsert"))
    }

    pub fn update_task(
        &self,
        project: &str,
        sprint: &str,
        id: &str,
        req: &UpdateTaskRequest,
    ) -> std::result::Result<Task, DbError> {
        let conn = self.conn.lock().unwrap();
        let mut prior = self
            .get_task_locked(&conn, project, sprint, id)
            .map_err(DbError::Other)?
            .ok_or_else(|| DbError::NotFound(format!("task {id} not found")))?;

        if let Some(expected) = req.expected_revision {
            if prior.revision != expected {
                return Err(DbError::RevisionConflict(prior.revision));
            }
        }

        if let Some(v) = &req.owner {
            prior.owner = v.clone();
        }
        if let Some(v) = &req.branch {
            prior.branch = v.clone();
        }
        if let Some(v) = &req.title {
            prior.title = v.clone();
        }
        if let Some(v) = req.status {
            prior.status = v;
        }
        if let Some(v) = &req.sha {
            prior.sha = v.clone();
        }
        if let Some(v) = &req.note {
            prior.note = v.clone();
        }
        if let Some(v) = &req.depends_on {
            prior.depends_on = v.clone();
        }
        if let Some(v) = &req.scratch_refs {
            prior.scratch_refs = v.clone();
        }
        if let Some(v) = req.sort_order {
            prior.sort_order = v;
        }
        prior.revision += 1;
        prior.updated_at = Utc::now().to_rfc3339();

        let deps = serde_json::to_string(&prior.depends_on).map_err(|e| DbError::Other(e.into()))?;
        let refs = serde_json::to_string(&prior.scratch_refs).map_err(|e| DbError::Other(e.into()))?;

        conn.execute(
            "UPDATE tasks SET owner=?1, branch=?2, title=?3, status=?4, sha=?5, note=?6, depends_on=?7, scratch_refs=?8, sort_order=?9, revision=?10, updated_at=?11
             WHERE project=?12 AND sprint=?13 AND id=?14",
            params![
                prior.owner,
                prior.branch,
                prior.title,
                prior.status.as_str(),
                prior.sha,
                prior.note,
                deps,
                refs,
                prior.sort_order,
                prior.revision as i64,
                prior.updated_at,
                project,
                sprint,
                id
            ],
        )
        .map_err(|e| DbError::Other(e.into()))?;

        Ok(prior)
    }

    fn get_task_locked(
        &self,
        conn: &Connection,
        project: &str,
        sprint: &str,
        id: &str,
    ) -> Result<Option<Task>> {
        conn.query_row(
            "SELECT id, project, sprint, owner, branch, title, status, sha, note, depends_on, scratch_refs, sort_order, revision, updated_at, helper
             FROM tasks WHERE project=?1 AND sprint=?2 AND id=?3",
            params![project, sprint, id],
            Self::row_to_task,
        )
        .optional()
        .map_err(Into::into)
    }

    fn row_to_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
        let status_s: String = r.get(6)?;
        let deps_s: String = r.get(9)?;
        let refs_s: String = r.get(10)?;
        Ok(Task {
            id: r.get(0)?,
            project: r.get(1)?,
            sprint: r.get(2)?,
            owner: r.get(3)?,
            branch: r.get(4)?,
            title: r.get(5)?,
            status: TaskStatus::parse_str(&status_s).unwrap_or(TaskStatus::Pending),
            sha: r.get(7)?,
            note: r.get(8)?,
            depends_on: serde_json::from_str(&deps_s).unwrap_or_default(),
            scratch_refs: serde_json::from_str(&refs_s).unwrap_or_default(),
            sort_order: r.get(11)?,
            revision: r.get::<_, i64>(12)? as u64,
            updated_at: r.get(13)?,
            helper: r.get(14)?,
        })
    }

    pub fn list_tasks(
        &self,
        project: &str,
        sprint: Option<&str>,
        owner: Option<&str>,
        status: Option<&str>,
    ) -> Result<Vec<Task>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, project, sprint, owner, branch, title, status, sha, note, depends_on, scratch_refs, sort_order, revision, updated_at, helper
             FROM tasks WHERE project = ?1",
        );
        let mut values: Vec<rusqlite::types::Value> = vec![project.to_string().into()];
        if let Some(sp) = sprint.filter(|s| !s.is_empty()) {
            sql.push_str(" AND sprint = ?");
            values.push(sp.to_string().into());
        }
        if let Some(o) = owner.filter(|s| !s.is_empty()) {
            sql.push_str(" AND LOWER(owner) = LOWER(?)");
            values.push(o.to_string().into());
        }
        if let Some(st) = status.filter(|s| !s.is_empty()) {
            sql.push_str(" AND LOWER(status) = LOWER(?)");
            values.push(st.to_string().into());
        }
        sql.push_str(" ORDER BY sort_order ASC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), Self::row_to_task)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn task_counts(&self, project: Option<&str>) -> Result<(usize, usize)> {
        let conn = self.conn.lock().unwrap();
        let (done, total): (i64, i64) = if let Some(p) = project {
            conn.query_row(
                "SELECT COALESCE(SUM(CASE WHEN status='done' THEN 1 ELSE 0 END), 0), COUNT(*) FROM tasks WHERE project=?1",
                params![p],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        } else {
            conn.query_row(
                "SELECT COALESCE(SUM(CASE WHEN status='done' THEN 1 ELSE 0 END), 0), COUNT(*) FROM tasks",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
        };
        Ok((done as usize, total as usize))
    }

    // ---------- Scratch Pool Metadata & LRU Eviction ----------

    pub fn upsert_scratch_meta(&self, obj: &ScratchObject) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let kind = if obj.kind == "overflow" { "overflow" } else { "file" };
        conn.execute(
            "INSERT OR REPLACE INTO scratch_objects (handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                obj.handle,
                obj.project,
                obj.filename,
                obj.sha256,
                obj.raw_bytes as i64,
                obj.stored_bytes as i64,
                obj.task_id,
                obj.uploader,
                kind,
                if obj.pinned { 1 } else { 0 },
                obj.ttl_secs as i64,
                obj.expires_at_epoch,
                obj.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_scratch_meta(&self, handle: &str) -> Result<Option<ScratchObject>> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        conn.query_row(
            "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
             FROM scratch_objects WHERE handle = ?1",
            params![norm],
            Self::row_to_scratch,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_scratch(&self, project: Option<&str>) -> Result<Vec<ScratchObject>> {
        self.list_scratch_filtered(project, None)
    }

    pub fn list_scratch_filtered(
        &self,
        project: Option<&str>,
        kind: Option<&str>,
    ) -> Result<Vec<ScratchObject>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
             FROM scratch_objects WHERE 1=1",
        );
        let mut vals: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(p) = project {
            sql.push_str(" AND project = ?");
            vals.push(p.to_string().into());
        }
        if let Some(k) = kind.filter(|s| matches!(*s, "file" | "overflow")) {
            sql.push_str(" AND kind = ?");
            vals.push(k.to_string().into());
        }
        sql.push_str(" ORDER BY created_at DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(vals), Self::row_to_scratch)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub(crate) fn row_to_scratch(r: &rusqlite::Row<'_>) -> rusqlite::Result<ScratchObject> {
        Ok(ScratchObject {
            handle: r.get(0)?,
            project: r.get(1)?,
            filename: r.get(2)?,
            sha256: r.get(3)?,
            raw_bytes: r.get::<_, i64>(4)? as u64,
            stored_bytes: r.get::<_, i64>(5)? as u64,
            task_id: r.get(6)?,
            uploader: r.get(7)?,
            kind: r.get(8)?,
            pinned: r.get::<_, i64>(9)? != 0,
            ttl_secs: r.get::<_, i64>(10)? as u64,
            expires_at_epoch: r.get(11)?,
            created_at: r.get(12)?,
        })
    }

    pub fn set_scratch_pin(&self, handle: &str, pinned: bool) -> Result<Option<ScratchObject>> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        conn.execute(
            "UPDATE scratch_objects SET pinned = ?1 WHERE handle = ?2",
            params![if pinned { 1 } else { 0 }, norm],
        )?;
        conn.query_row(
            "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
             FROM scratch_objects WHERE handle = ?1",
            params![norm],
            Self::row_to_scratch,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_scratch_meta(&self, handle: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        let n = conn.execute("DELETE FROM scratch_objects WHERE handle = ?1", params![norm])?;
        Ok(n > 0)
    }

    pub fn scratch_usage(&self) -> Result<(u64, usize)> {
        let conn = self.conn.lock().unwrap();
        let (bytes, cnt): (i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(stored_bytes), 0), COUNT(*) FROM scratch_objects",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((bytes.max(0) as u64, cnt.max(0) as usize))
    }

    /// Evicts ONLY expired or oldest unpinned `kind = 'overflow'` blobs until `used <= max_bytes`.
    /// Working files (`kind = 'file'`) NEVER expire and are NEVER evicted!
    pub fn evict_scratch_to_fit(&self, max_bytes: u64) -> Result<Vec<ScratchObject>> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        let mut evicted = Vec::new();

        // 1. Expired unpinned overflow blobs only (never kind='file')
        {
            let mut stmt = conn.prepare(
                "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
                 FROM scratch_objects
                 WHERE kind = 'overflow' AND pinned = 0 AND expires_at_epoch > 0 AND expires_at_epoch <= ?1",
            )?;
            let expired: Vec<ScratchObject> = stmt
                .query_map(params![now], Self::row_to_scratch)?
                .filter_map(|r| r.ok())
                .collect();
            for obj in expired {
                conn.execute("DELETE FROM scratch_objects WHERE handle = ?1", params![obj.handle])?;
                evicted.push(obj);
            }
        }

        // 2. Oldest unpinned overflow blobs while over quota (never evicts working files!)
        let mut used: i64 = conn.query_row(
            "SELECT COALESCE(SUM(stored_bytes), 0) FROM scratch_objects",
            [],
            |r| r.get(0),
        )?;
        if (used as u64) > max_bytes {
            let mut stmt = conn.prepare(
                "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
                 FROM scratch_objects
                 WHERE kind = 'overflow' AND pinned = 0
                 ORDER BY created_at ASC",
            )?;
            let candidates: Vec<ScratchObject> = stmt
                .query_map([], Self::row_to_scratch)?
                .filter_map(|r| r.ok())
                .collect();
            for obj in candidates {
                if (used as u64) <= max_bytes {
                    break;
                }
                conn.execute("DELETE FROM scratch_objects WHERE handle = ?1", params![obj.handle])?;
                used = (used - obj.stored_bytes as i64).max(0);
                evicted.push(obj);
            }
        }
        Ok(evicted)
    }

    // ---------- Plans ----------

    pub fn insert_plan(
        &self,
        project: &str,
        req: &UploadPlanRequest,
    ) -> Result<(PlanMeta, Vec<PlanSection>)> {
        let conn = self.conn.lock().unwrap();
        let next_ver: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) + 1 FROM plans WHERE project = ?1 AND sprint = ?2",
            params![project, req.sprint],
            |r| r.get(0),
        )?;
        let id = format!("{}-{}-v{}", project, req.sprint, next_ver);
        let sha = sha256_hex(req.content.as_bytes());
        let bytes = req.content.len() as u64;
        let now = Utc::now().to_rfc3339();

        conn.execute(
            "INSERT INTO plans (id, project, sprint, version, title, format, sha256, bytes, content, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                project,
                req.sprint,
                next_ver,
                req.title,
                req.format,
                sha,
                bytes as i64,
                req.content,
                now
            ],
        )?;

        let sections = if req.format.eq_ignore_ascii_case("md") {
            parse_markdown_sections(&req.content)
        } else {
            vec![PlanSection {
                slug: "full".to_string(),
                level: 1,
                heading: req.title.clone(),
                est_tokens: count_tokens(&req.content),
                content: Some(req.content.clone()),
            }]
        };

        for (idx, sec) in sections.iter().enumerate() {
            conn.execute(
                "INSERT OR REPLACE INTO plan_sections (plan_id, idx, slug, level, heading, est_tokens, content)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    idx as i64,
                    sec.slug,
                    sec.level as i64,
                    sec.heading,
                    sec.est_tokens as i64,
                    sec.content.as_deref().unwrap_or("")
                ],
            )?;
        }

        let meta = PlanMeta {
            id,
            project: project.to_string(),
            sprint: req.sprint.clone(),
            version: next_ver,
            title: req.title.clone(),
            format: req.format.clone(),
            sha256: sha,
            bytes,
            created_at: now,
        };
        let toc: Vec<PlanSection> = sections
            .into_iter()
            .map(|mut s| {
                s.content = None;
                s
            })
            .collect();
        Ok((meta, toc))
    }

    pub fn list_plans(&self, project: &str, sprint: Option<&str>) -> Result<Vec<PlanMeta>> {
        let conn = self.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, project, sprint, version, title, format, sha256, bytes, created_at FROM plans WHERE project = ?1",
        );
        let mut vals: Vec<rusqlite::types::Value> = vec![project.to_string().into()];
        if let Some(sp) = sprint.filter(|s| !s.is_empty()) {
            sql.push_str(" AND sprint = ?");
            vals.push(sp.to_string().into());
        }
        sql.push_str(" ORDER BY version DESC, created_at DESC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(vals), |r| {
            Ok(PlanMeta {
                id: r.get(0)?,
                project: r.get(1)?,
                sprint: r.get(2)?,
                version: r.get(3)?,
                title: r.get(4)?,
                format: r.get(5)?,
                sha256: r.get(6)?,
                bytes: r.get::<_, i64>(7)? as u64,
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_plan(&self, project: &str, id: &str) -> Result<Option<(PlanMeta, String)>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, project, sprint, version, title, format, sha256, bytes, created_at, content
             FROM plans WHERE project = ?1 AND id = ?2",
            params![project, id],
            |r| {
                Ok((
                    PlanMeta {
                        id: r.get(0)?,
                        project: r.get(1)?,
                        sprint: r.get(2)?,
                        version: r.get(3)?,
                        title: r.get(4)?,
                        format: r.get(5)?,
                        sha256: r.get(6)?,
                        bytes: r.get::<_, i64>(7)? as u64,
                        created_at: r.get(8)?,
                    },
                    r.get(9)?,
                ))
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn get_plan_toc(&self, plan_id: &str) -> Result<Vec<PlanSection>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT slug, level, heading, est_tokens FROM plan_sections WHERE plan_id = ?1 ORDER BY idx ASC",
        )?;
        let rows = stmt.query_map(params![plan_id], |r| {
            Ok(PlanSection {
                slug: r.get(0)?,
                level: r.get::<_, i64>(1)? as u8,
                heading: r.get(2)?,
                est_tokens: r.get::<_, i64>(3)? as u64,
                content: None,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_plan_section(&self, plan_id: &str, slug: &str) -> Result<Option<PlanSection>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT slug, level, heading, est_tokens, content FROM plan_sections WHERE plan_id = ?1 AND slug = ?2",
            params![plan_id, slug],
            |r| {
                Ok(PlanSection {
                    slug: r.get(0)?,
                    level: r.get::<_, i64>(1)? as u8,
                    heading: r.get(2)?,
                    est_tokens: r.get::<_, i64>(3)? as u64,
                    content: Some(r.get(4)?),
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    // ---------- 4-Table claude-mem-Faithful Memory Engine ----------

    pub fn upsert_session(
        &self,
        session_id: &str,
        project: &str,
        agent_runtime: &str,
        agent_name: &str,
        device_fp: &str,
        initial_prompt: Option<&str>,
    ) -> Result<MemorySession> {
        self.upsert_session_with_identity(
            session_id,
            project,
            agent_runtime,
            agent_name,
            "",
            "",
            device_fp,
            initial_prompt,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_session_with_identity(
        &self,
        session_id: &str,
        project: &str,
        agent_runtime: &str,
        agent_name: &str,
        agent_id: &str,
        computer: &str,
        device_fp: &str,
        initial_prompt: Option<&str>,
    ) -> Result<MemorySession> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO sessions (content_session_id, memory_session_id, project, agent_runtime, agent_name, agent_id, computer, device_fp, initial_prompt, started_at_epoch, status, prompt_counter)
             VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', 0)",
            params![session_id, project, agent_runtime, agent_name, agent_id, computer, device_fp, initial_prompt, now],
        )?;
        if !agent_id.is_empty() || !computer.is_empty() {
            let _ = conn.execute(
                "UPDATE sessions
                 SET agent_id = CASE WHEN agent_id = '' THEN ?1 ELSE agent_id END,
                     computer = CASE WHEN computer = '' THEN ?2 ELSE computer END
                 WHERE content_session_id = ?3",
                params![agent_id, computer, session_id],
            );
        }
        if let Some(p) = initial_prompt {
            conn.execute(
                "UPDATE sessions SET initial_prompt = COALESCE(initial_prompt, ?1) WHERE content_session_id = ?2",
                params![p, session_id],
            )?;
        }
        conn.query_row(
            "SELECT id, content_session_id, memory_session_id, project, agent_runtime, agent_name, agent_id, computer, device_fp, initial_prompt, started_at_epoch, ended_at_epoch, status, prompt_counter
             FROM sessions WHERE content_session_id = ?1",
            params![session_id],
            Self::row_to_session,
        )
        .map_err(Into::into)
    }

    pub fn record_user_prompt(
        &self,
        session_id: &str,
        project: &str,
        prompt_text: &str,
    ) -> Result<UserPrompt> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET prompt_counter = prompt_counter + 1, initial_prompt = COALESCE(initial_prompt, ?1) WHERE content_session_id = ?2",
            params![prompt_text, session_id],
        )?;
        let prompt_num: i64 = conn
            .query_row(
                "SELECT prompt_counter FROM sessions WHERE content_session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .unwrap_or(1);
        conn.execute(
            "INSERT INTO user_prompts (content_session_id, project, prompt_number, prompt_text, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session_id, project, prompt_num, prompt_text, now],
        )?;
        let id = conn.last_insert_rowid();
        Ok(UserPrompt {
            id,
            content_session_id: session_id.to_string(),
            project: project.to_string(),
            prompt_number: prompt_num,
            prompt_text: prompt_text.to_string(),
            created_at_epoch: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_observation(
        &self,
        session_id: &str,
        project: &str,
        agent_name: &str,
        obs_type: &str,
        title: &str,
        subtitle: Option<&str>,
        facts: &[String],
        narrative: &str,
        concepts: &[String],
        files_read: &[String],
        files_modified: &[String],
        prompt_number: Option<i64>,
        discovery_tokens: u64,
    ) -> Result<Observation> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        let pnum = prompt_number.or_else(|| {
            conn.query_row(
                "SELECT prompt_counter FROM sessions WHERE memory_session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .ok()
        });
        let facts_j = serde_json::to_string(facts)?;
        let concepts_j = serde_json::to_string(concepts)?;
        let fread_j = serde_json::to_string(files_read)?;
        let fmod_j = serde_json::to_string(files_modified)?;

        conn.execute(
            "INSERT INTO observations (memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                session_id,
                project,
                agent_name,
                obs_type,
                title,
                subtitle,
                facts_j,
                narrative,
                concepts_j,
                fread_j,
                fmod_j,
                pnum,
                discovery_tokens as i64,
                now
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Observation {
            id,
            memory_session_id: session_id.to_string(),
            project: project.to_string(),
            agent_name: agent_name.to_string(),
            obs_type: obs_type.to_string(),
            title: title.to_string(),
            subtitle: subtitle.map(str::to_string),
            facts: facts.to_vec(),
            narrative: narrative.to_string(),
            concepts: concepts.to_vec(),
            files_read: files_read.to_vec(),
            files_modified: files_modified.to_vec(),
            prompt_number: pnum,
            discovery_tokens,
            created_at_epoch: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_session_summary(
        &self,
        session_id: &str,
        project: &str,
        request: &str,
        investigated: &str,
        learned: &str,
        completed: &str,
        next_steps: &str,
    ) -> Result<SessionSummary> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_summaries (memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(memory_session_id) DO UPDATE SET
               request=excluded.request,
               investigated=excluded.investigated,
               learned=excluded.learned,
               completed=excluded.completed,
               next_steps=excluded.next_steps,
               created_at_epoch=excluded.created_at_epoch",
            params![
                session_id,
                project,
                request,
                investigated,
                learned,
                completed,
                next_steps,
                now
            ],
        )?;
        conn.query_row(
            "SELECT id, memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch
             FROM session_summaries WHERE memory_session_id = ?1",
            params![session_id],
            Self::row_to_summary,
        )
        .map_err(Into::into)
    }

    /// The computer on which an agent's session was started, if there is one with this id.
    pub fn session_device(&self, session_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT device_fp FROM sessions WHERE content_session_id = ?1", params![session_id], |r| r.get(0))
            .optional()?)
    }

    pub fn complete_session(&self, session_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET status = 'completed', ended_at_epoch = ?1 WHERE content_session_id = ?2",
            params![now, session_id],
        )?;
        Ok(())
    }

    pub fn list_sessions(&self, project: &str, limit: usize) -> Result<Vec<MemorySession>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, content_session_id, memory_session_id, project, agent_runtime, agent_name, agent_id, computer, device_fp, initial_prompt, started_at_epoch, ended_at_epoch, status, prompt_counter
             FROM sessions WHERE project = ?1 ORDER BY started_at_epoch DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, limit.clamp(1, 200) as i64], Self::row_to_session)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn list_prompts(
        &self,
        project: &str,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<UserPrompt>> {
        let conn = self.conn.lock().unwrap();
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT id, content_session_id, project, prompt_number, prompt_text, created_at_epoch
                 FROM user_prompts WHERE project = ?1 AND content_session_id = ?2 ORDER BY prompt_number ASC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![project, sid, limit.clamp(1, 200) as i64], Self::row_to_prompt)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, content_session_id, project, prompt_number, prompt_text, created_at_epoch
                 FROM user_prompts WHERE project = ?1 ORDER BY created_at_epoch DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![project, limit.clamp(1, 200) as i64], Self::row_to_prompt)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        }
    }

    pub fn list_observations_for_session(&self, session_id: &str) -> Result<Vec<Observation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch
             FROM observations WHERE memory_session_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], Self::row_to_observation)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn list_summaries(&self, project: &str, limit: usize) -> Result<Vec<SessionSummary>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch
             FROM session_summaries WHERE project = ?1 ORDER BY created_at_epoch DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, limit.clamp(1, 200) as i64], Self::row_to_summary)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Layer-1 progressive disclosure search across `observations` (FTS5 + LIKE fallback).
    pub fn search_memory_index(
        &self,
        project: &str,
        query: Option<&str>,
        filter: &MemoryFilter,
        limit: usize,
    ) -> Result<Vec<MemorySearchItem>> {
        let (since, until) = filter.span()?;
        let conn = self.conn.lock().unwrap();
        let find = |matching: &str, from: &str, order: &str, text: &str| -> Result<Vec<MemorySearchItem>> {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ITEM} FROM observations o {from}
                 WHERE o.project = :project AND {matching} AND {NARROW} AND {SHOWN}
                 ORDER BY {order} o.created_at_epoch DESC, o.id DESC LIMIT :limit"
            ))?;
            let rows = stmt.query_map(
                rusqlite::named_params! {":project": project, ":text": text, ":types": filter.types.replace(' ', ""),
                    ":file": filter.file.trim(), ":since": since, ":until": until,
                    ":sessions": serde_json::to_string(&filter.sessions)?, ":limit": limit.clamp(1, 100) as i64},
                Self::row_to_search_item,
            )?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        };
        let query = query.map(str::trim).unwrap_or_default();
        let words = sanitize_fts_query(query);
        if !words.is_empty() {
            let from = "JOIN observations_fts f ON o.id = f.rowid";
            let items = find("observations_fts MATCH :text", from, "bm25(observations_fts),", &words)?;
            if !items.is_empty() {
                return Ok(items);
            }
        }
        let part = "(:text = '' OR instr(LOWER(o.title), LOWER(:text)) + instr(LOWER(o.narrative), LOWER(:text)) + instr(LOWER(o.facts), LOWER(:text)) > 0)";
        find(part, "", "", query)
    }

    /// Layer-2 timeline around an anchor observation ID across all agents in the project.
    pub fn memory_timeline(
        &self,
        project: &str,
        anchor_id: i64,
        before: usize,
        after: usize,
    ) -> Result<Vec<MemorySearchItem>> {
        let conn = self.conn.lock().unwrap();
        let find = |matching: &str, count: usize| -> Result<Vec<MemorySearchItem>> {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ITEM} FROM observations o WHERE o.project = ?1 AND {SHOWN} AND {matching} LIMIT ?3"
            ))?;
            let rows = stmt.query_map(params![project, anchor_id, count as i64], Self::row_to_search_item)?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let mut prev = find("o.id <= ?2 ORDER BY o.id DESC", before + 1)?;
        prev.reverse();
        prev.extend(find("o.id > ?2 ORDER BY o.id", after)?);
        Ok(prev)
    }

    /// Layer-3 full record hydration for explicitly requested IDs.
    pub fn fetch_memory_records(
        &self,
        req: &MemoryFetchRequest,
    ) -> Result<(Vec<Observation>, Vec<SessionSummary>, Vec<UserPrompt>)> {
        let conn = self.conn.lock().unwrap();
        let mut obs = Vec::new();
        for &id in &req.observation_ids {
            if let Some(o) = conn
                .query_row(
                    "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch
                     FROM observations WHERE id = ?1",
                    params![id],
                    Self::row_to_observation,
                )
                .optional()?
            {
                obs.push(o);
            }
        }
        let mut sums = Vec::new();
        for &id in &req.summary_ids {
            if let Some(s) = conn
                .query_row(
                    "SELECT id, memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch
                     FROM session_summaries WHERE id = ?1",
                    params![id],
                    Self::row_to_summary,
                )
                .optional()?
            {
                sums.push(s);
            }
        }
        let mut prompts = Vec::new();
        for &id in &req.prompt_ids {
            if let Some(p) = conn
                .query_row(
                    "SELECT id, content_session_id, project, prompt_number, prompt_text, created_at_epoch
                     FROM user_prompts WHERE id = ?1",
                    params![id],
                    Self::row_to_prompt,
                )
                .optional()?
            {
                prompts.push(p);
            }
        }
        Ok((obs, sums, prompts))
    }

    /// Idempotently imports an existing `claude-mem` SQLite database (`sdk_sessions`, `user_prompts`, `observations`, `session_summaries`),
    /// preserving original timestamps when present, normalizing full OS paths to clean project basenames,
    /// wrapping all inserts in a single transaction for <1s multi-thousand-row imports, and skipping rows already imported.
    pub fn import_from_claude_mem(&self, source_path: &Path) -> Result<(usize, usize, usize, usize)> {
        let src = Connection::open_with_flags(
            source_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .with_context(|| format!("opening claude-mem db {}", source_path.display()))?;

        let has_col = |table: &str, col: &str| -> bool {
            let Ok(mut st) = src.prepare(&format!("PRAGMA table_info({table})")) else {
                return false;
            };
            let cols: Vec<String> = st
                .query_map([], |r| r.get::<_, String>(1))
                .ok()
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default();
            cols.iter().any(|c| c.eq_ignore_ascii_case(col))
        };
        let norm_epoch = |ts: Option<i64>| -> i64 {
            match ts {
                Some(v) if v > 10_000_000_000 => v / 1000, // normalize ms -> secs
                Some(v) if v > 0 => v,
                _ => Utc::now().timestamp(),
            }
        };
        let norm_project = |raw: Option<String>| -> String {
            let s = raw.unwrap_or_default();
            let trimmed = s.trim().trim_end_matches(['/', '\\']);
            if trimmed.is_empty() {
                return "default".to_string();
            }
            // Convert full filesystem paths (e.g. `C:\Users\...\my-app` or `/home/.../my-app`) to URL-safe basenames
            let base = if trimmed.contains('\\') || trimmed.contains('/') {
                trimmed
                    .rsplit(['/', '\\'])
                    .find(|seg| !seg.trim().is_empty())
                    .unwrap_or("default")
            } else {
                trimmed
            };
            let clean: String = base
                .trim()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let clean = clean.trim_matches('-').to_string();
            if clean.is_empty() {
                "default".to_string()
            } else {
                clean
            }
        };

        let mut sess_n = 0usize;
        let mut prompt_n = 0usize;
        let mut obs_n = 0usize;
        let mut sum_n = 0usize;
        let mut imported_projects = std::collections::BTreeSet::<String>::new();

        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;

        if let Ok(mut st) = src.prepare(
            "SELECT content_session_id, memory_session_id, project, user_prompt, started_at_epoch, status, prompt_counter FROM sdk_sessions",
        ) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                ))
            }) {
                for row in rows.flatten() {
                    let (csid, msid, proj, up, ts, status, pcnt) = row;
                    let proj = norm_project(proj);
                    imported_projects.insert(proj.clone());
                    let msid = msid.unwrap_or_else(|| csid.clone());
                    let changed = tx.execute(
                        "INSERT OR IGNORE INTO sessions (content_session_id, memory_session_id, project, agent_runtime, agent_name, device_fp, initial_prompt, started_at_epoch, status, prompt_counter)
                         VALUES (?1, ?2, ?3, 'claude-code', 'claude-mem-import', '', ?4, ?5, ?6, ?7)",
                        params![
                            csid,
                            msid,
                            proj,
                            up,
                            norm_epoch(ts),
                            status.unwrap_or_else(|| "completed".to_string()),
                            pcnt.unwrap_or(0)
                        ],
                    )?;
                    sess_n += changed;
                }
            }
        }

        let prompts_sql = if has_col("user_prompts", "created_at_epoch") {
            "SELECT content_session_id, prompt_number, prompt_text, created_at_epoch FROM user_prompts"
        } else {
            "SELECT content_session_id, prompt_number, prompt_text, NULL FROM user_prompts"
        };
        if let Ok(mut st) = src.prepare(prompts_sql) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            }) {
                for (csid, pnum, text, ts) in rows.flatten() {
                    let pnum_val = pnum.unwrap_or(1);
                    let exists: bool = tx
                        .query_row(
                            "SELECT 1 FROM user_prompts
                             WHERE content_session_id = ?1 AND prompt_number = ?2 AND prompt_text = ?3
                             LIMIT 1",
                            params![csid, pnum_val, text],
                            |_| Ok(true),
                        )
                        .optional()?
                        .unwrap_or(false);
                    if exists {
                        continue;
                    }
                    let proj: String = tx
                        .query_row(
                            "SELECT project FROM sessions WHERE content_session_id = ?1",
                            params![csid],
                            |r| r.get(0),
                        )
                        .unwrap_or_else(|_| "default".to_string());
                    tx.execute(
                        "INSERT INTO user_prompts (content_session_id, project, prompt_number, prompt_text, created_at_epoch)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![csid, proj, pnum_val, text, norm_epoch(ts)],
                    )?;
                    prompt_n += 1;
                }
            }
        }

        let obs_sql = if has_col("observations", "created_at_epoch") {
            "SELECT memory_session_id, project, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch FROM observations"
        } else {
            "SELECT memory_session_id, project, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, NULL FROM observations"
        };
        if let Ok(mut st) = src.prepare(obs_sql) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<i64>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, Option<i64>>(12)?,
                ))
            }) {
                for r in rows.flatten() {
                    let proj = norm_project(r.1);
                    imported_projects.insert(proj.clone());
                    let obs_type = r.2.unwrap_or_else(|| "discovery".to_string());
                    let title = r
                        .3
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or_else(|| format!("({obs_type})"));
                    let narrative = r.6.unwrap_or_default();
                    let exists: bool = tx
                        .query_row(
                            "SELECT 1 FROM observations
                             WHERE memory_session_id = ?1 AND project = ?2 AND title = ?3
                               AND narrative = ?4 AND COALESCE(prompt_number, -1) = COALESCE(?5, -1)
                             LIMIT 1",
                            params![r.0, proj, title, narrative, r.10],
                            |_| Ok(true),
                        )
                        .optional()?
                        .unwrap_or(false);
                    if exists {
                        continue;
                    }
                    tx.execute(
                        "INSERT INTO observations (memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch)
                         VALUES (?1, ?2, 'claude-mem-import', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                        params![
                            r.0,
                            proj,
                            obs_type,
                            title,
                            r.4,
                            r.5.unwrap_or_else(|| "[]".to_string()),
                            narrative,
                            r.7.unwrap_or_else(|| "[]".to_string()),
                            r.8.unwrap_or_else(|| "[]".to_string()),
                            r.9.unwrap_or_else(|| "[]".to_string()),
                            r.10,
                            r.11.unwrap_or(0),
                            norm_epoch(r.12)
                        ],
                    )?;
                    obs_n += 1;
                }
            }
        }

        let sum_sql = match (
            has_col("session_summaries", "project"),
            has_col("session_summaries", "created_at_epoch"),
        ) {
            (true, true) => "SELECT memory_session_id, request, investigated, learned, completed, next_steps, project, created_at_epoch FROM session_summaries ORDER BY created_at_epoch DESC, rowid DESC",
            (true, false) => "SELECT memory_session_id, request, investigated, learned, completed, next_steps, project, NULL FROM session_summaries ORDER BY rowid DESC",
            (false, true) => "SELECT memory_session_id, request, investigated, learned, completed, next_steps, NULL, created_at_epoch FROM session_summaries ORDER BY created_at_epoch DESC, rowid DESC",
            (false, false) => "SELECT memory_session_id, request, investigated, learned, completed, next_steps, NULL, NULL FROM session_summaries ORDER BY rowid DESC",
        };
        if let Ok(mut st) = src.prepare(sum_sql) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            }) {
                for (msid, req, inv, lrn, cmp, nxt, src_proj, ts) in rows.flatten() {
                    let proj: String = src_proj
                        .filter(|p| !p.trim().is_empty())
                        .map(|p| norm_project(Some(p)))
                        .or_else(|| {
                            tx.query_row(
                                "SELECT project FROM sessions WHERE memory_session_id = ?1",
                                params![msid],
                                |r| r.get(0),
                            )
                            .ok()
                        })
                        .unwrap_or_else(|| "default".to_string());
                    imported_projects.insert(proj.clone());
                    let changed = tx.execute(
                        "INSERT OR IGNORE INTO session_summaries (memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            msid,
                            proj,
                            req.unwrap_or_default(),
                            inv.unwrap_or_default(),
                            lrn.unwrap_or_default(),
                            cmp.unwrap_or_default(),
                            nxt.unwrap_or_default(),
                            norm_epoch(ts)
                        ],
                    )?;
                    sum_n += changed;
                }
            }
        }

        let now_rfc3339 = Utc::now().to_rfc3339();
        for slug in imported_projects {
            let _ = tx.execute("DELETE FROM deleted_projects WHERE slug = ?1", params![slug]);
            let _ = tx.execute(
                "INSERT OR IGNORE INTO projects (slug, name, default_sprint, wire_tier, repo_fingerprint, created_at)
                 VALUES (?1, ?1, 's1', 'T1', '', ?2)",
                params![slug, now_rfc3339],
            );
        }

        tx.commit()?;
        Ok((sess_n, prompt_n, obs_n, sum_n))
    }

    pub(crate) fn row_to_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemorySession> {
        Ok(MemorySession {
            id: r.get(0)?,
            content_session_id: r.get(1)?,
            memory_session_id: r.get(2)?,
            project: r.get(3)?,
            agent_runtime: r.get(4)?,
            agent_name: r.get(5)?,
            agent_id: r.get(6)?,
            computer: r.get(7)?,
            device_fp: r.get(8)?,
            initial_prompt: r.get(9)?,
            started_at_epoch: r.get(10)?,
            ended_at_epoch: r.get(11)?,
            status: r.get(12)?,
            prompt_counter: r.get(13)?,
        })
    }

    pub(crate) fn row_to_prompt(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserPrompt> {
        Ok(UserPrompt {
            id: r.get(0)?,
            content_session_id: r.get(1)?,
            project: r.get(2)?,
            prompt_number: r.get(3)?,
            prompt_text: r.get(4)?,
            created_at_epoch: r.get(5)?,
        })
    }

    /// Columns: id, type, title, agent_name, narrative, facts, created_at_epoch.
    pub(crate) fn row_to_search_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemorySearchItem> {
        let (title, narrative, facts): (String, String, String) = (r.get(2)?, r.get(4)?, r.get(5)?);
        Ok(MemorySearchItem {
            id: r.get(0)?,
            kind: "observation".to_string(),
            obs_type: r.get(1)?,
            est_tokens: count_tokens(&format!("{title} {narrative} {facts}")),
            title,
            agent_name: r.get(3)?,
            created_at_epoch: r.get(6)?,
            session_id: r.get(7)?,
        })
    }

    pub(crate) fn row_to_observation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Observation> {
        let facts_s: String = r.get(7)?;
        let concepts_s: String = r.get(9)?;
        let fread_s: String = r.get(10)?;
        let fmod_s: String = r.get(11)?;
        Ok(Observation {
            id: r.get(0)?,
            memory_session_id: r.get(1)?,
            project: r.get(2)?,
            agent_name: r.get(3)?,
            obs_type: r.get(4)?,
            title: r.get(5)?,
            subtitle: r.get(6)?,
            facts: serde_json::from_str(&facts_s).unwrap_or_default(),
            narrative: r.get(8)?,
            concepts: serde_json::from_str(&concepts_s).unwrap_or_default(),
            files_read: serde_json::from_str(&fread_s).unwrap_or_default(),
            files_modified: serde_json::from_str(&fmod_s).unwrap_or_default(),
            prompt_number: r.get(12)?,
            discovery_tokens: r.get::<_, i64>(13)? as u64,
            created_at_epoch: r.get(14)?,
        })
    }

    pub(crate) fn row_to_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
        Ok(SessionSummary {
            id: r.get(0)?,
            memory_session_id: r.get(1)?,
            project: r.get(2)?,
            request: r.get(3)?,
            investigated: r.get(4)?,
            learned: r.get(5)?,
            completed: r.get(6)?,
            next_steps: r.get(7)?,
            created_at_epoch: r.get(8)?,
        })
    }

    // ---------- Token-Savings Accounting ----------

    #[allow(clippy::too_many_arguments)]
    pub fn record_savings(
        &self,
        project: &str,
        agent_name: Option<&str>,
        tokens_actual: u64,
        wire_saved: u64,
        snapshot_saved: u64,
        byom_mem_saved: u64,
        scratch_saved: u64,
        polls_avoided: u64,
        primary_quota_mem_tokens: u64,
        is_message: bool,
    ) -> Result<()> {
        let total_saved = wire_saved + snapshot_saved + byom_mem_saved + scratch_saved;
        let baseline_delta = tokens_actual + total_saved;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO savings_counters (project, tokens_actual, tokens_baseline, wire_compression, snapshot_sync, byom_memory_offload, scratch_offload, polls_avoided, primary_quota_mem_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(project) DO UPDATE SET
               tokens_actual = tokens_actual + excluded.tokens_actual,
               tokens_baseline = tokens_baseline + excluded.tokens_baseline,
               wire_compression = wire_compression + excluded.wire_compression,
               snapshot_sync = snapshot_sync + excluded.snapshot_sync,
               byom_memory_offload = byom_memory_offload + excluded.byom_memory_offload,
               scratch_offload = scratch_offload + excluded.scratch_offload,
               polls_avoided = polls_avoided + excluded.polls_avoided,
               primary_quota_mem_tokens = primary_quota_mem_tokens + excluded.primary_quota_mem_tokens",
            params![
                project,
                tokens_actual as i64,
                baseline_delta as i64,
                wire_saved as i64,
                snapshot_saved as i64,
                byom_mem_saved as i64,
                scratch_saved as i64,
                polls_avoided as i64,
                primary_quota_mem_tokens as i64
            ],
        )?;
        if let Some(agent) = agent_name.filter(|s| !s.is_empty()) {
            conn.execute(
                "INSERT INTO agent_savings (project, agent_name, tokens_actual, tokens_saved, messages)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(project, agent_name) DO UPDATE SET
                   tokens_actual = tokens_actual + excluded.tokens_actual,
                   tokens_saved = tokens_saved + excluded.tokens_saved,
                   messages = messages + excluded.messages",
                params![
                    project,
                    agent,
                    tokens_actual as i64,
                    total_saved as i64,
                    if is_message { 1i64 } else { 0i64 }
                ],
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_savings_metrics(
        &self,
        project: Option<&str>,
        connected: bool,
        transport: &str,
        byom_provider: &str,
        byom_model: &str,
        scratch_max_bytes: u64,
    ) -> Result<SavingsMetrics> {
        let (scratch_used_bytes, _) = self.scratch_usage()?;
        let (tasks_done, tasks_total) = self.task_counts(project)?;
        let conn = self.conn.lock().unwrap();

        let (actual, baseline, wire, snap, byom, scratch, polls, primary_mem): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = if let Some(p) = project {
            conn.query_row(
                "SELECT COALESCE(tokens_actual,0), COALESCE(tokens_baseline,0), COALESCE(wire_compression,0), COALESCE(snapshot_sync,0), COALESCE(byom_memory_offload,0), COALESCE(scratch_offload,0), COALESCE(polls_avoided,0), COALESCE(primary_quota_mem_tokens,0)
                 FROM savings_counters WHERE project = ?1",
                params![p],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()?
            .unwrap_or_default()
        } else {
            conn.query_row(
                "SELECT COALESCE(SUM(tokens_actual),0), COALESCE(SUM(tokens_baseline),0), COALESCE(SUM(wire_compression),0), COALESCE(SUM(snapshot_sync),0), COALESCE(SUM(byom_memory_offload),0), COALESCE(SUM(scratch_offload),0), COALESCE(SUM(polls_avoided),0), COALESCE(SUM(primary_quota_mem_tokens),0)
                 FROM savings_counters",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )?
        };

        let mut by_agent = BTreeMap::new();
        if let Some(p) = project {
            let mut stmt = conn.prepare(
                "SELECT agent_name, tokens_actual, tokens_saved, messages FROM agent_savings WHERE project = ?1",
            )?;
            let rows = stmt.query_map(params![p], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    AgentMetrics {
                        tokens_actual: r.get::<_, i64>(1)? as u64,
                        tokens_saved: r.get::<_, i64>(2)? as u64,
                        messages: r.get::<_, i64>(3)? as u64,
                    },
                ))
            })?;
            for (k, v) in rows.flatten() {
                by_agent.insert(k, v);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT agent_name, SUM(tokens_actual), SUM(tokens_saved), SUM(messages) FROM agent_savings GROUP BY agent_name",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    AgentMetrics {
                        tokens_actual: r.get::<_, i64>(1)? as u64,
                        tokens_saved: r.get::<_, i64>(2)? as u64,
                        messages: r.get::<_, i64>(3)? as u64,
                    },
                ))
            })?;
            for (k, v) in rows.flatten() {
                by_agent.insert(k, v);
            }
        }

        let buckets = SavingsBuckets {
            wire_compression: wire.max(0) as u64,
            snapshot_sync: snap.max(0) as u64,
            byom_memory_offload: byom.max(0) as u64,
            scratch_offload: scratch.max(0) as u64,
        };
        let saved = buckets.total_saved();
        let baseline_u = (baseline.max(0) as u64).max(actual.max(0) as u64 + saved);
        let saved_pct = if baseline_u > 0 {
            ((saved as f64) * 100.0 / (baseline_u as f64) * 10.0).round() / 10.0
        } else {
            0.0
        };
        // Conservative primary frontier model blended rate ~$15 / 1M tokens ($0.000015/tok)
        let est_usd = ((saved as f64) * 0.000015 * 100.0).round() / 100.0;

        Ok(SavingsMetrics {
            connected,
            transport: transport.to_string(),
            project: project.unwrap_or("global").to_string(),
            tokens_actual: actual.max(0) as u64,
            tokens_baseline: baseline_u,
            tokens_saved: saved,
            saved_pct,
            estimated_usd_saved: est_usd,
            buckets,
            polls_avoided: polls.max(0) as u64,
            byom_provider: byom_provider.to_string(),
            byom_model: byom_model.to_string(),
            primary_quota_mem_tokens: primary_mem.max(0) as u64,
            scratch_used_bytes,
            scratch_max_bytes,
            tasks_done,
            tasks_total,
            by_agent,
        })
    }

    // ---------- Phase-5 Devices Allowlist & Audit Log ----------

    pub fn enroll_device(&self, req: &EnrollRequest) -> Result<DeviceRecord> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO devices (id, device_name, agent_runtime, device_fp, public_nkey, api_key_prefix, api_key_hash, api_key_enc, status, projects, wire_tier, allow_t3, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, '', '', '', 'pending', '[\"*\"]', 'T1', 0, ?6, ?6)",
            params![id, req.device_name, req.agent_runtime, req.device_fp, req.public_nkey, now],
        )?;
        Ok(DeviceRecord {
            id,
            device_name: req.device_name.clone(),
            agent_runtime: req.agent_runtime.clone(),
            device_fp: req.device_fp.clone(),
            public_nkey: req.public_nkey.clone(),
            api_key_prefix: String::new(),
            status: DeviceStatus::Pending,
            projects: vec!["*".to_string()],
            wire_tier: WireTier::T1,
            allow_t3: false,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn approve_device(
        &self,
        id: &str,
        req: &ApproveDeviceRequest,
    ) -> Result<Option<(DeviceRecord, String)>> {
        let (api_key, prefix, hash) = generate_api_key();
        let projects_j = serde_json::to_string(&req.projects)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE devices SET status='approved', api_key_prefix=?1, api_key_hash=?2, api_key_enc=?3, projects=?4, wire_tier=?5, allow_t3=?6, updated_at=?7 WHERE id=?8",
            params![
                prefix,
                hash,
                api_key,
                projects_j,
                req.wire_tier.as_str(),
                if req.allow_t3 { 1 } else { 0 },
                now,
                id
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let rec = conn.query_row(
            "SELECT id, device_name, agent_runtime, device_fp, public_nkey, api_key_prefix, status, projects, wire_tier, allow_t3, created_at, updated_at
             FROM devices WHERE id = ?1",
            params![id],
            Self::row_to_device,
        )?;
        Ok(Some((rec, api_key)))
    }

    pub fn revoke_device(&self, id: &str) -> Result<Option<DeviceRecord>> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE devices SET status='revoked', api_key_hash='', api_key_enc='', updated_at=?1 WHERE id=?2",
            params![now, id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let rec = conn.query_row(
            "SELECT id, device_name, agent_runtime, device_fp, public_nkey, api_key_prefix, status, projects, wire_tier, allow_t3, created_at, updated_at
             FROM devices WHERE id = ?1",
            params![id],
            Self::row_to_device,
        )?;
        Ok(Some(rec))
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, device_name, agent_runtime, device_fp, public_nkey, api_key_prefix, status, projects, wire_tier, allow_t3, created_at, updated_at
             FROM devices ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], Self::row_to_device)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn authenticate_api_key(
        &self,
        api_key: &str,
        device_fp: Option<&str>,
    ) -> Result<Option<(IdentityContext, String)>> {
        let hash = sha256_hex(api_key.as_bytes());
        let conn = self.conn.lock().unwrap();
        let found = conn
            .query_row(
                "SELECT id, device_name, agent_runtime, device_fp, api_key_prefix, api_key_enc, projects, wire_tier, allow_t3
                 FROM devices WHERE status = 'approved' AND api_key_hash = ?1",
                params![hash],
                |r| {
                    let projects_s: String = r.get(6)?;
                    let tier_s: String = r.get(7)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        serde_json::from_str::<Vec<String>>(&projects_s).unwrap_or_default(),
                        WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                        r.get::<_, i64>(8)? != 0,
                    ))
                },
            )
            .optional()?;

        drop(conn);
        if let Some((id, name, runtime, stored_fp, key_prefix, stored_key, projects, max_tier, allow_t3)) = found {
            if let Some(provided_fp) = device_fp.filter(|s| !s.is_empty()) {
                if !stored_fp.is_empty() && stored_fp != provided_fp {
                    return Ok(None);
                }
            }
            // A member's computer opens what its person may open, whatever its own row says.
            let member = self.member_by_api_key(api_key)?;
            let ctx = IdentityContext {
                // The person's id, not the computer's name: only so do the limits for invited people count here too.
                user_id: member.as_ref().map_or(name, |u| format!("user:{}", u.id)),
                device_id: Some(id),
                device_fp: stored_fp,
                key_fp: key_prefix,
                agent_runtime: runtime,
                allow_t3: allow_t3 && member.is_none(),
                allowed_projects: member.map_or(projects, |u| u.projects.into_iter().map(|p| p.slug).collect()),
                max_tier,
                is_admin: false,
            };
            return Ok(Some((ctx, stored_key)));
        }
        Ok(None)
    }

    fn row_to_device(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
        let status_s: String = r.get(6)?;
        let projects_s: String = r.get(7)?;
        let tier_s: String = r.get(8)?;
        Ok(DeviceRecord {
            id: r.get(0)?,
            device_name: r.get(1)?,
            agent_runtime: r.get(2)?,
            device_fp: r.get(3)?,
            public_nkey: r.get(4)?,
            api_key_prefix: r.get(5)?,
            status: DeviceStatus::parse_str(&status_s),
            projects: serde_json::from_str(&projects_s).unwrap_or_default(),
            wire_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
            allow_t3: r.get::<_, i64>(9)? != 0,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_audit_event(
        &self,
        user_id: &str,
        agent_name: &str,
        agent_runtime: &str,
        device_fp: &str,
        key_fp: &str,
        source_ip: &str,
        transport: &str,
        action: &str,
        project: &str,
        payload_sha256: &str,
        bytes: u64,
        tokens: u64,
    ) -> Result<AuditEvent> {
        let ts = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO audit_events (timestamp_utc, user_id, agent_name, agent_runtime, device_fp, key_fp, source_ip, transport, action, project, payload_sha256, bytes, tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                ts,
                user_id,
                agent_name,
                agent_runtime,
                device_fp,
                key_fp,
                source_ip,
                transport,
                action,
                project,
                payload_sha256,
                bytes as i64,
                tokens as i64
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(AuditEvent {
            id,
            timestamp_utc: ts,
            user_id: user_id.to_string(),
            agent_name: agent_name.to_string(),
            agent_runtime: agent_runtime.to_string(),
            device_fp: device_fp.to_string(),
            key_fp: key_fp.to_string(),
            source_ip: source_ip.to_string(),
            transport: transport.to_string(),
            action: action.to_string(),
            project: project.to_string(),
            payload_sha256: payload_sha256.to_string(),
            bytes,
            tokens,
        })
    }

    pub fn list_audit_events(&self, project: Option<&str>, limit: usize) -> Result<Vec<AuditEvent>> {
        let conn = self.conn.lock().unwrap();
        let lim = limit.clamp(1, 500) as i64;
        if let Some(p) = project.filter(|s| !s.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT id, timestamp_utc, user_id, agent_name, agent_runtime, device_fp, key_fp, source_ip, transport, action, project, payload_sha256, bytes, tokens
                 FROM audit_events WHERE project = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![p, lim], Self::row_to_audit)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, timestamp_utc, user_id, agent_name, agent_runtime, device_fp, key_fp, source_ip, transport, action, project, payload_sha256, bytes, tokens
                 FROM audit_events ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![lim], Self::row_to_audit)?;
            Ok(rows.filter_map(|r| r.ok()).collect())
        }
    }

    fn row_to_audit(r: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEvent> {
        Ok(AuditEvent {
            id: r.get(0)?,
            timestamp_utc: r.get(1)?,
            user_id: r.get(2)?,
            agent_name: r.get(3)?,
            agent_runtime: r.get(4)?,
            device_fp: r.get(5)?,
            key_fp: r.get(6)?,
            source_ip: r.get(7)?,
            transport: r.get(8)?,
            action: r.get(9)?,
            project: r.get(10)?,
            payload_sha256: r.get(11)?,
            bytes: r.get::<_, i64>(12)? as u64,
            tokens: r.get::<_, i64>(13)? as u64,
        })
    }
}

pub fn normalize_handle(handle: &str) -> String {
    let trimmed = handle.trim();
    if trimmed.starts_with("#o") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("o") {
        format!("#o{rest}")
    } else {
        format!("#o{trimmed}")
    }
}

/// Words that are in nearly every note. They find nothing and cost the most time.
const FILLER: [&str; 50] = [
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from", "had", "has", "have",
    "how", "i", "in", "is", "it", "may", "not", "of", "on", "or", "our", "that", "the", "their", "this", "to", "was",
    "we", "were", "what", "when", "where", "which", "who", "why", "will", "with", "you", "your", "me", "my", "its", "there",
];

/// Holds for the notes that a `MemoryFilter` lets through. The table is called `o`.
pub(crate) const NARROW: &str = "(:types = '' OR instr(',' || LOWER(:types) || ',', ',' || LOWER(o.type) || ',') > 0)
     AND (:file = '' OR instr(LOWER(o.files_read || o.files_modified), LOWER(:file)) > 0)
     AND o.created_at_epoch BETWEEN :since AND :until
     AND (:sessions = 'null' OR o.memory_session_id IN (SELECT value FROM json_each(:sessions)))";

/// The fixed rules note each file that was read. The summary of the session is made from that, in a list it only is in the way.
pub(crate) const SHOWN: &str = "NOT (COALESCE(o.subtitle, '') LIKE 'tool=%' AND o.title LIKE 'Read %')";

/// The columns for `row_to_search_item`.
pub(crate) const ITEM: &str = "o.id, o.type, o.title, o.agent_name, o.narrative, o.facts, o.created_at_epoch, o.memory_session_id";

/// The words of a question that are worth searching for.
pub fn search_words(raw: &str) -> Vec<String> {
    let words: Vec<String> = raw
        .split_whitespace()
        .map(|word| word.chars().filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect())
        .filter(|word: &String| !word.is_empty())
        .collect();
    let only_filler = words.iter().all(|w| FILLER.contains(&w.to_lowercase().as_str()));
    words.into_iter().filter(|w| only_filler || !FILLER.contains(&w.to_lowercase().as_str())).collect()
}

fn sanitize_fts_query(raw: &str) -> String {
    search_words(raw).iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" OR ")
}

const SQLITE_PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";

pub fn is_plaintext_sqlite_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 16];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    &head == SQLITE_PLAIN_HEADER
}

/// Safely migrates an existing plaintext SQLite database to full SQLCipher encryption:
/// 1. Checkpoints WAL cleanly
/// 2. Counts rows in every non-internal table
/// 3. Exports via `sqlcipher_export` to `<path>.enc.tmp`
/// 4. Opens `<path>.enc.tmp` with the SQLCipher key and verifies 100% row-count parity
/// 5. Moves original to `<path>.plaintext.bak` (`0600`) and atomically renames `<path>.enc.tmp` -> `<path>` (`0600`)
fn migrate_plaintext_file_to_sqlcipher(path: &Path, key_hex: &str) -> Result<()> {
    let tmp_enc = Path::new(&format!("{}.enc.tmp", path.display())).to_path_buf();
    let bak_plain = Path::new(&format!("{}.plaintext.bak", path.display())).to_path_buf();
    let _ = std::fs::remove_file(&tmp_enc);

    let table_counts: Vec<(String, i64)>;
    {
        let src = Connection::open(path)
            .with_context(|| format!("opening plaintext db {} for SQLCipher migration", path.display()))?;
        let _ = src.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

        let mut stmt = src.prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table'
               AND name NOT LIKE 'sqlite_%'
               AND name NOT LIKE '%_fts%'
             ORDER BY name",
        )?;
        let tables: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut counts = Vec::with_capacity(tables.len());
        for t in &tables {
            let safe_t = t.replace('"', "\"\"");
            let cnt: i64 = src.query_row(&format!("SELECT COUNT(*) FROM \"{safe_t}\""), [], |r| r.get(0))?;
            counts.push((t.clone(), cnt));
        }
        table_counts = counts;

        let escaped_tmp = tmp_enc.display().to_string().replace('\'', "''");
        let attach_sql = format!(
            "ATTACH DATABASE '{escaped_tmp}' AS encrypted KEY \"x'{key_hex}'\";
             SELECT sqlcipher_export('encrypted');
             DETACH DATABASE encrypted;"
        );
        src.execute_batch(&attach_sql)
            .context("running sqlcipher_export during plaintext migration")?;
    }

    // Verify 100% row-count parity on the newly encrypted database BEFORE swapping!
    {
        let dst = Connection::open(&tmp_enc)
            .with_context(|| format!("verifying migrated encrypted db {}", tmp_enc.display()))?;
        dst.execute_batch(&format!("PRAGMA key = \"x'{key_hex}'\";"))?;
        for (t, expected) in &table_counts {
            let safe_t = t.replace('"', "\"\"");
            let actual: i64 = dst
                .query_row(&format!("SELECT COUNT(*) FROM \"{safe_t}\""), [], |r| r.get(0))
                .with_context(|| format!("counting migrated rows in table {t}"))?;
            if actual != *expected {
                let _ = std::fs::remove_file(&tmp_enc);
                anyhow::bail!(
                    "SQLCipher migration row count mismatch on table '{t}': expected {expected}, got {actual}"
                );
            }
        }
    }

    // Preserve readable original as `.plaintext.bak` (0600) until the owner confirms deletion
    let _ = std::fs::remove_file(&bak_plain);
    std::fs::rename(path, &bak_plain)
        .with_context(|| format!("backing up plaintext db to {}", bak_plain.display()))?;
    crate::auth::enforce_owner_only_perms(&bak_plain);

    // Clear stale WAL/SHM sidecars from plaintext DB before atomic swap
    let s = path.display().to_string();
    let _ = std::fs::remove_file(format!("{s}-wal"));
    let _ = std::fs::remove_file(format!("{s}-shm"));

    std::fs::rename(&tmp_enc, path)
        .with_context(|| format!("swapping encrypted db into {}", path.display()))?;
    crate::auth::enforce_owner_only_perms(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn task_cas_revision_and_memory_fts_work() {
        let db = SkeinDb::open_in_memory().unwrap();
        let t = db
            .upsert_task(
                "demo",
                &UpsertTaskRequest {
                    id: "S01".into(),
                    sprint: "s1".into(),
                    owner: "Neon-Core".into(),
                    branch: "main".into(),
                    title: "Bootstrap".into(),
                    status: TaskStatus::Pending,
                    sha: String::new(),
                    note: String::new(),
                    depends_on: vec![],
                    scratch_refs: vec![],
                    sort_order: 1,
                    helper: None,
                },
            )
            .unwrap();
        assert_eq!(t.revision, 1);

        // Wrong revision must fail with RevisionConflict
        let err = db
            .update_task(
                "demo",
                "s1",
                "S01",
                &UpdateTaskRequest {
                    status: Some(TaskStatus::InProgress),
                    expected_revision: Some(99),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, DbError::RevisionConflict(1)));

        // Matching revision succeeds
        let updated = db
            .update_task(
                "demo",
                "s1",
                "S01",
                &UpdateTaskRequest {
                    status: Some(TaskStatus::Done),
                    expected_revision: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.revision, 2);

        // 4-table claude-mem flow
        db.upsert_session("sess-1", "demo", "claude-code", "Neon-Core", "fp1", Some("wire NATS"))
            .unwrap();
        let p = db.record_user_prompt("sess-1", "demo", "wire NATS jetstream").unwrap();
        assert_eq!(p.prompt_number, 1);
        let obs = db
            .insert_observation(
                "sess-1",
                "demo",
                "Neon-Core",
                "feature",
                "Wired NATS Object Store scratch pool",
                None,
                &["Default quota is 2GiB".into()],
                "Added live-resizable SCRATCH_POOL bucket",
                &["how-it-works".into()],
                &[],
                &["crates/skein-hub/src/nats.rs".into()],
                Some(1),
                420,
            )
            .unwrap();
        let hits = db.search_memory_index("demo", Some("scratch"), &Default::default(), 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, obs.id);
    }

    #[test]
    fn scratch_eviction_respects_pinned_objects() {
        let db = SkeinDb::open_in_memory().unwrap();
        let future = Utc::now().timestamp() + 3600;
        // Working files (kind="file") are NEVER evicted even if unpinned or past timestamp!
        db.upsert_scratch_meta(&ScratchObject {
            handle: "#o000000".into(),
            project: "demo".into(),
            filename: "design.pdf".into(),
            sha256: "0".repeat(64),
            raw_bytes: 1000,
            stored_bytes: 400,
            task_id: None,
            uploader: "Paul".into(),
            kind: "file".into(),
            pinned: false,
            ttl_secs: 0,
            expires_at_epoch: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .unwrap();
        db.upsert_scratch_meta(&ScratchObject {
            handle: "#o111111".into(),
            project: "demo".into(),
            filename: "pinned.bin".into(),
            sha256: "a".repeat(64),
            raw_bytes: 1000,
            stored_bytes: 500,
            task_id: None,
            uploader: "Neon-Core".into(),
            kind: "overflow".into(),
            pinned: true,
            ttl_secs: 3600,
            expires_at_epoch: future,
            created_at: "2026-01-01T00:00:00Z".into(),
        })
        .unwrap();
        db.upsert_scratch_meta(&ScratchObject {
            handle: "#o222222".into(),
            project: "demo".into(),
            filename: "spill_123.txt".into(),
            sha256: "b".repeat(64),
            raw_bytes: 1000,
            stored_bytes: 600,
            task_id: None,
            uploader: "Neon-Core".into(),
            kind: "overflow".into(),
            pinned: false,
            ttl_secs: 3600,
            expires_at_epoch: future,
            created_at: "2026-01-01T00:01:00Z".into(),
        })
        .unwrap();

        let evicted = db.evict_scratch_to_fit(1000).unwrap();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].handle, "#o222222");
        assert!(db.get_scratch_meta("#o000000").unwrap().is_some(), "working file must never be evicted");
        assert!(db.get_scratch_meta("#o111111").unwrap().is_some());
    }

    #[test]
    fn sqlcipher_encrypts_full_db_preserves_fts5_migrates_plaintext_and_refuses_wrong_key() {
        let tmp = TestDir::new("sqlcipher_t");
        std::fs::create_dir_all(&tmp).unwrap();
        let db_path = tmp.join("skein.sqlite3");
        let canary = "ultra-secret-canary-phrase-99421";

        // 1. Create a legacy plaintext DB with messages + searchable FTS5 observations
        {
            let plain = SkeinDb::open(&db_path).unwrap();
            plain
                .ensure_project("demo", Some("Demo"), WireTier::T1, "")
                .unwrap();
            plain
                .insert_message(
                    "demo",
                    "s1",
                    "Paul",
                    "human",
                    "All",
                    "handoff",
                    "",
                    None,
                    WireTier::T1,
                    &format!("Remember {canary} for launch"),
                    None,
                    8,
                    0,
                    None,
                    None,
                )
                .unwrap();
            let sess = plain
                .upsert_session("cs-1", "demo", "claude", "Claude", "", Some("init"))
                .unwrap();
            plain
                .insert_observation(
                    &sess.memory_session_id,
                    "demo",
                    "Claude",
                    "discovery",
                    &format!("Title about {canary}"),
                    None,
                    &[format!("Fact mentioning {canary}")],
                    "Narrative body",
                    &["security".into()],
                    &[],
                    &[],
                    Some(1),
                    42,
                )
                .unwrap();
        }
        assert!(is_plaintext_sqlite_file(&db_path));

        // 2. Open with `open_encrypted` -> automatically migrates plaintext -> SQLCipher & keeps .plaintext.bak!
        let master = crate::crypto::generate_dek();
        let wrong_master = crate::crypto::generate_dek();
        {
            let enc = SkeinDb::open_encrypted(&db_path, &master).unwrap();
            let msgs = enc.list_messages("demo", Some("s1"), 0, None, 20).unwrap();
            assert_eq!(msgs.len(), 1);
            assert!(msgs[0].text.contains(canary));

            // FTS5 search still works natively inside SQLCipher!
            let hits = enc.search_memory_index("demo", Some(canary), &Default::default(), 10).unwrap();
            assert!(!hits.is_empty(), "FTS5 search must work on SQLCipher DB");
        }

        // Plaintext backup kept until user confirms deletion; live DB has ZERO readable plaintext bytes!
        assert!(tmp.join("skein.sqlite3.plaintext.bak").exists());
        assert!(!is_plaintext_sqlite_file(&db_path));
        let raw_bytes = std::fs::read(&db_path).unwrap();
        assert!(
            !raw_bytes.windows(canary.len()).any(|w| w == canary.as_bytes()),
            "raw encrypted sqlite file must NEVER contain plaintext canary!"
        );

        // 3. Wrong key refuses to start immediately!
        assert!(
            SkeinDb::open_encrypted(&db_path, &wrong_master).is_err(),
            "opening SQLCipher DB with wrong key must fail"
        );

        // 4. Correct key re-opens cleanly!
        let reopened = SkeinDb::open_encrypted(&db_path, &master).unwrap();
        assert_eq!(reopened.list_messages("demo", Some("s1"), 0, None, 20).unwrap().len(), 1);

    }
}
