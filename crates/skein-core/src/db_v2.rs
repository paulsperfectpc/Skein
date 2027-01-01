//! v2.0.0 SQLite Persistence Extensions for `SkeinDb`:
//! `project_agents`, `project_skills`, `skill_revisions`, `project_settings`,
//! `git_snapshots`, `agent_handshakes`, `wake_runners`, `wake_requests`, and Overview queries.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::config::WireTier;
use crate::db::{normalize_handle, DbError, SkeinDb};
use crate::security::sha256_hex;
use crate::skills::{
    build_starter_skills, canonical_runtime, clamp_skill_body, default_display_name,
    fun_token_equivalent, git_overview_to_summary, merge_git_snapshots, quirk_for_agent,
    scrub_git_url, skill_matches_runtime, slugify, starter_skill_for_runtime,
};
use crate::types::*;

impl SkeinDb {
    pub(crate) fn init_v2_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS project_agents (
                project          TEXT NOT NULL,
                runtime          TEXT NOT NULL,
                display_name     TEXT NOT NULL,
                role_hint        TEXT NOT NULL DEFAULT '',
                enabled          INTEGER NOT NULL DEFAULT 1,
                preferred_tier   TEXT NOT NULL DEFAULT 'T1',
                added_at         TEXT NOT NULL,
                PRIMARY KEY (project, runtime)
            );

            CREATE TABLE IF NOT EXISTS project_skills (
                id               TEXT PRIMARY KEY,
                project          TEXT NOT NULL,
                slug             TEXT NOT NULL,
                title            TEXT NOT NULL,
                description      TEXT NOT NULL,
                target_agents    TEXT NOT NULL DEFAULT '["*"]',
                trigger_mode     TEXT NOT NULL DEFAULT 'on_demand',
                file_globs       TEXT NOT NULL DEFAULT '[]',
                body_md          TEXT NOT NULL,
                version          INTEGER NOT NULL DEFAULT 1,
                source           TEXT NOT NULL DEFAULT 'auto_bootstrap',
                pinned           INTEGER NOT NULL DEFAULT 0,
                status           TEXT NOT NULL DEFAULT 'active',
                created_at       TEXT NOT NULL,
                updated_at       TEXT NOT NULL,
                UNIQUE (project, slug)
            );
            CREATE INDEX IF NOT EXISTS idx_skills_proj ON project_skills(project, status, updated_at DESC);

            CREATE TABLE IF NOT EXISTS skill_revisions (
                id               INTEGER PRIMARY KEY AUTOINCREMENT,
                skill_id         TEXT NOT NULL,
                project          TEXT NOT NULL,
                version          INTEGER NOT NULL,
                body_md          TEXT NOT NULL,
                description      TEXT NOT NULL,
                change_reason    TEXT NOT NULL DEFAULT '',
                author           TEXT NOT NULL DEFAULT 'skein-auto',
                created_at       TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_skill_rev ON skill_revisions(skill_id, version DESC);

            CREATE TABLE IF NOT EXISTS project_settings (
                project               TEXT PRIMARY KEY,
                description           TEXT NOT NULL DEFAULT '',
                detected_stack        TEXT NOT NULL DEFAULT '[]',
                skill_evolve_mode     TEXT NOT NULL DEFAULT 'auto',
                sync_agents_md        INTEGER NOT NULL DEFAULT 1,
                auto_bootstrap_skills INTEGER NOT NULL DEFAULT 1,
                wire_tier             TEXT NOT NULL DEFAULT 'T1',
                auto_spill            INTEGER NOT NULL DEFAULT 1,
                git_remote_url        TEXT NOT NULL DEFAULT '',
                git_default_branch    TEXT NOT NULL DEFAULT 'main',
                github_token_ref      TEXT NOT NULL DEFAULT '',
                updated_at            TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS git_snapshots (
                project          TEXT NOT NULL,
                source_id        TEXT NOT NULL,
                agent_name       TEXT NOT NULL DEFAULT '',
                repo_name        TEXT NOT NULL DEFAULT '',
                remote_url       TEXT NOT NULL DEFAULT '',
                default_branch   TEXT NOT NULL DEFAULT 'main',
                current_branch   TEXT NOT NULL DEFAULT '',
                head_sha         TEXT NOT NULL DEFAULT '',
                dirty_modified   INTEGER NOT NULL DEFAULT 0,
                dirty_untracked  INTEGER NOT NULL DEFAULT 0,
                dirty_staged     INTEGER NOT NULL DEFAULT 0,
                ahead            INTEGER NOT NULL DEFAULT 0,
                behind           INTEGER NOT NULL DEFAULT 0,
                branches_json    TEXT NOT NULL DEFAULT '[]',
                commits_json     TEXT NOT NULL DEFAULT '[]',
                prs_json         TEXT NOT NULL DEFAULT '[]',
                updated_at       TEXT NOT NULL,
                PRIMARY KEY (project, source_id)
            );

            CREATE TABLE IF NOT EXISTS agent_handshakes (
                id                TEXT PRIMARY KEY,
                project           TEXT NOT NULL,
                agent_name        TEXT NOT NULL,
                runtime           TEXT NOT NULL,
                surface           TEXT NOT NULL,
                os                TEXT NOT NULL DEFAULT '',
                status            TEXT NOT NULL,
                capabilities_json TEXT NOT NULL DEFAULT '{}',
                passed_json       TEXT NOT NULL DEFAULT '[]',
                missing_json      TEXT NOT NULL DEFAULT '[]',
                created_at        TEXT NOT NULL,
                updated_at        TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_handshakes_proj ON agent_handshakes(project, updated_at DESC);

            CREATE TABLE IF NOT EXISTS wake_runners (
                runner_id        TEXT PRIMARY KEY,
                name             TEXT NOT NULL,
                os               TEXT NOT NULL,
                device_fp        TEXT NOT NULL DEFAULT '',
                projects_json    TEXT NOT NULL DEFAULT '[]',
                agents_json      TEXT NOT NULL DEFAULT '[]',
                transport        TEXT NOT NULL DEFAULT 'nats',
                status           TEXT NOT NULL DEFAULT 'online',
                wake_key_enc     TEXT NOT NULL DEFAULT '',
                last_heartbeat   TEXT NOT NULL,
                created_at       TEXT NOT NULL
            );

            -- An agent asks whether it may use a tool. The owner of its computer answers once, in the chat.
            CREATE TABLE IF NOT EXISTS approvals (
                id               TEXT PRIMARY KEY,
                project          TEXT NOT NULL,
                agent_id         TEXT NOT NULL,
                agent_name       TEXT NOT NULL,
                computer         TEXT NOT NULL,
                device_fp        TEXT NOT NULL,
                session_id       TEXT NOT NULL,
                tool             TEXT NOT NULL,
                detail           TEXT NOT NULL,
                status           TEXT NOT NULL,
                started          INTEGER NOT NULL,
                created_at       TEXT NOT NULL,
                expires_at_epoch INTEGER NOT NULL,
                decided_by       TEXT NOT NULL
            );

            -- Which agents a computer's owner lets messages start, for each project. No row: off.
            CREATE TABLE IF NOT EXISTS agent_switches (
                runner_id TEXT NOT NULL,
                project   TEXT NOT NULL,
                runtime   TEXT NOT NULL,
                is_on     INTEGER NOT NULL,
                PRIMARY KEY (runner_id, project, runtime)
            );

            -- What the owner of a computer chose to start an agent with there. No row, or empty: as the program decides.
            CREATE TABLE IF NOT EXISTS agent_models (
                runner_id TEXT NOT NULL,
                runtime   TEXT NOT NULL,
                model     TEXT NOT NULL DEFAULT '',
                effort    TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (runner_id, runtime)
            );

            -- Who sent a file and from where, as the Hub knew it from the key the call came with. A file a person put there
            -- in the browser, and every file from before 3.3, has no row.
            CREATE TABLE IF NOT EXISTS file_origins (
                handle    TEXT PRIMARY KEY,
                project   TEXT NOT NULL,
                from_json TEXT NOT NULL,
                model     TEXT NOT NULL DEFAULT ''
            );

            -- A file that goes takes what was noted about its sender along, wherever it is deleted: by hand, when its
            -- time is over, or when room is needed. Its handle is made from its content, so the same file added again
            -- later would otherwise show the sender of before.
            CREATE TRIGGER IF NOT EXISTS file_origins_go_with_the_file AFTER DELETE ON scratch_objects
            BEGIN
                DELETE FROM file_origins WHERE handle = OLD.handle;
            END;

            -- What a person decided about other people who want their agents to work, for each project. No row: ask.
            CREATE TABLE IF NOT EXISTS lending (
                project TEXT NOT NULL,
                person  TEXT NOT NULL,
                mode    TEXT NOT NULL,
                PRIMARY KEY (project, person)
            );

            -- A wake that waits for that person's OK, and the answer: once, session, no, ended.
            CREATE TABLE IF NOT EXISTS lend_asks (
                wake_id         TEXT PRIMARY KEY,
                project         TEXT NOT NULL,
                lender          TEXT NOT NULL,
                conversation_id TEXT NOT NULL DEFAULT '',
                answer          TEXT NOT NULL DEFAULT '',
                answered_epoch  INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS wake_requests (
                id                TEXT PRIMARY KEY,
                project           TEXT NOT NULL,
                sprint            TEXT NOT NULL DEFAULT 's1',
                target_agent      TEXT NOT NULL,
                target_agent_id   TEXT NOT NULL DEFAULT '',
                runner_id         TEXT NOT NULL DEFAULT '',
                requested_by      TEXT NOT NULL DEFAULT 'User',
                prompt            TEXT NOT NULL,
                resume_session_id TEXT NOT NULL DEFAULT '',
                fork_session      INTEGER NOT NULL DEFAULT 0,
                conversation_id   TEXT NOT NULL DEFAULT '',
                owner_key         TEXT NOT NULL DEFAULT 'host',
                handoff_context   TEXT NOT NULL DEFAULT '',
                status            TEXT NOT NULL DEFAULT 'queued',
                result_note       TEXT NOT NULL DEFAULT '',
                created_at        TEXT NOT NULL,
                updated_at        TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_wakes_proj ON wake_requests(project, created_at DESC);

            CREATE TABLE IF NOT EXISTS agent_conversations (
                id                  TEXT PRIMARY KEY,
                project             TEXT NOT NULL,
                agent_id            TEXT NOT NULL,
                owner_key           TEXT NOT NULL DEFAULT 'host',
                runtime             TEXT NOT NULL DEFAULT '',
                runner_id           TEXT NOT NULL DEFAULT '',
                tool_session_id     TEXT NOT NULL DEFAULT '',
                state               TEXT NOT NULL DEFAULT 'saved',
                running_json        TEXT NOT NULL DEFAULT '[]',
                started_at          TEXT NOT NULL,
                last_activity_at    TEXT NOT NULL,
                last_activity_epoch INTEGER NOT NULL DEFAULT 0,
                ends_at             TEXT,
                ended_at            TEXT,
                end_reason          TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS idx_conv_active ON agent_conversations(project, agent_id, owner_key, state);
            CREATE INDEX IF NOT EXISTS idx_conv_ends ON agent_conversations(state, ends_at);

            CREATE TABLE IF NOT EXISTS runner_commands (
                id              TEXT PRIMARY KEY,
                project         TEXT NOT NULL,
                agent_id        TEXT NOT NULL,
                owner_key       TEXT NOT NULL DEFAULT 'host',
                runner_id       TEXT NOT NULL,
                action          TEXT NOT NULL,
                conversation_id TEXT NOT NULL DEFAULT '',
                status          TEXT NOT NULL DEFAULT 'pending',
                created_at      TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_rcmd_runner ON runner_commands(runner_id, status, created_at);

            CREATE TABLE IF NOT EXISTS wake_activity_steps (
                wake_id          TEXT NOT NULL,
                project          TEXT NOT NULL,
                n                INTEGER NOT NULL,
                kind             TEXT NOT NULL,
                tool             TEXT NOT NULL DEFAULT '',
                text             TEXT NOT NULL,
                done             INTEGER NOT NULL DEFAULT 0,
                at               TEXT NOT NULL,
                created_at_epoch INTEGER NOT NULL,
                PRIMARY KEY (wake_id, n)
            );
            CREATE INDEX IF NOT EXISTS idx_activity_exp ON wake_activity_steps(created_at_epoch);

            CREATE TABLE IF NOT EXISTS agent_last_seen (
                project          TEXT NOT NULL,
                agent_id         TEXT NOT NULL,
                display_name     TEXT NOT NULL DEFAULT '',
                runtime          TEXT NOT NULL DEFAULT '',
                computer         TEXT NOT NULL DEFAULT '',
                last_session_id  TEXT NOT NULL DEFAULT '',
                last_seen_epoch  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (project, agent_id)
            );

            CREATE TABLE IF NOT EXISTS message_deliveries (
                id                   TEXT PRIMARY KEY,
                message_id           INTEGER NOT NULL,
                project              TEXT NOT NULL,
                sprint               TEXT NOT NULL DEFAULT 's1',
                agent_id             TEXT NOT NULL,
                status               TEXT NOT NULL DEFAULT 'delivered',
                wake_id              TEXT,
                fallback_after_epoch INTEGER,
                created_at           TEXT NOT NULL,
                updated_at           TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_deliveries_agent ON message_deliveries(project, agent_id, status);
            CREATE INDEX IF NOT EXISTS idx_deliveries_fallback ON message_deliveries(status, fallback_after_epoch);

            CREATE TABLE IF NOT EXISTS project_invites (
                id                TEXT PRIMARY KEY,
                project           TEXT NOT NULL,
                label             TEXT NOT NULL,
                token_prefix      TEXT NOT NULL,
                token_hash        TEXT UNIQUE NOT NULL,
                scopes_json       TEXT NOT NULL,
                wire_tier         TEXT NOT NULL DEFAULT 'T1',
                max_uses          INTEGER NOT NULL DEFAULT 0,
                use_count         INTEGER NOT NULL DEFAULT 0,
                expires_at        TEXT,
                revoked_at        TEXT,
                last_used_at      TEXT,
                created_by        TEXT NOT NULL DEFAULT 'Host',
                created_at        TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_invites_proj ON project_invites(project, created_at DESC);

            CREATE TABLE IF NOT EXISTS project_keys (
                project           TEXT PRIMARY KEY,
                enabled           INTEGER NOT NULL DEFAULT 0,
                key_fingerprint   TEXT NOT NULL DEFAULT '',
                wrapped_dek_b64   TEXT NOT NULL DEFAULT '',
                created_at        TEXT NOT NULL,
                updated_at        TEXT NOT NULL
            );
            "#,
        )?;
        // Additive column migrations for existing v2.0/v2.1 databases (idempotent).
        let _ = conn.execute(
            "ALTER TABLE wake_runners ADD COLUMN wake_key_enc TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute("ALTER TABLE wake_runners ADD COLUMN version TEXT NOT NULL DEFAULT '?'", []);
        let _ = conn.execute(
            "ALTER TABLE wake_requests ADD COLUMN target_agent_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE wake_requests ADD COLUMN fork_session INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE wake_requests ADD COLUMN conversation_id TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE wake_requests ADD COLUMN owner_key TEXT NOT NULL DEFAULT 'host'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE wake_requests ADD COLUMN handoff_context TEXT NOT NULL DEFAULT ''",
            [],
        );
        // Empty for messages from before: nobody knows who asked, so nothing starts for them by itself.
        let _ = conn.execute(
            "ALTER TABLE message_deliveries ADD COLUMN owner_key TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = conn.execute("ALTER TABLE message_deliveries ADD COLUMN checked_person TEXT NOT NULL DEFAULT ''", []);
        let _ = conn.execute("ALTER TABLE project_settings ADD COLUMN repo_label TEXT NOT NULL DEFAULT ''", []);

        Ok(())
    }

    // ---------- Project Settings ----------

    pub fn get_project_settings(&self, project: &str) -> Result<ProjectSettings> {
        let proj = self.ensure_project(project, None, WireTier::T1, "")?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO project_settings
             (project, wire_tier, updated_at) VALUES (?1, ?2, ?3)",
            params![project, proj.wire_tier.as_str(), now],
        )?;
        let row = conn.query_row(
            "SELECT description, detected_stack, skill_evolve_mode, sync_agents_md,
                    auto_bootstrap_skills, wire_tier, auto_spill, git_remote_url,
                    git_default_branch, github_token_ref, updated_at, repo_label
             FROM project_settings WHERE project = ?1",
            params![project],
            |r| {
                let stack_s: String = r.get(1)?;
                let tier_s: String = r.get(5)?;
                let tok_ref: String = r.get(9)?;
                Ok(ProjectSettings {
                    project: project.to_string(),
                    name: proj.name.clone(),
                    default_sprint: proj.default_sprint.clone(),
                    description: r.get(0)?,
                    detected_stack: serde_json::from_str(&stack_s).unwrap_or_default(),
                    skill_evolve_mode: r.get(2)?,
                    sync_agents_md: r.get::<_, i64>(3)? != 0,
                    auto_bootstrap_skills: r.get::<_, i64>(4)? != 0,
                    wire_tier: WireTier::parse_str(&tier_s).unwrap_or(proj.wire_tier),
                    auto_spill: r.get::<_, i64>(6)? != 0,
                    git_remote_url: r.get(7)?,
                    git_default_branch: r.get(8)?,
                    github_token_configured: !tok_ref.is_empty(),
                    repo_label: r.get(11)?,
                    updated_at: r.get(10)?,
                })
            },
        )?;
        Ok(row)
    }

    pub fn update_project_settings(
        &self,
        project: &str,
        req: &UpdateProjectSettingsRequest,
        github_token_ref_override: Option<Option<String>>,
    ) -> Result<ProjectSettings> {
        let mut cur = self.get_project_settings(project)?;
        if let Some(n) = &req.name {
            if !n.trim().is_empty() {
                cur.name = n.trim().to_string();
            }
        }
        if let Some(sp) = &req.default_sprint {
            if !sp.trim().is_empty() {
                cur.default_sprint = sp.trim().to_string();
            }
        }
        if let Some(d) = &req.description {
            cur.description = d.clone();
        }
        if let Some(st) = &req.detected_stack {
            cur.detected_stack = st.clone();
        }
        if let Some(mode) = &req.skill_evolve_mode {
            let m = mode.trim().to_ascii_lowercase();
            if matches!(m.as_str(), "auto" | "suggest" | "manual") {
                cur.skill_evolve_mode = m;
            }
        }
        if let Some(v) = req.sync_agents_md {
            cur.sync_agents_md = v;
        }
        if let Some(v) = req.auto_bootstrap_skills {
            cur.auto_bootstrap_skills = v;
        }
        if let Some(t) = req.wire_tier {
            cur.wire_tier = t;
        }
        if let Some(v) = req.auto_spill {
            cur.auto_spill = v;
        }
        if let Some(u) = &req.git_remote_url {
            cur.git_remote_url = scrub_git_url(u);
        }
        if let Some(b) = &req.git_default_branch {
            if !b.trim().is_empty() {
                cur.git_default_branch = b.trim().to_string();
            }
        }

        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE projects SET name = ?1, default_sprint = ?2, wire_tier = ?3 WHERE slug = ?4",
                params![cur.name, cur.default_sprint, cur.wire_tier.as_str(), project],
            )?;
            let stack_json = serde_json::to_string(&cur.detected_stack)?;
            if let Some(tok_ref_opt) = github_token_ref_override {
                let tok_val = tok_ref_opt.unwrap_or_default();
                conn.execute(
                    "UPDATE project_settings SET
                        description = ?1, detected_stack = ?2, skill_evolve_mode = ?3,
                        sync_agents_md = ?4, auto_bootstrap_skills = ?5, wire_tier = ?6,
                        auto_spill = ?7, git_remote_url = ?8, git_default_branch = ?9,
                        github_token_ref = ?10, updated_at = ?11
                     WHERE project = ?12",
                    params![
                        cur.description,
                        stack_json,
                        cur.skill_evolve_mode,
                        if cur.sync_agents_md { 1 } else { 0 },
                        if cur.auto_bootstrap_skills { 1 } else { 0 },
                        cur.wire_tier.as_str(),
                        if cur.auto_spill { 1 } else { 0 },
                        cur.git_remote_url,
                        cur.git_default_branch,
                        tok_val,
                        now,
                        project
                    ],
                )?;
            } else {
                conn.execute(
                    "UPDATE project_settings SET
                        description = ?1, detected_stack = ?2, skill_evolve_mode = ?3,
                        sync_agents_md = ?4, auto_bootstrap_skills = ?5, wire_tier = ?6,
                        auto_spill = ?7, git_remote_url = ?8, git_default_branch = ?9,
                        updated_at = ?10
                     WHERE project = ?11",
                    params![
                        cur.description,
                        stack_json,
                        cur.skill_evolve_mode,
                        if cur.sync_agents_md { 1 } else { 0 },
                        if cur.auto_bootstrap_skills { 1 } else { 0 },
                        cur.wire_tier.as_str(),
                        if cur.auto_spill { 1 } else { 0 },
                        cur.git_remote_url,
                        cur.git_default_branch,
                        now,
                        project
                    ],
                )?;
            }
        }
        // The owner's own word for the place the repo lives at. Short, and one line.
        if let Some(label) = &req.repo_label {
            let label: String = label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(24).collect();
            self.conn.lock().unwrap().execute("UPDATE project_settings SET repo_label = ?2 WHERE project = ?1", params![project, label])?;
        }
        self.get_project_settings(project)
    }

    // ---------- Project Agents Roster (Seamless Carryover) ----------

    pub fn list_project_agents(&self, project: &str) -> Result<Vec<ProjectAgent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, runtime, display_name, role_hint, enabled, preferred_tier, added_at
             FROM project_agents WHERE project = ?1 ORDER BY added_at ASC, runtime ASC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            let tier_s: String = r.get(5)?;
            Ok(ProjectAgent {
                project: r.get(0)?,
                agent_id: String::new(),
                runtime: r.get(1)?,
                display_name: r.get(2)?,
                computer: String::new(),
                configured: true,
                state: "offline".to_string(),
                last_seen_at: None,
                last_session_id: None,
                runner_id: None,
                conversation: None,
                role_hint: r.get(3)?,
                enabled: r.get::<_, i64>(4)? != 0,
                preferred_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
                presence_status: "offline".to_string(),
                runner_online: false,
                connect_again: false,
                turned_off: false,
                listening: false,
                undecided: false,
                activity: None,
                model: String::new(),
                effort: String::new(),
                mine: false,
                added_at: r.get(6)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn upsert_project_agent(
        &self,
        project: &str,
        input: &ProjectAgentInput,
    ) -> Result<(ProjectAgent, Vec<ProjectSkill>)> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let canon = canonical_runtime(&input.runtime);
        let display = input
            .display_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_display_name(&canon));
        let role_hint = input.role_hint.clone().unwrap_or_default();
        let tier = input.preferred_tier.unwrap_or(WireTier::T1);
        let now = Utc::now().to_rfc3339();

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO project_agents (project, runtime, display_name, role_hint, enabled, preferred_tier, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(project, runtime) DO UPDATE SET
                   display_name = excluded.display_name,
                   role_hint = excluded.role_hint,
                   enabled = excluded.enabled,
                   preferred_tier = excluded.preferred_tier",
                params![
                    project,
                    canon,
                    display,
                    role_hint,
                    if input.enabled { 1 } else { 0 },
                    tier.as_str(),
                    now
                ],
            )?;
        }

        // Auto-add dedicated starter playbook for this runtime if enabled & not already present!
        let mut added_skills = Vec::new();
        if input.enabled {
            let existing_slugs: HashSet<String> = self
                .list_skills(project, None, None)?
                .into_iter()
                .map(|s| s.slug)
                .collect();
            if let Some(starter) = starter_skill_for_runtime(project, &canon) {
                let slug = starter.slug.clone().unwrap_or_else(|| slugify(&starter.title));
                if !existing_slugs.contains(&slug) {
                    if let Ok(sk) = self.create_skill(project, &starter) {
                        added_skills.push(sk);
                    }
                }
            }
        }

        let agent = self
            .list_project_agents(project)?
            .into_iter()
            .find(|a| a.runtime == canon)
            .unwrap_or(ProjectAgent {
                project: project.to_string(),
                agent_id: String::new(),
                runtime: canon,
                display_name: display,
                computer: String::new(),
                configured: true,
                state: "offline".to_string(),
                last_seen_at: None,
                last_session_id: None,
                runner_id: None,
                conversation: None,
                role_hint,
                enabled: input.enabled,
                preferred_tier: tier,
                presence_status: "offline".to_string(),
                runner_online: false,
                connect_again: false,
                turned_off: false,
                listening: false,
                undecided: false,
                activity: None,
                model: String::new(),
                effort: String::new(),
                mine: false,
                added_at: now,
            });
        Ok((agent, added_skills))
    }

    pub fn replace_project_agents(
        &self,
        project: &str,
        inputs: &[ProjectAgentInput],
    ) -> Result<(Vec<ProjectAgent>, Vec<ProjectSkill>)> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let keep: HashSet<String> = inputs
            .iter()
            .map(|i| canonical_runtime(&i.runtime))
            .collect();
        // Remove unselected runtimes without touching ANY tasks, messages, memory, scratch, or universal skills!
        {
            let existing = self.list_project_agents(project)?;
            let conn = self.conn.lock().unwrap();
            for a in existing {
                if !keep.contains(&a.runtime) {
                    conn.execute(
                        "DELETE FROM project_agents WHERE project = ?1 AND runtime = ?2",
                        params![project, a.runtime],
                    )?;
                }
            }
        }
        let mut skills_added = Vec::new();
        for inp in inputs {
            let (_a, mut sk) = self.upsert_project_agent(project, inp)?;
            skills_added.append(&mut sk);
        }
        Ok((self.list_project_agents(project)?, skills_added))
    }

    pub fn remove_project_agent(&self, project: &str, runtime: &str) -> Result<Vec<ProjectAgent>> {
        let canon = canonical_runtime(runtime);
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "DELETE FROM project_agents WHERE project = ?1 AND runtime = ?2",
                params![project, canon],
            )?;
        }
        self.list_project_agents(project)
    }

    // ---------- Canonical Project Skills & Revisions ----------

    pub fn list_skills(
        &self,
        project: &str,
        agent_filter: Option<&str>,
        status_filter: Option<&str>,
    ) -> Result<Vec<ProjectSkill>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, slug, title, description, target_agents, trigger_mode,
                    file_globs, body_md, version, source, pinned, status, created_at, updated_at
             FROM project_skills WHERE project = ?1
             ORDER BY CASE WHEN trigger_mode = 'always_on' THEN 0 ELSE 1 END, updated_at DESC",
        )?;
        let rows = stmt.query_map(params![project], row_to_skill)?;
        let mut out = Vec::new();
        for sk in rows.flatten() {
            if let Some(st) = status_filter.filter(|s| !s.trim().is_empty() && *s != "all") {
                if !sk.status.eq_ignore_ascii_case(st) {
                    continue;
                }
            }
            if let Some(ag) = agent_filter.filter(|s| !s.trim().is_empty() && *s != "all") {
                if !skill_matches_runtime(&sk, ag) {
                    continue;
                }
            }
            out.push(sk);
        }
        Ok(out)
    }

    pub fn get_skill(&self, project: &str, id_or_slug: &str) -> Result<Option<ProjectSkill>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, project, slug, title, description, target_agents, trigger_mode,
                        file_globs, body_md, version, source, pinned, status, created_at, updated_at
                 FROM project_skills WHERE project = ?1 AND (id = ?2 OR slug = ?2)",
                params![project, id_or_slug],
                row_to_skill,
            )
            .optional()?;
        Ok(row)
    }

    pub fn create_skill(&self, project: &str, req: &CreateSkillRequest) -> Result<ProjectSkill> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let slug = req
            .slug
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(slugify)
            .unwrap_or_else(|| slugify(&req.title));
        let id = format!("sk_{}", &sha256_hex(format!("{project}:{slug}").as_bytes())[..8]);
        let now = Utc::now().to_rfc3339();
        let body = clamp_skill_body(&req.body_md);
        let targets: Vec<String> = if req.target_agents.is_empty() {
            vec!["*".to_string()]
        } else {
            req.target_agents
                .iter()
                .map(|t| if t == "*" { "*".to_string() } else { canonical_runtime(t) })
                .collect()
        };
        let trigger = match req.trigger_mode.as_str() {
            "always_on" | "on_demand" | "file_glob" => req.trigger_mode.clone(),
            _ => "on_demand".to_string(),
        };
        let source = req
            .source
            .clone()
            .unwrap_or_else(|| "user_edited".to_string());
        let status = req.status.clone().unwrap_or_else(|| "active".to_string());
        let author = req.author.clone().unwrap_or_else(|| "user".to_string());
        let reason = req
            .change_reason
            .clone()
            .unwrap_or_else(|| "Initial version".to_string());

        let targets_json = serde_json::to_string(&targets)?;
        let globs_json = serde_json::to_string(&req.file_globs)?;

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO project_skills
                 (id, project, slug, title, description, target_agents, trigger_mode, file_globs,
                  body_md, version, source, pinned, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, 0, ?11, ?12, ?12)",
                params![
                    id,
                    project,
                    slug,
                    req.title.trim(),
                    req.description.trim(),
                    targets_json,
                    trigger,
                    globs_json,
                    body,
                    source,
                    status,
                    now
                ],
            )?;
            conn.execute(
                "INSERT INTO skill_revisions (skill_id, project, version, body_md, description, change_reason, author, created_at)
                 VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7)",
                params![id, project, body, req.description.trim(), reason, author, now],
            )?;
        }

        self.get_skill(project, &id)?
            .ok_or_else(|| anyhow::anyhow!("failed to read created skill"))
    }

    pub fn update_skill(
        &self,
        project: &str,
        id_or_slug: &str,
        req: &UpdateSkillRequest,
    ) -> std::result::Result<ProjectSkill, DbError> {
        let mut cur = self
            .get_skill(project, id_or_slug)?
            .ok_or_else(|| DbError::NotFound(format!("skill '{id_or_slug}' not found")))?;

        let mut content_changed = false;
        if let Some(t) = &req.title {
            if !t.trim().is_empty() {
                cur.title = t.trim().to_string();
            }
        }
        if let Some(d) = &req.description {
            if d.trim() != cur.description {
                cur.description = d.trim().to_string();
                content_changed = true;
            }
        }
        if let Some(ta) = &req.target_agents {
            cur.target_agents = if ta.is_empty() {
                vec!["*".to_string()]
            } else {
                ta.iter()
                    .map(|t| if t == "*" { "*".to_string() } else { canonical_runtime(t) })
                    .collect()
            };
        }
        if let Some(tm) = &req.trigger_mode {
            if matches!(tm.as_str(), "always_on" | "on_demand" | "file_glob") {
                cur.trigger_mode = tm.clone();
            }
        }
        if let Some(g) = &req.file_globs {
            cur.file_globs = g.clone();
        }
        if let Some(b) = &req.body_md {
            let clamped = clamp_skill_body(b);
            if clamped != cur.body_md {
                cur.body_md = clamped;
                content_changed = true;
            }
        }
        if let Some(p) = req.pinned {
            cur.pinned = p;
        }
        if let Some(st) = &req.status {
            if matches!(st.as_str(), "active" | "proposed" | "archived") {
                cur.status = st.clone();
            }
        }

        let author = req.author.clone().unwrap_or_else(|| "user".to_string());
        let reason = req
            .change_reason
            .clone()
            .unwrap_or_else(|| "Updated skill".to_string());
        let now = Utc::now().to_rfc3339();

        if content_changed {
            cur.version += 1;
            if author == "user" {
                cur.source = "user_edited".to_string();
            } else if author == "skein-auto" {
                cur.source = "auto_evolved".to_string();
            } else {
                cur.source = "agent_proposed".to_string();
            }
        }

        let targets_json =
            serde_json::to_string(&cur.target_agents).map_err(anyhow::Error::from)?;
        let globs_json = serde_json::to_string(&cur.file_globs).map_err(anyhow::Error::from)?;

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE project_skills SET
                    title = ?1, description = ?2, target_agents = ?3, trigger_mode = ?4,
                    file_globs = ?5, body_md = ?6, version = ?7, source = ?8, pinned = ?9,
                    status = ?10, updated_at = ?11
                 WHERE id = ?12 AND project = ?13",
                params![
                    cur.title,
                    cur.description,
                    targets_json,
                    cur.trigger_mode,
                    globs_json,
                    cur.body_md,
                    cur.version,
                    cur.source,
                    if cur.pinned { 1 } else { 0 },
                    cur.status,
                    now,
                    cur.id,
                    project
                ],
            )
            .map_err(anyhow::Error::from)?;

            if content_changed {
                conn.execute(
                    "INSERT INTO skill_revisions (skill_id, project, version, body_md, description, change_reason, author, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        cur.id,
                        project,
                        cur.version,
                        cur.body_md,
                        cur.description,
                        reason,
                        author,
                        now
                    ],
                )
                .map_err(anyhow::Error::from)?;
            }
        }

        cur.updated_at = now;
        Ok(cur)
    }

    pub fn delete_skill(&self, project: &str, id_or_slug: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM project_skills WHERE project = ?1 AND (id = ?2 OR slug = ?2)",
            params![project, id_or_slug],
        )?;
        Ok(n > 0)
    }

    pub fn list_skill_revisions(
        &self,
        project: &str,
        id_or_slug: &str,
    ) -> std::result::Result<Vec<SkillRevision>, DbError> {
        let skill = self
            .get_skill(project, id_or_slug)?
            .ok_or_else(|| DbError::NotFound(format!("skill '{id_or_slug}' not found")))?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, skill_id, project, version, body_md, description, change_reason, author, created_at
                 FROM skill_revisions WHERE skill_id = ?1 ORDER BY version DESC, id DESC",
            )
            .map_err(anyhow::Error::from)?;
        let rows = stmt
            .query_map(params![skill.id], |r| {
                Ok(SkillRevision {
                    id: r.get(0)?,
                    skill_id: r.get(1)?,
                    project: r.get(2)?,
                    version: r.get(3)?,
                    body_md: r.get(4)?,
                    description: r.get(5)?,
                    change_reason: r.get(6)?,
                    author: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })
            .map_err(anyhow::Error::from)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn revert_skill(
        &self,
        project: &str,
        id_or_slug: &str,
        target_version: i64,
        author: &str,
    ) -> std::result::Result<ProjectSkill, DbError> {
        let revs = self.list_skill_revisions(project, id_or_slug)?;
        let target = revs
            .into_iter()
            .find(|r| r.version == target_version)
            .ok_or_else(|| DbError::NotFound(format!("revision v{target_version} not found")))?;
        self.update_skill(
            project,
            id_or_slug,
            &UpdateSkillRequest {
                description: Some(target.description),
                body_md: Some(target.body_md),
                status: Some("active".to_string()),
                change_reason: Some(format!("Reverted to v{target_version}")),
                author: Some(author.to_string()),
                ..Default::default()
            },
        )
    }

    /// Bootstraps starter skills for a project + its configured agents (idempotent unless `force=true`).
    pub fn bootstrap_project_skills(
        &self,
        project: &str,
        detected_stack: &[String],
        description: Option<&str>,
        force: bool,
    ) -> Result<(Vec<ProjectSkill>, usize)> {
        let mut settings = self.get_project_settings(project)?;
        if !detected_stack.is_empty() || description.is_some() {
            settings = self.update_project_settings(
                project,
                &UpdateProjectSettingsRequest {
                    description: description.map(str::to_string),
                    detected_stack: if detected_stack.is_empty() {
                        None
                    } else {
                        Some(detected_stack.to_vec())
                    },
                    ..Default::default()
                },
                None,
            )?;
        }

        let mut created = 0usize;
        let mut agents = self.list_project_agents(project)?;
        if agents.is_empty() {
            for rt in ["claude", "gemini"] {
                if let Ok((_a, added)) = self.upsert_project_agent(
                    project,
                    &ProjectAgentInput {
                        runtime: rt.to_string(),
                        display_name: None,
                        role_hint: None,
                        enabled: true,
                        preferred_tier: Some(settings.wire_tier),
                    },
                ) {
                    created += added.len();
                }
            }
            agents = self.list_project_agents(project)?;
        }
        let active_rts: Vec<String> = agents
            .iter()
            .filter(|a| a.enabled)
            .map(|a| a.runtime.clone())
            .collect();

        let starters = build_starter_skills(
            project,
            &settings.description,
            &settings.detected_stack,
            &active_rts,
        );

        let existing = self.list_skills(project, None, None)?;
        let existing_by_slug: BTreeMap<String, ProjectSkill> =
            existing.into_iter().map(|s| (s.slug.clone(), s)).collect();

        for st in starters {
            let slug = st.slug.clone().unwrap_or_else(|| slugify(&st.title));
            if let Some(prev) = existing_by_slug.get(&slug) {
                if force && !prev.pinned {
                    let _ = self.update_skill(
                        project,
                        &prev.id,
                        &UpdateSkillRequest {
                            title: Some(st.title),
                            description: Some(st.description),
                            body_md: Some(st.body_md),
                            status: Some("active".to_string()),
                            change_reason: Some("Regenerated starter skill pack".to_string()),
                            author: Some("skein-auto".to_string()),
                            ..Default::default()
                        },
                    );
                    created += 1;
                }
            } else if self.create_skill(project, &st).is_ok() {
                created += 1;
            }
        }

        Ok((self.list_skills(project, None, None)?, created))
    }

    // ---------- Client-Pushed Git Snapshots ----------

    pub fn upsert_git_snapshot(
        &self,
        project: &str,
        input: &GitSnapshotInput,
    ) -> Result<GitOverview> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let now = Utc::now().to_rfc3339();
        let clean_remote = scrub_git_url(&input.remote_url);
        let branches_json = serde_json::to_string(&input.branches)?;
        let commits_json = serde_json::to_string(&input.commits)?;
        let prs_json = serde_json::to_string(&input.prs)?;

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO git_snapshots
                 (project, source_id, agent_name, repo_name, remote_url, default_branch,
                  current_branch, head_sha, dirty_modified, dirty_untracked, dirty_staged,
                  ahead, behind, branches_json, commits_json, prs_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(project, source_id) DO UPDATE SET
                  agent_name = excluded.agent_name,
                  repo_name = excluded.repo_name,
                  remote_url = excluded.remote_url,
                  default_branch = excluded.default_branch,
                  current_branch = excluded.current_branch,
                  head_sha = excluded.head_sha,
                  dirty_modified = excluded.dirty_modified,
                  dirty_untracked = excluded.dirty_untracked,
                  dirty_staged = excluded.dirty_staged,
                  ahead = excluded.ahead,
                  behind = excluded.behind,
                  branches_json = excluded.branches_json,
                  commits_json = excluded.commits_json,
                  prs_json = CASE WHEN excluded.prs_json != '[]' THEN excluded.prs_json ELSE git_snapshots.prs_json END,
                  updated_at = excluded.updated_at",
                params![
                    project,
                    input.source_id.trim(),
                    input.agent_name.trim(),
                    input.repo_name.trim(),
                    clean_remote,
                    if input.default_branch.is_empty() {
                        "main"
                    } else {
                        input.default_branch.as_str()
                    },
                    input.current_branch.trim(),
                    input.head_sha.trim(),
                    input.dirty_modified,
                    input.dirty_untracked,
                    input.dirty_staged,
                    input.ahead,
                    input.behind,
                    branches_json,
                    commits_json,
                    prs_json,
                    now
                ],
            )?;
        }

        // Persist remote_url into project_settings if unset
        if !clean_remote.is_empty() {
            let settings = self.get_project_settings(project)?;
            if settings.git_remote_url.is_empty() {
                let _ = self.update_project_settings(
                    project,
                    &UpdateProjectSettingsRequest {
                        git_remote_url: Some(clean_remote),
                        git_default_branch: if input.default_branch.is_empty() {
                            None
                        } else {
                            Some(input.default_branch.clone())
                        },
                        ..Default::default()
                    },
                    None,
                );
            }
        }

        self.get_git_overview(project)
    }

    pub fn list_git_snapshots(&self, project: &str) -> Result<Vec<GitSnapshotRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, source_id, agent_name, repo_name, remote_url, default_branch,
                    current_branch, head_sha, dirty_modified, dirty_untracked, dirty_staged,
                    ahead, behind, branches_json, commits_json, prs_json, updated_at
             FROM git_snapshots WHERE project = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            let b_s: String = r.get(13)?;
            let c_s: String = r.get(14)?;
            let p_s: String = r.get(15)?;
            Ok(GitSnapshotRecord {
                project: r.get(0)?,
                source_id: r.get(1)?,
                agent_name: r.get(2)?,
                repo_name: r.get(3)?,
                remote_url: r.get(4)?,
                default_branch: r.get(5)?,
                current_branch: r.get(6)?,
                head_sha: r.get(7)?,
                dirty_modified: r.get(8)?,
                dirty_untracked: r.get(9)?,
                dirty_staged: r.get(10)?,
                ahead: r.get(11)?,
                behind: r.get(12)?,
                branches: serde_json::from_str(&b_s).unwrap_or_default(),
                commits: serde_json::from_str(&c_s).unwrap_or_default(),
                prs: serde_json::from_str(&p_s).unwrap_or_default(),
                updated_at: r.get(16)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_git_overview(&self, project: &str) -> Result<GitOverview> {
        let settings = self.get_project_settings(project)?;
        let snaps = self.list_git_snapshots(project)?;
        let mut overview = merge_git_snapshots(project, &settings.git_remote_url, &settings.git_default_branch, &snaps);
        // The address the owner typed counts before the one a computer reported, as for the link to the repo.
        let address = if settings.git_remote_url.is_empty() { &overview.remote_url } else { &settings.git_remote_url };
        overview.service = crate::skills::repo_service(address).to_string();
        overview.label = [settings.repo_label.as_str(), overview.service.as_str(), "Repo"].into_iter().find(|w| !w.is_empty()).unwrap_or("Repo").to_string();
        Ok(overview)
    }

    // ---------- Agent Handshakes ----------

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_handshake(
        &self,
        project: &str,
        agent_name: &str,
        runtime: &str,
        surface: &str,
        os: &str,
        status: &str,
        capabilities: &HandshakeCapabilities,
        passed: &[HandshakeCheckPassed],
        missing: &[HandshakeMissingItem],
    ) -> Result<HandshakeRecord> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let key = format!("{project}:{}:{}", agent_name.to_ascii_lowercase(), runtime.to_ascii_lowercase());
        let id = format!("hs_{}", &sha256_hex(key.as_bytes())[..10]);
        let now = Utc::now().to_rfc3339();
        let cap_json = serde_json::to_string(capabilities)?;
        let passed_json = serde_json::to_string(passed)?;
        let missing_json = serde_json::to_string(missing)?;

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO agent_handshakes
                 (id, project, agent_name, runtime, surface, os, status,
                  capabilities_json, passed_json, missing_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
                 ON CONFLICT(id) DO UPDATE SET
                  surface = excluded.surface,
                  os = excluded.os,
                  status = excluded.status,
                  capabilities_json = excluded.capabilities_json,
                  passed_json = excluded.passed_json,
                  missing_json = excluded.missing_json,
                  updated_at = excluded.updated_at",
                params![
                    id,
                    project,
                    agent_name,
                    runtime,
                    surface,
                    os,
                    status,
                    cap_json,
                    passed_json,
                    missing_json,
                    now
                ],
            )?;
        }

        Ok(HandshakeRecord {
            id,
            project: project.to_string(),
            agent_name: agent_name.to_string(),
            runtime: runtime.to_string(),
            surface: surface.to_string(),
            os: os.to_string(),
            status: status.to_string(),
            passed: passed.to_vec(),
            missing: missing.to_vec(),
            updated_at: now,
        })
    }

    /// What the agent with this key said about itself. `None` when it is connected already, or not an agent's key.
    pub fn unfinished_agent(&self, project: &str, device_fp: &str) -> Result<Option<HandshakeRequest>> {
        let conn = self.conn.lock().unwrap();
        let found = conn
            .query_row(
                "SELECT d.device_name, d.agent_runtime, h.surface, h.os, h.status, h.capabilities_json
                 FROM devices d LEFT JOIN agent_handshakes h
                   ON h.project = ?1 AND LOWER(h.agent_name) = LOWER(d.device_name) AND LOWER(h.runtime) = LOWER(d.agent_runtime)
                 WHERE d.device_fp = ?2",
                params![project, device_fp],
                |r| {
                    let status: Option<String> = r.get(4)?;
                    let capabilities: Option<String> = r.get(5)?;
                    let req = HandshakeRequest {
                        project: project.to_string(),
                        agent_name: r.get(0)?,
                        runtime: r.get(1)?,
                        surface: r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "app".to_string()),
                        os: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        capabilities: capabilities.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default(),
                        code: None,
                    };
                    Ok((status, req))
                },
            )
            .optional()?;
        Ok(found.filter(|(status, _)| !status.as_deref().is_some_and(|s| s.starts_with("ready"))).map(|(_, req)| req))
    }

    pub fn list_handshakes(&self, project: &str) -> Result<Vec<HandshakeRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, agent_name, runtime, surface, os, status,
                    passed_json, missing_json, updated_at
             FROM agent_handshakes WHERE project = ?1 ORDER BY updated_at DESC LIMIT 25",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            let p_s: String = r.get(7)?;
            let m_s: String = r.get(8)?;
            Ok(HandshakeRecord {
                id: r.get(0)?,
                project: r.get(1)?,
                agent_name: r.get(2)?,
                runtime: r.get(3)?,
                surface: r.get(4)?,
                os: r.get(5)?,
                status: r.get(6)?,
                passed: serde_json::from_str(&p_s).unwrap_or_default(),
                missing: serde_json::from_str(&m_s).unwrap_or_default(),
                updated_at: r.get(9)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    // ---------- Outbound `skein runner` & Wake Requests ----------

    /// Seals and persists a per-runner wake signing key (`skn_wk_...`) under the Hub master key.
    pub fn set_runner_wake_key(
        &self,
        runner_id: &str,
        master_key: &[u8; 32],
        wake_key: &str,
        name_hint: Option<&str>,
        device_fp_hint: Option<&str>,
    ) -> Result<()> {
        let sealed = crate::crypto::seal_text(master_key, wake_key.trim())?;
        let now = Utc::now().to_rfc3339();
        let name = name_hint.filter(|s| !s.trim().is_empty()).unwrap_or(runner_id);
        let fp = device_fp_hint.unwrap_or("");
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO wake_runners
             (runner_id, name, os, device_fp, projects_json, agents_json, transport, status, wake_key_enc, last_heartbeat, created_at)
             VALUES (?1, ?2, '', ?3, '[]', '[]', 'http', 'offline', ?4, '', ?5)
             ON CONFLICT(runner_id) DO UPDATE SET
               wake_key_enc = excluded.wake_key_enc,
               device_fp = CASE WHEN excluded.device_fp != '' THEN excluded.device_fp ELSE wake_runners.device_fp END",
            params![runner_id, name, fp, sealed, now],
        )?;
        Ok(())
    }

    /// Loads and unseals a runner's enrolled wake signing key (`None` if not yet enrolled).
    pub fn get_runner_wake_key(
        &self,
        runner_id: &str,
        master_key: &[u8; 32],
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let enc: Option<String> = conn
            .query_row(
                "SELECT wake_key_enc FROM wake_runners WHERE runner_id = ?1",
                params![runner_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(sealed) = enc.filter(|s| !s.trim().is_empty()) else {
            return Ok(None);
        };
        let plain = crate::crypto::open_text(master_key, &sealed)?;
        if plain.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(plain))
        }
    }

    /// Atomically claims a wake (`queued`/`dispatched` -> `running`) so two runners cannot double-execute it.
    pub fn claim_wake_request(
        &self,
        project: &str,
        wake_id: &str,
        runner_id: &str,
    ) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE wake_requests
             SET status = 'running', runner_id = ?1, updated_at = ?2
             WHERE id = ?3 AND project = ?4
               AND status IN ('queued', 'dispatched')
               AND (runner_id = '' OR runner_id = ?1)",
            params![runner_id, now, wake_id, project],
        )?;
        Ok(n > 0)
    }

    pub fn upsert_wake_runner(&self, req: &RunnerHeartbeatRequest) -> Result<WakeRunner> {
        let now = Utc::now().to_rfc3339();
        let projects_json = serde_json::to_string(&req.projects)?;
        let agents_json = serde_json::to_string(&req.agents)?;
        let wake_key_enrolled = {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO wake_runners
                 (runner_id, name, os, device_fp, projects_json, agents_json, transport, status, last_heartbeat, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(runner_id) DO UPDATE SET
                  name = excluded.name,
                  os = excluded.os,
                  device_fp = excluded.device_fp,
                  projects_json = excluded.projects_json,
                  agents_json = excluded.agents_json,
                  transport = excluded.transport,
                  status = excluded.status,
                  last_heartbeat = excluded.last_heartbeat",
                params![
                    req.runner_id,
                    req.name,
                    req.os,
                    req.device_fp,
                    projects_json,
                    agents_json,
                    req.transport,
                    req.status,
                    now
                ],
            )?;
            // Agents end with their runner, so what was open before this start was interrupted.
            if req.status == "started" {
                conn.execute(
                    "UPDATE wake_requests SET status = 'failed', updated_at = ?1,
                            result_note = 'The computer or Skein Connect on it was restarted before the agent finished'
                     WHERE runner_id = ?2 AND status = 'running'",
                    params![now, req.runner_id],
                )?;
                conn.execute(
                    "UPDATE agent_conversations SET state = 'saved', running_json = '[]'
                     WHERE runner_id = ?1 AND state IN ('working', 'ready')",
                    params![req.runner_id],
                )?;
            }
            let enc: String = conn
                .query_row(
                    "SELECT wake_key_enc FROM wake_runners WHERE runner_id = ?1",
                    params![req.runner_id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            !enc.trim().is_empty()
        };
        Ok(WakeRunner {
            runner_id: req.runner_id.clone(),
            name: req.name.clone(),
            os: req.os.clone(),
            device_fp: req.device_fp.clone(),
            projects: req.projects.clone(),
            agents: req.agents.clone(),
            found: req.agents.clone(),
            undecided: Vec::new(),
            mine: false,
            transport: req.transport.clone(),
            status: req.status.clone(),
            is_online: true,
            wake_key_enrolled,
            last_heartbeat: now.clone(),
            created_at: now,
            version: String::new(),
        })
    }

    /// Notes what a worker called itself when it checked in.
    pub fn note_worker_version(&self, runner_id: &str, version: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE wake_runners SET version = ?2 WHERE runner_id = ?1 AND version != ?2",
            params![runner_id, version],
        )?;
        Ok(())
    }

    /// The workers, all of them or those of one project. For a project, `agents` are only the ones its owner turned on
    /// there: every way to start an agent reads this list, so this is where the switch decides.
    pub fn list_wake_runners(&self, project_filter: Option<&str>) -> Result<Vec<WakeRunner>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT runner_id, name, os, device_fp, projects_json, agents_json,
                    transport, status, last_heartbeat, created_at, wake_key_enc, version
             FROM wake_runners r
             -- For an agent on any computer the owner's own come first.
             ORDER BY EXISTS(SELECT 1 FROM devices d JOIN users u ON u.id = d.owner_user_id
                             WHERE d.device_fp = r.device_fp AND d.device_fp != '' AND u.role = 'member'),
                      last_heartbeat DESC",
        )?;
        let cutoff = Utc::now() - Duration::seconds(75);
        let rows = stmt.query_map([], |r| {
            let p_s: String = r.get(4)?;
            let a_s: String = r.get(5)?;
            let hb: String = r.get(8)?;
            let wake_key_enc: String = r.get(10)?;
            let status: String = r.get(7)?;
            // A computer that was removed is gone at once, not when its last check-in gets old.
            let online = status != "offline"
                && DateTime::parse_from_rfc3339(&hb).is_ok_and(|dt| dt.with_timezone(&Utc) >= cutoff);
            Ok(WakeRunner {
                runner_id: r.get(0)?,
                name: r.get(1)?,
                os: r.get(2)?,
                device_fp: r.get(3)?,
                projects: serde_json::from_str(&p_s).unwrap_or_default(),
                agents: serde_json::from_str(&a_s).unwrap_or_default(),
                found: Vec::new(),
                undecided: Vec::new(),
                mine: false,
                transport: r.get(6)?,
                status: if online { status } else { "offline".to_string() },
                is_online: online,
                wake_key_enrolled: !wake_key_enc.trim().is_empty(),
                last_heartbeat: hb,
                created_at: r.get(9)?,
                version: r.get(11)?,
            })
        })?;

        let mut out = Vec::new();
        for mut runner in rows.flatten() {
            runner.found = found_agents(&runner.agents);
            if let Some(proj) = project_filter {
                let allowed = runner
                    .projects
                    .iter()
                    .any(|p| p == "*" || p.eq_ignore_ascii_case(proj));
                if !allowed {
                    continue;
                }
                let switches = agent_switches(&conn, &runner.runner_id, proj)?;
                runner.undecided = runner.found.iter().filter(|a| !switches.contains_key(*a)).cloned().collect();
                runner.agents = runner.found.iter().filter(|a| switches.get(*a) == Some(&true)).cloned().collect();
            }
            out.push(runner);
        }
        Ok(out)
    }

    /// Whether the owner of this computer lets messages start the agent in the project.
    pub fn is_agent_on(&self, runner_id: &str, project: &str, runtime: &str) -> Result<bool> {
        let switches = agent_switches(&self.conn.lock().unwrap(), runner_id, project)?;
        Ok(switches.get(&canonical_runtime(runtime)) == Some(&true))
    }

    /// Turns agents on or off for one project. Also notes that somebody decided about them.
    pub fn switch_agents(&self, runner_id: &str, project: &str, agents: &HashMap<String, bool>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        for (runtime, on) in agents {
            conn.execute(
                "INSERT INTO agent_switches (runner_id, project, runtime, is_on) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(runner_id, project, runtime) DO UPDATE SET is_on = excluded.is_on",
                params![runner_id, project, canonical_runtime(runtime), on],
            )?;
        }
        Ok(())
    }

    /// Notes who sent a file and from where, and with which model where that is known.
    pub fn set_file_origin(&self, handle: &str, project: &str, from: &Origin, model: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO file_origins (handle, project, from_json, model) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(handle) DO UPDATE SET project = excluded.project, from_json = excluded.from_json, model = excluded.model",
            params![handle, project, serde_json::to_string(from)?, model],
        )?;
        Ok(())
    }

    /// Forgets who sent a file: a person put it there again themselves.
    pub fn clear_file_origin(&self, handle: &str) -> Result<()> {
        self.conn.lock().unwrap().execute("DELETE FROM file_origins WHERE handle = ?1", params![handle])?;
        Ok(())
    }

    /// For the files of a project: who sent each, and the model. Files nobody knows this about are not in it.
    pub fn file_origins(&self, project: &str) -> Result<HashMap<String, (Origin, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT handle, from_json, model FROM file_origins WHERE project = ?1")?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        let mut all = HashMap::new();
        for row in rows {
            let (handle, from, model) = row?;
            if let Ok(from) = serde_json::from_str(&from) {
                all.insert(handle, (from, model));
            }
        }
        Ok(all)
    }

    /// Notes the model and the effort an agent is started with on one computer. Only words from Skein's own list.
    pub fn set_agent_model(&self, runner_id: &str, runtime: &str, model: &str, effort: &str) -> Result<()> {
        let runtime = crate::skills::canonical_runtime(runtime);
        anyhow::ensure!(crate::models::is_choice(&runtime, model, effort), "ERR:BAD_REQUEST");
        self.conn.lock().unwrap().execute(
            "INSERT INTO agent_models (runner_id, runtime, model, effort) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(runner_id, runtime) DO UPDATE SET model = excluded.model, effort = excluded.effort",
            params![runner_id, runtime, model, effort],
        )?;
        Ok(())
    }

    /// What each agent of this computer is started with: the program, then (model, effort).
    pub fn agent_models(&self, runner_id: &str) -> Result<HashMap<String, (String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT runtime, model, effort FROM agent_models WHERE runner_id = ?1")?;
        let rows = stmt.query_map(params![runner_id], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The agents that are turned on, for each project of this computer.
    pub fn agents_turned_on(&self, runner_id: &str) -> Result<HashMap<String, Vec<String>>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT project, runtime FROM agent_switches WHERE runner_id = ?1 AND is_on = 1 ORDER BY runtime")?;
        let mut on: HashMap<String, Vec<String>> = HashMap::new();
        for row in stmt.query_map(params![runner_id], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))? {
            let (project, runtime) = row?;
            on.entry(project).or_default().push(runtime);
        }
        Ok(on)
    }

    pub fn create_wake_request(
        &self,
        project: &str,
        req: &CreateWakeRequest,
        matched_runner_id: &str,
    ) -> Result<WakeRequest> {
        self.create_wake_request_v3(project, req, "", matched_runner_id, "", "host", "")
    }

    pub fn create_wake_request_for_agent(
        &self,
        project: &str,
        req: &CreateWakeRequest,
        target_agent_id: &str,
        matched_runner_id: &str,
    ) -> Result<WakeRequest> {
        self.create_wake_request_v3(
            project,
            req,
            target_agent_id,
            matched_runner_id,
            "",
            "host",
            "",
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_wake_request_v3(
        &self,
        project: &str,
        req: &CreateWakeRequest,
        target_agent_id: &str,
        matched_runner_id: &str,
        conversation_id: &str,
        owner_key: &str,
        handoff_context: &str,
    ) -> Result<WakeRequest> {
        let req = &CreateWakeRequest {
            resume_session_id: crate::security::session_id_for_command(&req.resume_session_id).to_string(),
            ..req.clone()
        };
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let now = Utc::now().to_rfc3339();
        let id = format!("wk_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let status = if matched_runner_id.is_empty() {
            "queued"
        } else {
            "dispatched"
        };
        let owner = if owner_key.trim().is_empty() {
            "host"
        } else {
            owner_key.trim()
        };
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO wake_requests
                 (id, project, sprint, target_agent, target_agent_id, runner_id, requested_by, prompt,
                  resume_session_id, fork_session, conversation_id, owner_key, handoff_context,
                  status, result_note, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, '', ?15, ?15)",
                params![
                    id,
                    project,
                    req.sprint,
                    req.target_agent,
                    target_agent_id,
                    matched_runner_id,
                    req.requested_by,
                    req.prompt,
                    req.resume_session_id,
                    if req.fork_session { 1 } else { 0 },
                    conversation_id,
                    owner,
                    handoff_context,
                    status,
                    now
                ],
            )?;
        }
        Ok(WakeRequest {
            id,
            project: project.to_string(),
            sprint: req.sprint.clone(),
            target_agent: req.target_agent.clone(),
            target_agent_id: target_agent_id.to_string(),
            runner_id: matched_runner_id.to_string(),
            requested_by: req.requested_by.clone(),
            prompt: req.prompt.clone(),
            resume_session_id: req.resume_session_id.clone(),
            fork_session: req.fork_session,
            conversation_id: conversation_id.to_string(),
            owner_key: owner.to_string(),
            handoff_context: handoff_context.to_string(),
            model: String::new(),
            effort: String::new(),
            status: status.to_string(),
            result_note: String::new(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn get_wake_request(&self, project: &str, wake_id: &str) -> Result<Option<WakeRequest>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, project, sprint, target_agent, target_agent_id, runner_id, requested_by, prompt,
                    resume_session_id, fork_session, conversation_id, owner_key, handoff_context,
                    status, result_note, created_at, updated_at
             FROM wake_requests WHERE project = ?1 AND id = ?2",
            params![project, wake_id],
            row_to_wake,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_wake_requests(&self, project: &str, limit: usize) -> Result<Vec<WakeRequest>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, sprint, target_agent, target_agent_id, runner_id, requested_by, prompt,
                    resume_session_id, fork_session, conversation_id, owner_key, handoff_context,
                    status, result_note, created_at, updated_at
             FROM wake_requests WHERE project = ?1 ORDER BY created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![project, limit as i64], row_to_wake)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Whether this worker may take the wake, now that it says it did.
    pub fn may_take_wake(&self, project: &str, wake_id: &str, runner_id: &str) -> Result<bool> {
        let Some(wake) = self.get_wake_request(project, wake_id)? else {
            return Ok(true); // The caller says that there is no such wake.
        };
        let Some(runner) = self.list_wake_runners(Some(project))?.into_iter().find(|r| r.runner_id == runner_id) else {
            return Ok(false);
        };
        let member = member_of_device(&self.conn.lock().unwrap(), &runner.device_fp)?;
        Ok(is_wake_for(&wake, &runner, member.as_ref()))
    }

    /// For whom else than the person it belongs to this agent is working right now.
    pub fn working_for(&self, project: &str, agent_id: &str, own_key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT w.owner_key, w.target_agent_id, w.target_agent, COALESCE(r.name, ''), w.runner_id
             FROM wake_requests w LEFT JOIN wake_runners r ON r.runner_id = w.runner_id
             WHERE w.project = ?1 AND w.status = 'running' AND w.owner_key != ?2",
        )?;
        let rows = stmt.query_map(params![project, own_key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))
        })?;
        for row in rows {
            let (owner, target_id, target, worker, runner_id) = row?;
            // One that waited for any computer names none. It is the agent on the computer that took it.
            let id = if target_id.is_empty() {
                crate::skills::build_agent_id(&canonical_runtime(&target), &crate::types::computer_of(&worker, &runner_id))
            } else {
                target_id
            };
            if id.eq_ignore_ascii_case(agent_id) {
                return Ok(Some(owner));
            }
        }
        Ok(None)
    }

    /// The invited people for whom something runs or waits.
    pub fn people_with_open_work(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT owner_key FROM wake_requests WHERE status IN ('asking', 'queued', 'dispatched', 'running') AND INSTR(owner_key, ':') > 0
             UNION SELECT owner_key FROM agent_conversations WHERE state != 'ended' AND INSTR(owner_key, ':') > 0",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What still runs or waits for this person: project, agent and worker.
    pub fn open_work_of(&self, owner_key: &str) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, target_agent_id, runner_id FROM wake_requests
             WHERE owner_key = ?1 AND status IN ('asking', 'queued', 'dispatched', 'running')
             UNION SELECT project, agent_id, runner_id FROM agent_conversations WHERE owner_key = ?1 AND state != 'ended'",
        )?;
        let rows = stmt.query_map(params![owner_key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Notes which session belongs to an open conversation as soon as it starts.
    pub fn set_conversation_session(&self, project: &str, agent_id: &str, owner_key: &str, session_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE agent_conversations SET tool_session_id = ?4
             WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'",
            params![project, agent_id, owner_key, session_id],
        )?;
        Ok(())
    }

    /// The member a computer belongs to, as `user:<id>`. `None`: it is the owner's.
    pub fn member_of_computer(&self, device_fp: &str) -> Result<Option<String>> {
        Ok(member_of_device(&self.conn.lock().unwrap(), device_fp)?.map(|(who, _)| who))
    }

    pub fn pending_wakes_for_runner(&self, runner: &WakeRunner) -> Result<Vec<WakeRequest>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, sprint, target_agent, target_agent_id, runner_id, requested_by, prompt,
                    resume_session_id, fork_session, conversation_id, owner_key, handoff_context,
                    status, result_note, created_at, updated_at
             FROM wake_requests
             WHERE status IN ('queued', 'dispatched')
               AND (runner_id = '' OR runner_id = ?1)
             ORDER BY created_at ASC",
        )?;
        let member = member_of_device(&conn, &runner.device_fp)?;
        let rows = stmt.query_map(params![runner.runner_id], row_to_wake)?;
        let mut matched = Vec::new();
        let mut seen_conv_keys: HashSet<(String, String, String)> = HashSet::new();
        for w in rows.flatten() {
            let proj_ok = runner
                .projects
                .iter()
                .any(|p| p == "*" || p.eq_ignore_ascii_case(&w.project));
            if !proj_ok {
                continue;
            }
            if !is_wake_for(&w, runner, member.as_ref()) {
                continue;
            }
            // Rule 4: One writer at a time per (project, agent, owner). If this conversation
            // already has a running wake, keep subsequent wakes queued in FIFO order until it finishes.
            let conv_agent = if !w.target_agent_id.is_empty() {
                w.target_agent_id.to_ascii_lowercase()
            } else {
                canonical_runtime(&w.target_agent)
            };
            let key = (w.project.clone(), conv_agent.clone(), w.owner_key.clone());
            if seen_conv_keys.contains(&key) {
                continue;
            }
            let busy: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM wake_requests
                     WHERE project = ?1 AND owner_key = ?2 AND status = 'running'
                       AND (LOWER(target_agent_id) = ?3 OR (target_agent_id = '' AND LOWER(target_agent) = ?3))",
                    params![w.project, w.owner_key, conv_agent],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if busy > 0 {
                continue;
            }
            seen_conv_keys.insert(key);
            matched.push(w);
            if matched.len() == 20 {
                break;
            }
        }
        Ok(matched)
    }

    pub fn update_wake_status(
        &self,
        project: &str,
        wake_id: &str,
        req: &UpdateWakeStatusRequest,
    ) -> std::result::Result<WakeRequest, DbError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let changed = conn
            .execute(
                "UPDATE wake_requests SET runner_id = ?1, status = ?2, result_note = ?3, updated_at = ?4
                 WHERE id = ?5 AND project = ?6",
                params![req.runner_id, req.status, req.result_note, now, wake_id, project],
            )
            .map_err(anyhow::Error::from)?;
        if changed == 0 {
            return Err(DbError::NotFound(format!("wake request '{wake_id}' not found")));
        }
        let row = conn
            .query_row(
                "SELECT id, project, sprint, target_agent, target_agent_id, runner_id, requested_by, prompt,
                        resume_session_id, fork_session, conversation_id, owner_key, handoff_context,
                        status, result_note, created_at, updated_at
                 FROM wake_requests WHERE id = ?1",
                params![wake_id],
                row_to_wake,
            )
            .map_err(anyhow::Error::from)?;
        Ok(row)
    }

    // ---------- v3 Phase 1b: Agent Last-Seen, Session Resume & Message Deliveries ----------

    pub fn touch_agent_last_seen(
        &self,
        project: &str,
        agent_id: &str,
        display_name: &str,
        runtime: &str,
        computer: &str,
        session_id: Option<&str>,
    ) -> Result<()> {
        if agent_id.trim().is_empty() {
            return Ok(());
        }
        let now = Utc::now().timestamp();
        let sid = session_id.unwrap_or("");
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO agent_last_seen
             (project, agent_id, display_name, runtime, computer, last_session_id, last_seen_epoch)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(project, agent_id) DO UPDATE SET
               display_name = CASE WHEN excluded.display_name != '' THEN excluded.display_name ELSE agent_last_seen.display_name END,
               runtime = CASE WHEN excluded.runtime != '' THEN excluded.runtime ELSE agent_last_seen.runtime END,
               computer = CASE WHEN excluded.computer != '' THEN excluded.computer ELSE agent_last_seen.computer END,
               last_session_id = CASE WHEN excluded.last_session_id != '' THEN excluded.last_session_id ELSE agent_last_seen.last_session_id END,
               last_seen_epoch = MAX(agent_last_seen.last_seen_epoch, excluded.last_seen_epoch)",
            params![project, agent_id, display_name, runtime, computer, sid, now],
        )?;
        Ok(())
    }

    pub fn list_agent_last_seen(&self, project: &str) -> Result<Vec<AgentLastSeenRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, agent_id, display_name, runtime, computer, last_session_id, last_seen_epoch
             FROM agent_last_seen WHERE project = ?1 ORDER BY last_seen_epoch DESC",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok(AgentLastSeenRecord {
                project: r.get(0)?,
                agent_id: r.get(1)?,
                display_name: r.get(2)?,
                runtime: r.get(3)?,
                computer: r.get(4)?,
                last_session_id: r.get(5)?,
                last_seen_epoch: r.get(6)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Finds the owner's most recent session ID for `(project, agent_id)` (falling back to runtime if legacy sessions lack `agent_id`).
    /// What an agent did for somebody else is not the owner's session, nor is one on a member's computer.
    pub fn latest_session_id_for_agent(
        &self,
        project: &str,
        agent_id: &str,
        runtime: &str,
    ) -> Result<Option<String>> {
        const NOT_THE_OWNERS: &str = "SELECT tool_session_id FROM agent_conversations WHERE owner_key != 'host'
             UNION SELECT s.content_session_id FROM sessions s JOIN devices d ON d.device_fp = s.device_fp
             JOIN users u ON u.id = d.owner_user_id WHERE s.device_fp != '' AND u.role = 'member'";
        let conn = self.conn.lock().unwrap();
        if !agent_id.trim().is_empty() {
            if let Some(sid) = conn
                .query_row(
                    &format!("SELECT last_session_id FROM agent_last_seen
                     WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND last_session_id != ''
                       AND last_session_id NOT IN ({NOT_THE_OWNERS})
                     ORDER BY last_seen_epoch DESC LIMIT 1"),
                    params![project, agent_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                return Ok(Some(sid));
            }
            if let Some(sid) = conn
                .query_row(
                    &format!("SELECT content_session_id FROM sessions
                     WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND content_session_id NOT IN ({NOT_THE_OWNERS})
                     ORDER BY started_at_epoch DESC LIMIT 1"),
                    params![project, agent_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                return Ok(Some(sid));
            }
        }
        let canon = canonical_runtime(runtime);
        // Only for sessions from before agents had a name. Any other belongs to another agent.
        let mut stmt = conn.prepare(&format!(
            "SELECT content_session_id, agent_runtime FROM sessions
             WHERE project = ?1 AND agent_id = '' AND content_session_id NOT LIKE '{SAVED_SESSION}%'
               AND content_session_id NOT IN ({NOT_THE_OWNERS})
             ORDER BY started_at_epoch DESC LIMIT 50",
        ))?;
        let rows = stmt.query_map(params![project], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for (sid, rt) in rows.flatten() {
            if canonical_runtime(&rt) == canon {
                return Ok(Some(sid));
            }
        }
        Ok(None)
    }

    /// Checks whether an agent already posted a message during a wake (prevents duplicate wake replies).
    pub fn agent_posted_since(
        &self,
        project: &str,
        sprint: &str,
        agent_id: &str,
        target_agent: &str,
        since_rfc3339: &str,
        wake_id: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let by_wake: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages
             WHERE project = ?1 AND wake_id = ?2 AND sender_type = 'agent'",
            params![project, wake_id],
            |r| r.get(0),
        )?;
        if by_wake > 0 {
            return Ok(true);
        }
        let target_canon = canonical_runtime(if !agent_id.is_empty() {
            agent_id.split('@').next().unwrap_or(target_agent)
        } else {
            target_agent
        });
        let mut stmt = conn.prepare(
            // A message that names another wake answers that one, for example the message sent just before.
            "SELECT sender, sender_agent_id FROM messages
             WHERE project = ?1 AND sprint = ?2 AND sender_type = 'agent' AND created_at >= ?3
               AND COALESCE(wake_id, '') = ''",
        )?;
        let rows = stmt.query_map(params![project, sprint, since_rfc3339], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for (sender, said) in rows.flatten() {
            // Whoever says which agent it is counts as that one, not as every agent of its kind: Claude on another
            // computer posts something, and the answer that is waited for would be lost.
            let same = match (crate::skills::parse_agent_id(agent_id), crate::skills::parse_agent_id(&said)) {
                (Some(asked), Some(said)) => asked == said,
                _ => canonical_runtime(&sender) == target_canon,
            };
            if same {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_delivery(
        &self,
        message_id: i64,
        project: &str,
        sprint: &str,
        agent_id: &str,
        status: &str,
        wake_id: Option<&str>,
        fallback_after_epoch: Option<i64>,
        owner_key: &str,
        checked_person: &str,
    ) -> Result<SendDeliveryResult> {
        let id = format!("dlv_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO message_deliveries
             (id, message_id, project, sprint, agent_id, status, wake_id, fallback_after_epoch, created_at, updated_at, owner_key, checked_person)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11)",
            params![id, message_id, project, sprint, agent_id, status, wake_id, fallback_after_epoch, now, owner_key, checked_person],
        )?;
        let fallback_wake_at = fallback_after_epoch.and_then(|e| {
            DateTime::<Utc>::from_timestamp(e, 0).map(|dt| dt.to_rfc3339())
        });
        Ok(SendDeliveryResult {
            id,
            agent_id: agent_id.to_string(),
            status: status.to_string(),
            wake_id: wake_id.map(str::to_string),
            fallback_wake_at,
        })
    }

    pub fn list_deliveries_for_message(
        &self,
        project: &str,
        message_id: i64,
    ) -> Result<Vec<SendDeliveryResult>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, agent_id, status, wake_id, fallback_after_epoch
             FROM message_deliveries
             WHERE project = ?1 AND message_id = ?2
             ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map(params![project, message_id], |r| {
            let fb_ep: Option<i64> = r.get(4)?;
            let fallback_wake_at = fb_ep.and_then(|e| {
                DateTime::<Utc>::from_timestamp(e, 0).map(|dt| dt.to_rfc3339())
            });
            Ok(SendDeliveryResult {
                id: r.get(0)?,
                agent_id: r.get(1)?,
                status: r.get(2)?,
                wake_id: r.get(3)?,
                fallback_wake_at,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn delivery_agent(&self, project: &str, delivery_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT agent_id FROM message_deliveries WHERE project = ?1 AND id = ?2",
                params![project, delivery_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn ack_delivery(&self, project: &str, delivery_id: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let wake_id: Option<String> = conn
            .query_row(
                "SELECT wake_id FROM message_deliveries WHERE project = ?1 AND id = ?2",
                params![project, delivery_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let n = conn.execute(
            "UPDATE message_deliveries SET status = 'acked', fallback_after_epoch = NULL, updated_at = ?1
             WHERE project = ?2 AND id = ?3 AND status IN ('delivered', 'queued')",
            params![now, project, delivery_id],
        )?;
        if n > 0 {
            if let Some(wid) = wake_id.filter(|s| !s.trim().is_empty()) {
                let _ = conn.execute(
                    "UPDATE wake_requests SET status = 'completed', result_note = 'Picked up directly by live session', updated_at = ?1
                     WHERE id = ?2 AND status IN ('queued', 'dispatched')",
                    params![now, wid],
                );
            }
        }
        Ok(n > 0)
    }

    /// Returns undelivered (`delivered` OR `queued`) inbox items for `(project, agent_id)` —
    /// including unqualified runtime deliveries like `codex` when `codex@studio-mac` connects (Bug F).
    /// When `mark_acked = true`, marks them `acked`, binds unqualified deliveries to `agent_id`,
    /// and cancels any waiting queued/dispatched wake so it won't fire redundantly later.
    /// `asks` is `host`, or the invited person whose agent this is: a message to a kind of agent that names no
    /// computer is only for their agents when it is from them, like the wake that waits with it (`is_wake_for`).
    /// `only_own` leaves what other people wrote where it is.
    pub fn drain_agent_inbox(
        &self,
        project: &str,
        agent_id: &str,
        asks: &str,
        only_own: bool,
        mark_acked: bool,
    ) -> Result<Vec<DeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        let rt = canonical_runtime(agent_id);
        let mut stmt = conn.prepare(
            "SELECT d.id, d.message_id, d.project, d.sprint, d.agent_id,
                    m.sender, m.sender_type, m.text, m.attachments_json, d.status, d.wake_id, d.fallback_after_epoch, d.created_at, d.owner_key,
                    d.checked_person
             FROM message_deliveries d
             JOIN messages m ON m.id = d.message_id
             WHERE d.project = ?1
               AND d.status IN ('delivered', 'queued')
               AND (LOWER(d.agent_id) = LOWER(?2)
                    OR (INSTR(d.agent_id, '@') = 0 AND LOWER(d.agent_id) = LOWER(?3)))
               AND (?4 = 'host' OR d.owner_key = ?4 OR LOWER(d.agent_id) != LOWER(?3))
               AND (NOT ?5 OR d.owner_key = ?4)
             ORDER BY d.message_id ASC LIMIT 20",
        )?;
        let items: Vec<DeliveryRecord> = stmt
            .query_map(params![project, agent_id, rt, asks, only_own], |r| {
                let att_s: String = r.get(8)?;
                Ok(DeliveryRecord {
                    id: r.get(0)?,
                    message_id: r.get(1)?,
                    project: r.get(2)?,
                    sprint: r.get(3)?,
                    agent_id: r.get(4)?,
                    sender: r.get(5)?,
                    sender_type: r.get(6)?,
                    text: r.get(7)?,
                    files: serde_json::from_str(&att_s).unwrap_or_default(),
                    status: r.get(9)?,
                    wake_id: r.get(10)?,
                    fallback_after_epoch: r.get(11)?,
                    created_at: r.get(12)?,
                    owner_key: r.get(13)?,
                    checked_person: r.get(14)?,
                    from_your_person: false,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        if mark_acked && !items.is_empty() {
            let now = Utc::now().to_rfc3339();
            for it in &items {
                let claimed_aid = if !it.agent_id.contains('@') && agent_id.contains('@') {
                    agent_id
                } else {
                    it.agent_id.as_str()
                };
                let _ = conn.execute(
                    "UPDATE message_deliveries
                     SET status = 'acked', agent_id = ?1, fallback_after_epoch = NULL, updated_at = ?2
                     WHERE id = ?3",
                    params![claimed_aid, now, it.id],
                );
                if let Some(wid) = it.wake_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    let _ = conn.execute(
                        "UPDATE wake_requests
                         SET status = 'completed', result_note = 'Picked up directly by live session', updated_at = ?1
                         WHERE id = ?2 AND status IN ('queued', 'dispatched')",
                        params![now, wid],
                    );
                }
            }
        }
        Ok(items)
    }

    /// Returns deliveries whose 20s awake pickup window has elapsed without ack.
    pub fn due_fallback_deliveries(&self, now_epoch: i64) -> Result<Vec<DeliveryRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT d.id, d.message_id, d.project, d.sprint, d.agent_id,
                    m.sender, m.sender_type, m.text, m.attachments_json, d.status, d.wake_id, d.fallback_after_epoch, d.created_at, d.owner_key
             FROM message_deliveries d
             JOIN messages m ON m.id = d.message_id
             WHERE d.status = 'delivered'
               AND d.fallback_after_epoch IS NOT NULL
               AND d.fallback_after_epoch <= ?1
             ORDER BY d.fallback_after_epoch ASC LIMIT 25",
        )?;
        let items = stmt
            .query_map(params![now_epoch], |r| {
                let att_s: String = r.get(8)?;
                Ok(DeliveryRecord {
                    id: r.get(0)?,
                    message_id: r.get(1)?,
                    project: r.get(2)?,
                    sprint: r.get(3)?,
                    agent_id: r.get(4)?,
                    sender: r.get(5)?,
                    sender_type: r.get(6)?,
                    text: r.get(7)?,
                    files: serde_json::from_str(&att_s).unwrap_or_default(),
                    status: r.get(9)?,
                    wake_id: r.get(10)?,
                    fallback_after_epoch: r.get(11)?,
                    created_at: r.get(12)?,
                    owner_key: r.get(13)?,
                    checked_person: String::new(),
                    from_your_person: false,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        Ok(items)
    }

    /// The message stays to be read, but it no longer starts an agent by itself.
    pub fn drop_delivery_fallback(&self, delivery_id: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE message_deliveries SET fallback_after_epoch = NULL, updated_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), delivery_id],
        )?;
        Ok(())
    }

    pub fn mark_delivery_waking(&self, delivery_id: &str, wake_id: &str, status: &str) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE message_deliveries SET status = ?1, wake_id = ?2, fallback_after_epoch = NULL, updated_at = ?3
             WHERE id = ?4 AND status = 'delivered'",
            params![status, wake_id, now, delivery_id],
        )?;
        Ok(n > 0)
    }

    // ---------- v3 Phase 1b (Draft 5): Persistent Conversations That Stay Open ----------

    fn compute_conv_ends_at(now: DateTime<Utc>, state: &str, idle_hours: u32) -> Option<String> {
        if idle_hours == 0 || state == "working" || state == "ended" {
            None
        } else {
            Some((now + Duration::hours(idle_hours as i64)).to_rfc3339())
        }
    }

    pub fn get_active_conversation(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
    ) -> Result<Option<AgentConversationRecord>> {
        let conn = self.conn.lock().unwrap();
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        conn.query_row(
            "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                    state, running_json, started_at, last_activity_at, last_activity_epoch,
                    ends_at, ended_at, end_reason
             FROM agent_conversations
             WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'
             ORDER BY last_activity_epoch DESC LIMIT 1",
            params![project, agent_id, owner],
            row_to_conversation,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_active_conversations(
        &self,
        project: &str,
        owner_key: &str,
    ) -> Result<Vec<AgentConversationRecord>> {
        let conn = self.conn.lock().unwrap();
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let mut stmt = conn.prepare(
            "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                    state, running_json, started_at, last_activity_at, last_activity_epoch,
                    ends_at, ended_at, end_reason
             FROM agent_conversations
             WHERE project = ?1 AND owner_key = ?2 AND state != 'ended'
             ORDER BY last_activity_epoch DESC",
        )?;
        let rows = stmt.query_map(params![project, owner], row_to_conversation)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Returns `(conversation, is_new, previous_end_reason)` for `(project, agent_id, owner_key)`.
    /// Automatically rolls over to a new conversation if the existing one passed its `ends_at`
    /// deadline while not working (Rule 3) or moved to another computer/runner (Rule 6).
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_create_conversation(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
        runtime: &str,
        runner_id: &str,
        idle_hours: u32,
        force_new: bool,
    ) -> Result<(AgentConversationRecord, bool, Option<String>)> {
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let now_ep = now.timestamp();
        let conn = self.conn.lock().unwrap();

        let existing: Option<AgentConversationRecord> = conn
            .query_row(
                "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                        state, running_json, started_at, last_activity_at, last_activity_epoch,
                        ends_at, ended_at, end_reason
                 FROM agent_conversations
                 WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'
                 ORDER BY last_activity_epoch DESC LIMIT 1",
                params![project, agent_id, owner],
                row_to_conversation,
            )
            .optional()?;

        let prev_end_reason: Option<String>;

        if let Some(mut cur) = existing {
            let expired = cur.state != "working"
                && cur
                    .ends_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|dt| dt.with_timezone(&Utc) <= now);
            let moved_computer = !cur.runner_id.is_empty()
                && !runner_id.is_empty()
                && cur.runner_id != runner_id;

            if !force_new && !expired && !moved_computer {
                let new_runner = if !runner_id.is_empty() {
                    runner_id
                } else {
                    cur.runner_id.as_str()
                };
                conn.execute(
                    "UPDATE agent_conversations
                     SET runner_id = ?1, last_activity_at = ?2, last_activity_epoch = ?3
                     WHERE id = ?4",
                    params![new_runner, now_s, now_ep, cur.id],
                )?;
                cur.runner_id = new_runner.to_string();
                cur.last_activity_at = now_s;
                cur.last_activity_epoch = now_ep;
                return Ok((cur, false, None));
            }

            let reason = if force_new {
                "user_ended"
            } else if expired {
                "idle_timeout"
            } else {
                "other_computer"
            };
            conn.execute(
                "UPDATE agent_conversations
                 SET state = 'ended', ended_at = ?1, ends_at = NULL, running_json = '[]', end_reason = ?2
                 WHERE id = ?3",
                params![now_s, reason, cur.id],
            )?;
            prev_end_reason = Some(reason.to_string());
        } else {
            // Check if there was a recently ended conversation for this (project, agent, owner)
            // so we know not to resurrect its old session_id from legacy `sessions`!
            let last_ended: Option<String> = conn
                .query_row(
                    "SELECT end_reason FROM agent_conversations
                     WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state = 'ended'
                     ORDER BY last_activity_epoch DESC LIMIT 1",
                    params![project, agent_id, owner],
                    |r| r.get(0),
                )
                .optional()?;
            prev_end_reason = last_ended;
        }

        let id = format!("conv_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let ends_at = Self::compute_conv_ends_at(now, "saved", idle_hours);
        let rt = canonical_runtime(runtime);
        conn.execute(
            "INSERT INTO agent_conversations
             (id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
              state, running_json, started_at, last_activity_at, last_activity_epoch,
              ends_at, ended_at, end_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', 'saved', '[]', ?7, ?7, ?8, ?9, NULL, '')",
            params![id, project, agent_id, owner, rt, runner_id, now_s, now_ep, ends_at],
        )?;
        let created = AgentConversationRecord {
            id,
            project: project.to_string(),
            agent_id: agent_id.to_string(),
            owner_key: owner.to_string(),
            runtime: rt,
            runner_id: runner_id.to_string(),
            tool_session_id: String::new(),
            state: "saved".to_string(),
            running: vec![],
            started_at: now_s.clone(),
            last_activity_at: now_s,
            last_activity_epoch: now_ep,
            ends_at,
            ended_at: None,
            end_reason: String::new(),
        };
        Ok((created, true, prev_end_reason))
    }

    /// Whether this conversation runs on that worker.
    pub fn runner_has_conversation(&self, project: &str, conversation_id: &str, runner_id: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_conversations
             WHERE id = ?1 AND project = ?2 AND runner_id = ?3 AND runner_id != '')",
            params![conversation_id, project, runner_id],
            |r| r.get(0),
        )?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_conversation_state(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
        conversation_id: Option<&str>,
        runner_id: Option<&str>,
        tool_session_id: Option<&str>,
        state: &str,
        running: Option<&[String]>,
        idle_hours: u32,
    ) -> Result<Option<AgentConversationRecord>> {
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let norm_state = match state.trim().to_ascii_lowercase().as_str() {
            "working" => "working",
            "ready" => "ready",
            "ended" => "ended",
            _ => "saved",
        };
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let now_ep = now.timestamp();
        let ends_at = Self::compute_conv_ends_at(now, norm_state, idle_hours);

        let conn = self.conn.lock().unwrap();
        let target: Option<AgentConversationRecord> = if let Some(cid) = conversation_id.filter(|s| !s.trim().is_empty()) {
            conn.query_row(
                "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                        state, running_json, started_at, last_activity_at, last_activity_epoch,
                        ends_at, ended_at, end_reason
                 FROM agent_conversations WHERE id = ?1 AND project = ?2",
                params![cid, project],
                row_to_conversation,
            )
            .optional()?
        } else {
            conn.query_row(
                "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                        state, running_json, started_at, last_activity_at, last_activity_epoch,
                        ends_at, ended_at, end_reason
                 FROM agent_conversations
                 WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'
                 ORDER BY last_activity_epoch DESC LIMIT 1",
                params![project, agent_id, owner],
                row_to_conversation,
            )
            .optional()?
        };

        let Some(mut conv) = target else {
            return Ok(None);
        };
        if conv.state == "ended" && norm_state != "ended" {
            // Do not resurrect an explicitly ended conversation on a late runner callback.
            return Ok(Some(conv));
        }

        if let Some(r) = runner_id.filter(|s| !s.trim().is_empty()) {
            conv.runner_id = r.to_string();
        }
        if let Some(sid) = tool_session_id.filter(|s| !s.trim().is_empty()) {
            conv.tool_session_id = sid.to_string();
        }
        if let Some(run_list) = running {
            conv.running = run_list.to_vec();
        }
        conv.state = norm_state.to_string();
        conv.last_activity_at = now_s.clone();
        conv.last_activity_epoch = now_ep;
        conv.ends_at = ends_at.clone();
        let running_json = serde_json::to_string(&conv.running)?;
        conn.execute(
            "UPDATE agent_conversations
             SET runner_id = ?1, tool_session_id = ?2, state = ?3, running_json = ?4,
                 last_activity_at = ?5, last_activity_epoch = ?6, ends_at = ?7
             WHERE id = ?8",
            params![
                conv.runner_id,
                conv.tool_session_id,
                conv.state,
                running_json,
                now_s,
                now_ep,
                ends_at,
                conv.id
            ],
        )?;

        // Mirror host tool_session_id into agent_last_seen (NEVER mirror guest session IDs into host!).
        if conv.owner_key == "host" && !conv.tool_session_id.is_empty() {
            let (rt, comp) = crate::skills::parse_agent_id(&conv.agent_id)
                .unwrap_or_else(|| (conv.runtime.clone(), String::new()));
            let _ = conn.execute(
                "INSERT INTO agent_last_seen
                 (project, agent_id, display_name, runtime, computer, last_session_id, last_seen_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(project, agent_id) DO UPDATE SET
                   last_session_id = excluded.last_session_id,
                   last_seen_epoch = MAX(agent_last_seen.last_seen_epoch, excluded.last_seen_epoch)",
                params![
                    conv.project,
                    conv.agent_id,
                    default_display_name(&rt),
                    rt,
                    comp,
                    conv.tool_session_id,
                    now_ep
                ],
            );
        }

        Ok(Some(conv))
    }

    pub fn end_conversation(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
        reason: &str,
    ) -> Result<Option<AgentConversationRecord>> {
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let cur: Option<AgentConversationRecord> = conn
            .query_row(
                "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                        state, running_json, started_at, last_activity_at, last_activity_epoch,
                        ends_at, ended_at, end_reason
                 FROM agent_conversations
                 WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'
                 ORDER BY last_activity_epoch DESC LIMIT 1",
                params![project, agent_id, owner],
                row_to_conversation,
            )
            .optional()?;
        let Some(mut conv) = cur else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE agent_conversations
             SET state = 'ended', ends_at = NULL, ended_at = ?1, running_json = '[]', end_reason = ?2
             WHERE id = ?3",
            params![now_s, reason, conv.id],
        )?;
        // Also cancel any queued/dispatched/running wakes for this conversation.
        conn.execute(
            "UPDATE wake_requests
             SET status = 'failed', result_note = 'Conversation ended', updated_at = ?1
             WHERE project = ?2 AND conversation_id = ?3 AND status IN ('asking', 'queued', 'dispatched', 'running')",
            params![now_s, project, conv.id],
        )?;
        conv.state = "ended".to_string();
        conv.ends_at = None;
        conv.ended_at = Some(now_s);
        conv.running.clear();
        conv.end_reason = reason.to_string();
        Ok(Some(conv))
    }

    /// Stops any active wake/running background tasks for `(project, agent_id, owner_key)` while
    /// keeping the saved conversation resumable (`state = 'saved'`, `running = []`).
    pub fn stop_agent_conversation(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
        idle_hours: u32,
    ) -> Result<(Option<AgentConversationRecord>, usize)> {
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let ends_at = Self::compute_conv_ends_at(now, "saved", idle_hours);
        let conn = self.conn.lock().unwrap();
        let cancelled = conn.execute(
            "UPDATE wake_requests
             SET status = 'failed', result_note = 'Stopped by user', updated_at = ?1
             WHERE project = ?2 AND LOWER(target_agent_id) = LOWER(?3) AND owner_key = ?4
               AND status IN ('asking', 'queued', 'dispatched', 'running')",
            params![now_s, project, agent_id, owner],
        )?;
        let cur: Option<AgentConversationRecord> = conn
            .query_row(
                "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                        state, running_json, started_at, last_activity_at, last_activity_epoch,
                        ends_at, ended_at, end_reason
                 FROM agent_conversations
                 WHERE project = ?1 AND LOWER(agent_id) = LOWER(?2) AND owner_key = ?3 AND state != 'ended'
                 ORDER BY last_activity_epoch DESC LIMIT 1",
                params![project, agent_id, owner],
                row_to_conversation,
            )
            .optional()?;
        if let Some(mut conv) = cur {
            conn.execute(
                "UPDATE agent_conversations
                 SET state = 'saved', running_json = '[]', ends_at = ?1, last_activity_at = ?2, last_activity_epoch = ?3
                 WHERE id = ?4",
                params![ends_at, now_s, now.timestamp(), conv.id],
            )?;
            conv.state = "saved".to_string();
            conv.running.clear();
            conv.ends_at = ends_at;
            conv.last_activity_at = now_s;
            conv.last_activity_epoch = now.timestamp();
            Ok((Some(conv), cancelled))
        } else {
            Ok((None, cancelled))
        }
    }

    /// Expires idle conversations whose `ends_at <= now` and `state != 'working'` (Rule 3).
    pub fn expire_idle_conversations(&self, now: DateTime<Utc>) -> Result<Vec<AgentConversationRecord>> {
        let now_s = now.to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, agent_id, owner_key, runtime, runner_id, tool_session_id,
                    state, running_json, started_at, last_activity_at, last_activity_epoch,
                    ends_at, ended_at, end_reason
             FROM agent_conversations
             WHERE state IN ('ready', 'saved') AND ends_at IS NOT NULL",
        )?;
        let candidates: Vec<AgentConversationRecord> = stmt
            .query_map([], row_to_conversation)?
            .filter_map(|r| r.ok())
            .collect();
        let mut expired = Vec::new();
        for conv in candidates {
            let is_due = conv
                .ends_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|dt| dt.with_timezone(&Utc) <= now);
            if is_due {
                conn.execute(
                    "UPDATE agent_conversations
                     SET state = 'ended', ends_at = NULL, ended_at = ?1, running_json = '[]', end_reason = 'idle_timeout'
                     WHERE id = ?2 AND state IN ('ready', 'saved')",
                    params![now_s, conv.id],
                )?;
                expired.push(conv);
            }
        }
        Ok(expired)
    }

    /// Recomputes `ends_at` on all open non-working conversations after `conversation_idle_hours` changes.
    pub fn recalculate_conversation_deadlines(&self, idle_hours: u32) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, last_activity_epoch FROM agent_conversations WHERE state IN ('ready', 'saved')",
        )?;
        let rows: Vec<(String, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(|r| r.ok())
            .collect();
        let mut count = 0usize;
        for (id, ep) in rows {
            let base = DateTime::<Utc>::from_timestamp(ep, 0).unwrap_or_else(Utc::now);
            let new_ends = Self::compute_conv_ends_at(base, "saved", idle_hours);
            conn.execute(
                "UPDATE agent_conversations SET ends_at = ?1 WHERE id = ?2",
                params![new_ends, id],
            )?;
            count += 1;
        }
        Ok(count)
    }

    /// Returns the last `limit` `audience='chat'` messages in chronological order (for handoff context).
    /// Name, text, and who is behind it: `user:<id>` or `guest:<id>` for an invited person, `host` for the owner's side.
    pub fn recent_chat_messages_for_handoff(&self, project: &str, limit: usize) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT sender, text, CASE WHEN sender_type = 'guest' THEN COALESCE(NULLIF(sender_agent_id, ''), 'guest:') END FROM messages
             WHERE project = ?1 AND audience = 'chat'
             ORDER BY id DESC LIMIT ?2",
        )?;
        let mut rows: Vec<(String, String, String)> = stmt
            .query_map(params![project, limit.clamp(1, 50) as i64], |r| {
                let by: Option<String> = r.get(2)?;
                let person = by.filter(|s| s.starts_with("user:") || s.starts_with("guest:")).unwrap_or_else(|| "host".to_string());
                Ok((r.get(0)?, r.get(1)?, person))
            })?
            .filter_map(|r| r.ok())
            .collect();
        rows.reverse();
        Ok(rows)
    }

    // ---------- Signed Runner Control Commands (`stop`, `close_warm`) ----------

    pub fn enqueue_runner_command(
        &self,
        project: &str,
        agent_id: &str,
        owner_key: &str,
        runner_id: &str,
        action: &str,
        conversation_id: &str,
    ) -> Result<RunnerCommand> {
        let id = format!("rcmd_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now_s = Utc::now().to_rfc3339();
        let owner = if owner_key.trim().is_empty() { "host" } else { owner_key.trim() };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO runner_commands
             (id, project, agent_id, owner_key, runner_id, action, conversation_id, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8)",
            params![id, project, agent_id, owner, runner_id, action, conversation_id, now_s],
        )?;
        Ok(RunnerCommand {
            id,
            project: project.to_string(),
            agent_id: agent_id.to_string(),
            owner_key: owner.to_string(),
            runner_id: runner_id.to_string(),
            action: action.to_string(),
            conversation_id: conversation_id.to_string(),
            created_at: now_s,
        })
    }

    pub fn drain_runner_commands(&self, runner_id: &str) -> Result<Vec<RunnerCommand>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, agent_id, owner_key, runner_id, action, conversation_id, created_at
             FROM runner_commands
             WHERE runner_id = ?1 AND status = 'pending'
             ORDER BY created_at ASC LIMIT 20",
        )?;
        let cmds: Vec<RunnerCommand> = stmt
            .query_map(params![runner_id], |r| {
                Ok(RunnerCommand {
                    id: r.get(0)?,
                    project: r.get(1)?,
                    agent_id: r.get(2)?,
                    owner_key: r.get(3)?,
                    runner_id: r.get(4)?,
                    action: r.get(5)?,
                    conversation_id: r.get(6)?,
                    created_at: r.get(7)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        for c in &cmds {
            let _ = conn.execute(
                "UPDATE runner_commands SET status = 'acked' WHERE id = ?1",
                params![c.id],
            );
        }
        Ok(cmds)
    }

    // ---------- Rule 8 ("Show work"): Wake Activity Steps (3-day retention, encrypted at rest) ----------

    pub fn upsert_wake_activity_steps(
        &self,
        project: &str,
        wake_id: &str,
        steps: &[WakeActivityStep],
    ) -> Result<()> {
        if steps.is_empty() {
            return Ok(());
        }
        let now_ep = Utc::now().timestamp();
        let conn = self.conn.lock().unwrap();
        for s in steps {
            let tool = s.tool.as_deref().unwrap_or("");
            conn.execute(
                "INSERT INTO wake_activity_steps
                 (wake_id, project, n, kind, tool, text, done, at, created_at_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(wake_id, n) DO UPDATE SET
                   kind = excluded.kind,
                   tool = excluded.tool,
                   text = excluded.text,
                   done = excluded.done,
                   at = excluded.at",
                params![
                    wake_id,
                    project,
                    s.n,
                    s.kind,
                    tool,
                    s.text,
                    if s.done { 1 } else { 0 },
                    s.at,
                    now_ep
                ],
            )?;
        }
        Ok(())
    }

    pub fn list_wake_activity_steps(
        &self,
        project: &str,
        wake_id: &str,
    ) -> Result<Vec<WakeActivityStep>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT n, kind, tool, text, done, at
             FROM wake_activity_steps
             WHERE project = ?1 AND wake_id = ?2
             ORDER BY n ASC",
        )?;
        let rows = stmt.query_map(params![project, wake_id], |r| {
            let tool_s: String = r.get(2)?;
            Ok(WakeActivityStep {
                n: r.get(0)?,
                kind: r.get(1)?,
                tool: if tool_s.is_empty() { None } else { Some(tool_s) },
                text: r.get(3)?,
                done: r.get::<_, i64>(4)? != 0,
                at: r.get(5)?,
            })
        })?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn prune_expired_wake_activity(&self, cutoff_epoch: i64) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM wake_activity_steps WHERE created_at_epoch < ?1",
            params![cutoff_epoch],
        )?;
        Ok(n)
    }

    // ---------- Quirky Cross-Project Overview Aggregator ----------

    pub fn build_overview(
        &self,
        nats_connected: bool,
        transport: &str,
        byom_provider: &str,
        byom_model: &str,
        scratch_max: u64,
    ) -> Result<OverviewResponse> {
        let projects = self.list_projects()?;
        let runners = self.list_wake_runners(None)?;
        let online_runners_total = runners.iter().filter(|r| r.is_online).count();
        let global_metrics = self.build_savings_metrics(
            None,
            nats_connected,
            transport,
            byom_provider,
            byom_model,
            scratch_max,
        )?;

        let mut cards = Vec::new();
        let mut total_skills = 0usize;
        for p in &projects {
            let tasks = self.list_tasks(&p.slug, None, None, None).unwrap_or_default();
            let tasks_done = tasks.iter().filter(|t| t.status == TaskStatus::Done).count();
            let agents = self.list_project_agents(&p.slug).unwrap_or_default();
            let active_agents: Vec<String> = agents
                .iter()
                .filter(|a| a.enabled)
                .map(|a| a.runtime.clone())
                .collect();
            let skills = self
                .list_skills(&p.slug, None, Some("active"))
                .unwrap_or_default();
            total_skills += skills.len();
            let git_ov = self.get_git_overview(&p.slug).ok();
            let git_summary = git_ov.as_ref().and_then(git_overview_to_summary);
            let online_r = runners
                .iter()
                .filter(|r| {
                    r.is_online
                        && r.projects
                            .iter()
                            .any(|rp| rp == "*" || rp.eq_ignore_ascii_case(&p.slug))
                })
                .count();

            // Compute most recent activity across messages, tasks, skills, and project created_at
            let mut last_act = p.created_at.clone();
            if let Some(t) = tasks.iter().map(|x| &x.updated_at).max() {
                if t > &last_act {
                    last_act = t.clone();
                }
            }
            if let Ok(msgs) = self.list_messages(&p.slug, Some(&p.default_sprint), 0, None, 100) {
                if let Some(m) = msgs.last() {
                    if m.created_at > last_act {
                        last_act = m.created_at.clone();
                    }
                }
            }
            if let Some(s) = skills.iter().map(|x| &x.updated_at).max() {
                if s > &last_act {
                    last_act = s.clone();
                }
            }

            cards.push(ProjectOverviewCard {
                slug: p.slug.clone(),
                name: p.name.clone(),
                default_sprint: p.default_sprint.clone(),
                last_activity_at: last_act,
                tasks_done,
                tasks_total: tasks.len(),
                active_agents,
                skills_count: skills.len(),
                online_runners: online_r,
                git_summary,
            });
        }

        cards.sort_by(|a, b| b.last_activity_at.cmp(&a.last_activity_at));
        let recent_project = cards.first().cloned();

        // Pick Favorite / MVP Agent from agent_savings + completed tasks
        let favorite_agent = {
            let conn = self.conn.lock().unwrap();
            let mut task_counts: BTreeMap<String, usize> = BTreeMap::new();
            if let Ok(mut stmt) =
                conn.prepare("SELECT owner, COUNT(*) FROM tasks WHERE status = 'done' GROUP BY owner")
            {
                if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1).map(|n| n as usize)?))) {
                    for (owner, cnt) in rows.flatten() {
                        task_counts.insert(owner, cnt);
                    }
                }
            }
            let best_agent = global_metrics
                .by_agent
                .iter()
                .max_by_key(|(name, m)| {
                    let td = *task_counts.get(*name).unwrap_or(&0) as u64;
                    m.tokens_saved + m.messages * 120 + td * 500
                });

            if let Some((name, am)) = best_agent {
                let td = *task_counts.get(name).unwrap_or(&0);
                let (title, tagline) = quirk_for_agent(name, am.messages, td, am.tokens_saved);
                Some(FavoriteAgentCard {
                    agent_name: name.clone(),
                    runtime: canonical_runtime(name),
                    quirk_title: title,
                    quirk_tagline: tagline,
                    messages: am.messages,
                    tasks_done: td,
                    tokens_saved: am.tokens_saved,
                    preferred_tier: WireTier::T1,
                })
            } else {
                None
            }
        };

        let total_memories: usize = {
            let conn = self.conn.lock().unwrap();
            let obs: i64 = conn
                .query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
                .unwrap_or(0);
            let sums: i64 = conn
                .query_row("SELECT COUNT(*) FROM session_summaries", [], |r| r.get(0))
                .unwrap_or(0);
            (obs + sums) as usize
        };

        let recent_skill_updates = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn.prepare(
                "SELECT s.id, s.project, s.slug, s.title, s.version, s.source, s.status, s.updated_at,
                        COALESCE((SELECT r.change_reason FROM skill_revisions r
                                  WHERE r.skill_id = s.id ORDER BY r.version DESC, r.id DESC LIMIT 1), '')
                 FROM project_skills s
                 ORDER BY s.updated_at DESC LIMIT 8",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(RecentSkillUpdate {
                    skill_id: r.get(0)?,
                    project: r.get(1)?,
                    slug: r.get(2)?,
                    title: r.get(3)?,
                    version: r.get(4)?,
                    source: r.get(5)?,
                    status: r.get(6)?,
                    updated_at: r.get(7)?,
                    change_reason: r.get(8)?,
                })
            })?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let lifetime_savings = LifetimeSavingsCard {
            tokens_actual: global_metrics.tokens_actual,
            tokens_baseline: global_metrics.tokens_baseline,
            tokens_saved: global_metrics.tokens_saved,
            saved_pct: global_metrics.saved_pct,
            estimated_usd_saved: global_metrics.estimated_usd_saved,
            polls_avoided: global_metrics.polls_avoided,
            primary_quota_mem_tokens: global_metrics.primary_quota_mem_tokens,
            zero_quota_streak: global_metrics.primary_quota_mem_tokens == 0,
            fun_equivalent: fun_token_equivalent(global_metrics.tokens_saved),
            total_projects: projects.len(),
            total_skills,
            total_memories,
            online_runners: online_runners_total,
        };

        Ok(OverviewResponse {
            generated_at: Utc::now().to_rfc3339(),
            recent_project,
            favorite_agent,
            lifetime_savings,
            projects_summary: cards,
            recent_skill_updates,
        })
    }

    // ---------- v2.1.0 Project-Scoped Guest Invites ("Vibe Coding with Friends") ----------

    pub fn create_project_invite(
        &self,
        project: &str,
        req: &CreateInviteRequest,
    ) -> Result<(InviteRecord, String)> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let (raw_token, token_prefix, token_hash) = crate::crypto::generate_invite_token();
        let id = format!("inv_{}", &token_hash[..10]);
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let expires_at = req
            .expires_in_secs
            .filter(|s| *s > 0)
            .map(|secs| (now + Duration::seconds(secs as i64)).to_rfc3339());
        let wire_tier = match req.wire_tier.unwrap_or(WireTier::T1) {
            WireTier::T3 => WireTier::T2,
            other => other,
        };
        let label = if req.label.trim().is_empty() {
            "Friend".to_string()
        } else {
            req.label.trim().to_string()
        };
        let created_by = if req.created_by.trim().is_empty() {
            "Host".to_string()
        } else {
            req.created_by.trim().to_string()
        };
        let max_uses = req.max_uses.max(0);
        let scopes_json = serde_json::to_string(&req.scopes)?;

        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO project_invites
                 (id, project, label, token_prefix, token_hash, scopes_json, wire_tier,
                  max_uses, use_count, expires_at, revoked_at, last_used_at, created_by, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, NULL, NULL, ?10, ?11)",
                params![
                    id,
                    project,
                    label,
                    token_prefix,
                    token_hash,
                    scopes_json,
                    wire_tier.as_str(),
                    max_uses,
                    expires_at,
                    created_by,
                    now_s
                ],
            )?;
        }

        let record = self
            .get_project_invite(project, &id)?
            .ok_or_else(|| anyhow::anyhow!("failed to read created invite"))?;
        Ok((record, raw_token))
    }

    pub fn list_project_invites(&self, project: &str) -> Result<Vec<InviteRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, project, label, token_prefix, scopes_json, wire_tier,
                    max_uses, use_count, expires_at, revoked_at, last_used_at, created_by, created_at
             FROM project_invites WHERE project = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![project], row_to_invite)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    pub fn get_project_invite(&self, project: &str, id: &str) -> Result<Option<InviteRecord>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT id, project, label, token_prefix, scopes_json, wire_tier,
                        max_uses, use_count, expires_at, revoked_at, last_used_at, created_by, created_at
                 FROM project_invites WHERE project = ?1 AND id = ?2",
                params![project, id],
                row_to_invite,
            )
            .optional()?;
        Ok(row)
    }

    pub fn revoke_project_invite(&self, project: &str, id: &str) -> Result<Option<InviteRecord>> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE project_invites SET revoked_at = COALESCE(revoked_at, ?1)
                 WHERE project = ?2 AND id = ?3",
                params![now, project, id],
            )?;
        }
        self.get_project_invite(project, id)
    }

    /// Looks up an invite token checking only that it exists, is not revoked, and is not expired.
    /// Does not check `max_uses` or record a use, so callers can decide whether an owner or an
    /// account that already joined with this link may open it again.
    pub fn lookup_active_invite_by_token(&self, raw_token: &str) -> Result<InviteAuthResult> {
        let conn = self.conn.lock().unwrap();
        fetch_active_invite(&conn, raw_token, Utc::now())
    }

    /// Authenticates a raw guest invite token (`skn_inv_...`) by SHA-256 hash.
    /// Pass `increment_use = true` on session/handshake entry and `false` on steady-state API calls.
    pub fn authenticate_invite_token(
        &self,
        raw_token: &str,
        increment_use: bool,
    ) -> Result<InviteAuthResult> {
        let now = Utc::now();
        let conn = self.conn.lock().unwrap();
        let mut rec = match fetch_active_invite(&conn, raw_token, now)? {
            InviteAuthResult::Valid(rec) => *rec,
            other => return Ok(other),
        };
        if rec.max_uses > 0 {
            if increment_use && rec.use_count >= rec.max_uses {
                return Ok(InviteAuthResult::MaxUsesExceeded);
            }
            if !increment_use {
                if rec.use_count > rec.max_uses {
                    return Ok(InviteAuthResult::MaxUsesExceeded);
                }
                if rec.use_count == rec.max_uses {
                    // A used-up link stays usable as a key only while an accountless guest relies on it.
                    let account_uses: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM invite_uses WHERE invite_id = ?1",
                        params![rec.id],
                        |r| r.get(0),
                    )?;
                    if rec.use_count - account_uses <= 0 {
                        return Ok(InviteAuthResult::MaxUsesExceeded);
                    }
                }
            }
        }

        let now_s = now.to_rfc3339();
        if increment_use {
            conn.execute(
                "UPDATE project_invites SET use_count = use_count + 1, last_used_at = ?1 WHERE id = ?2",
                params![now_s, rec.id],
            )?;
            rec.use_count += 1;
        } else {
            conn.execute(
                "UPDATE project_invites SET last_used_at = ?1 WHERE id = ?2",
                params![now_s, rec.id],
            )?;
        }
        rec.last_used_at = Some(now_s);
        rec.status = compute_invite_status(
            rec.expires_at.as_deref(),
            rec.revoked_at.as_deref(),
            rec.max_uses,
            rec.use_count,
            now,
        );
        Ok(InviteAuthResult::Valid(Box::new(rec)))
    }

    // ---------- v2.1.0 Per-Project AES-256-GCM Envelope Encryption Keys ----------

    pub fn get_project_key(&self, project: &str) -> Result<Option<ProjectKeyRecord>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at
                 FROM project_keys WHERE project = ?1",
                params![project],
                |r| {
                    Ok(ProjectKeyRecord {
                        project: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                        key_fingerprint: r.get(2)?,
                        wrapped_dek_b64: r.get(3)?,
                        created_at: r.get(4)?,
                        updated_at: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_project_key(
        &self,
        project: &str,
        enabled: bool,
        key_fingerprint: &str,
        wrapped_dek_b64: &str,
    ) -> Result<ProjectKeyRecord> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO project_keys (project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(project) DO UPDATE SET
                   enabled = excluded.enabled,
                   key_fingerprint = excluded.key_fingerprint,
                   wrapped_dek_b64 = excluded.wrapped_dek_b64,
                   updated_at = excluded.updated_at",
                params![
                    project,
                    if enabled { 1 } else { 0 },
                    key_fingerprint,
                    wrapped_dek_b64,
                    now
                ],
            )?;
        }
        self.get_project_key(project)?
            .ok_or_else(|| anyhow::anyhow!("failed to read upserted project key"))
    }

    pub fn get_project_encryption_status(&self, project: &str) -> Result<ProjectEncryptionStatus> {
        if let Some(k) = self.get_project_key(project)? {
            Ok(ProjectEncryptionStatus {
                project: k.project,
                enabled: k.enabled,
                key_fingerprint: k.key_fingerprint,
                created_at: k.created_at,
                updated_at: k.updated_at,
            })
        } else {
            Ok(ProjectEncryptionStatus {
                project: project.to_string(),
                enabled: false,
                key_fingerprint: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
            })
        }
    }

    /// Returns the project DEK ONLY when encryption is currently enabled (for sealing new writes).
    pub fn get_project_dek_for_write(
        &self,
        project: &str,
        master_key: &[u8; 32],
    ) -> Result<Option<[u8; 32]>> {
        let Some(rec) = self.get_project_key(project)? else {
            return Ok(None);
        };
        if !rec.enabled || rec.wrapped_dek_b64.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(crate::crypto::unwrap_dek(
            master_key,
            &rec.wrapped_dek_b64,
        )?))
    }

    /// Returns the project DEK whenever a wrapped key exists (even if later toggled off, so old `ENC:v1:` rows stay readable!).
    pub fn get_project_dek_for_read(
        &self,
        project: &str,
        master_key: &[u8; 32],
    ) -> Result<Option<[u8; 32]>> {
        let Some(rec) = self.get_project_key(project)? else {
            return Ok(None);
        };
        if rec.wrapped_dek_b64.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(crate::crypto::unwrap_dek(
            master_key,
            &rec.wrapped_dek_b64,
        )?))
    }

    /// Enables, disables, or rotates per-project AES-256-GCM envelope encryption atomically.
    /// When rotating an existing DEK, re-seals ALL `ENC:v1:` DB rows (messages, observations,
    /// user_prompts, sessions, session_summaries) AND saves the new wrapped DEK inside a SINGLE
    /// SQLite transaction; any decryption failure aborts and rolls back so zero rows are orphaned.
    pub fn configure_project_encryption(
        &self,
        project: &str,
        master_key: &[u8; 32],
        enabled: bool,
        rotate: bool,
    ) -> Result<EncryptionConfigOutcome> {
        let _ = self.ensure_project(project, None, WireTier::T1, "")?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;

        let existing: Option<ProjectKeyRecord> = tx
            .query_row(
                "SELECT project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at
                 FROM project_keys WHERE project = ?1",
                params![project],
                |r| {
                    Ok(ProjectKeyRecord {
                        project: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                        key_fingerprint: r.get(2)?,
                        wrapped_dek_b64: r.get(3)?,
                        created_at: r.get(4)?,
                        updated_at: r.get(5)?,
                    })
                },
            )
            .optional()?;

        let existing_dek = match &existing {
            Some(rec) if !rec.wrapped_dek_b64.trim().is_empty() => {
                Some(crate::crypto::unwrap_dek(master_key, &rec.wrapped_dek_b64)?)
            }
            _ => None,
        };

        let (final_enabled, fp, wrapped, old_dek_out, new_dek_out) =
            if rotate || (enabled && existing_dek.is_none()) {
                let new_dek = crate::crypto::generate_dek();
                let fp = crate::crypto::key_fingerprint(&new_dek);
                let wrapped = crate::crypto::wrap_dek(master_key, &new_dek)?;
                if let Some(old_dek) = existing_dek {
                    reencrypt_project_db_rows_tx(&tx, project, &old_dek, &new_dek)?;
                }
                (enabled, fp, wrapped, existing_dek, Some(new_dek))
            } else if let Some(prev) = &existing {
                (
                    enabled,
                    prev.key_fingerprint.clone(),
                    prev.wrapped_dek_b64.clone(),
                    None,
                    existing_dek,
                )
            } else {
                (false, String::new(), String::new(), None, None)
            };

        tx.execute(
            "INSERT INTO project_keys (project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(project) DO UPDATE SET
               enabled = excluded.enabled,
               key_fingerprint = excluded.key_fingerprint,
               wrapped_dek_b64 = excluded.wrapped_dek_b64,
               updated_at = excluded.updated_at",
            params![
                project,
                if final_enabled { 1 } else { 0 },
                fp,
                wrapped,
                now
            ],
        )?;

        let rec = tx.query_row(
            "SELECT project, enabled, key_fingerprint, wrapped_dek_b64, created_at, updated_at
             FROM project_keys WHERE project = ?1",
            params![project],
            |r| {
                Ok(ProjectKeyRecord {
                    project: r.get(0)?,
                    enabled: r.get::<_, i64>(1)? != 0,
                    key_fingerprint: r.get(2)?,
                    wrapped_dek_b64: r.get(3)?,
                    created_at: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            },
        )?;

        tx.commit()?;

        Ok(EncryptionConfigOutcome {
            status: ProjectEncryptionStatus {
                project: rec.project,
                enabled: rec.enabled,
                key_fingerprint: rec.key_fingerprint,
                created_at: rec.created_at,
                updated_at: rec.updated_at,
            },
            old_dek: old_dek_out,
            new_dek: new_dek_out,
        })
    }

    /// Atomically re-seals all existing `ENC:v1:` text fields across messages and all 4 memory tables
    /// (`messages`, `observations`, `user_prompts`, `sessions`, `session_summaries`).
    /// Aborts and rolls back if any sealed value fails to decrypt with `old_dek`.
    pub fn reencrypt_project_db_rows(
        &self,
        project: &str,
        old_dek: &[u8; 32],
        new_dek: &[u8; 32],
    ) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        let updated = reencrypt_project_db_rows_tx(&tx, project, old_dek, new_dek)?;
        tx.commit()?;
        Ok(updated)
    }

    // ---------- v2.1.0 SQL-Level Project-Scoped IDOR Prevention Helpers ----------

    pub fn get_scratch_meta_for_project(
        &self,
        project: &str,
        handle: &str,
    ) -> Result<Option<ScratchObject>> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        conn.query_row(
            "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
             FROM scratch_objects WHERE project = ?1 AND handle = ?2",
            params![project, norm],
            Self::row_to_scratch,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_scratch_pin_for_project(
        &self,
        project: &str,
        handle: &str,
        pinned: bool,
    ) -> Result<Option<ScratchObject>> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        let n = conn.execute(
            "UPDATE scratch_objects SET pinned = ?1 WHERE project = ?2 AND handle = ?3",
            params![if pinned { 1 } else { 0 }, project, norm],
        )?;
        if n == 0 {
            return Ok(None);
        }
        conn.query_row(
            "SELECT handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at
             FROM scratch_objects WHERE project = ?1 AND handle = ?2",
            params![project, norm],
            Self::row_to_scratch,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_scratch_meta_for_project(&self, project: &str, handle: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let norm = normalize_handle(handle);
        let n = conn.execute(
            "DELETE FROM scratch_objects WHERE project = ?1 AND handle = ?2",
            params![project, norm],
        )?;
        Ok(n > 0)
    }

    pub fn get_plan_toc_for_project(&self, project: &str, plan_id: &str) -> Result<Vec<PlanSection>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT ps.slug, ps.level, ps.heading, ps.est_tokens
             FROM plan_sections ps
             JOIN plans p ON p.id = ps.plan_id
             WHERE p.project = ?1 AND ps.plan_id = ?2
             ORDER BY ps.idx ASC",
        )?;
        let rows = stmt.query_map(params![project, plan_id], |r| {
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

    pub fn get_plan_section_for_project(
        &self,
        project: &str,
        plan_id: &str,
        slug: &str,
    ) -> Result<Option<PlanSection>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT ps.slug, ps.level, ps.heading, ps.est_tokens, ps.content
             FROM plan_sections ps
             JOIN plans p ON p.id = ps.plan_id
             WHERE p.project = ?1 AND ps.plan_id = ?2 AND ps.slug = ?3",
            params![project, plan_id, slug],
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

    pub fn fetch_memory_records_for_project(
        &self,
        project: &str,
        req: &MemoryFetchRequest,
    ) -> Result<(Vec<Observation>, Vec<SessionSummary>, Vec<UserPrompt>)> {
        let conn = self.conn.lock().unwrap();
        let mut obs = Vec::new();
        for &id in &req.observation_ids {
            if let Some(o) = conn
                .query_row(
                    "SELECT id, memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, prompt_number, discovery_tokens, created_at_epoch
                     FROM observations WHERE project = ?1 AND id = ?2",
                    params![project, id],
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
                     FROM session_summaries WHERE project = ?1 AND id = ?2",
                    params![project, id],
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
                     FROM user_prompts WHERE project = ?1 AND id = ?2",
                    params![project, id],
                    Self::row_to_prompt,
                )
                .optional()?
            {
                prompts.push(p);
            }
        }
        Ok((obs, sums, prompts))
    }
}

fn reencrypt_field(val: &str, old_dek: &[u8; 32], new_dek: &[u8; 32]) -> Result<(String, bool)> {
    if !val.starts_with(crate::crypto::ENC_TEXT_PREFIX) {
        return Ok((val.to_string(), false));
    }
    let plain = crate::crypto::open_text(old_dek, val)?;
    let resealed = crate::crypto::seal_text(new_dek, &plain)?;
    Ok((resealed, true))
}

fn reencrypt_project_db_rows_tx(
    tx: &rusqlite::Transaction<'_>,
    project: &str,
    old_dek: &[u8; 32],
    new_dek: &[u8; 32],
) -> Result<usize> {
    let mut updated = 0usize;

    // 1. messages.text
    let msg_rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, text FROM messages WHERE project = ?1 AND text LIKE 'ENC:v1:%'",
        )?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, sealed) in msg_rows {
        let (resealed, _) = reencrypt_field(&sealed, old_dek, new_dek)?;
        tx.execute("UPDATE messages SET text = ?1 WHERE id = ?2", params![resealed, id])?;
        updated += 1;
    }

    // 1b. wake_activity_steps.text
    let act_rows: Vec<(String, i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT wake_id, n, text FROM wake_activity_steps WHERE project = ?1 AND text LIKE 'ENC:v1:%'",
        )?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (wid, n, sealed) in act_rows {
        let (resealed, _) = reencrypt_field(&sealed, old_dek, new_dek)?;
        tx.execute(
            "UPDATE wake_activity_steps SET text = ?1 WHERE wake_id = ?2 AND n = ?3",
            params![resealed, wid, n],
        )?;
        updated += 1;
    }

    // 2. observations.{title, subtitle, narrative}
    let obs_rows: Vec<(i64, String, Option<String>, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, title, subtitle, narrative FROM observations
             WHERE project = ?1
               AND (title LIKE 'ENC:v1:%' OR subtitle LIKE 'ENC:v1:%' OR narrative LIKE 'ENC:v1:%')",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, title, subtitle, narrative) in obs_rows {
        let (new_title, c1) = reencrypt_field(&title, old_dek, new_dek)?;
        let (new_sub, c2) = match subtitle {
            Some(s) => {
                let (ns, c) = reencrypt_field(&s, old_dek, new_dek)?;
                (Some(ns), c)
            }
            None => (None, false),
        };
        let (new_nar, c3) = reencrypt_field(&narrative, old_dek, new_dek)?;
        if c1 || c2 || c3 {
            tx.execute(
                "UPDATE observations SET title = ?1, subtitle = ?2, narrative = ?3 WHERE id = ?4",
                params![new_title, new_sub, new_nar, id],
            )?;
            updated += 1;
        }
    }

    // 2b. memory_jobs.payload
    let job_rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT id, payload FROM memory_jobs WHERE project = ?1 AND payload LIKE 'ENC:v1:%'")?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, sealed) in job_rows {
        let (resealed, _) = reencrypt_field(&sealed, old_dek, new_dek)?;
        tx.execute("UPDATE memory_jobs SET payload = ?1 WHERE id = ?2", params![resealed, id])?;
        updated += 1;
    }

    // 3. user_prompts.prompt_text
    let prompt_rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, prompt_text FROM user_prompts WHERE project = ?1 AND prompt_text LIKE 'ENC:v1:%'",
        )?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, sealed) in prompt_rows {
        let (resealed, _) = reencrypt_field(&sealed, old_dek, new_dek)?;
        tx.execute(
            "UPDATE user_prompts SET prompt_text = ?1 WHERE id = ?2",
            params![resealed, id],
        )?;
        updated += 1;
    }

    // 4. sessions.initial_prompt
    let sess_rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, initial_prompt FROM sessions WHERE project = ?1 AND initial_prompt LIKE 'ENC:v1:%'",
        )?;
        let rows = stmt.query_map(params![project], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, sealed) in sess_rows {
        let (resealed, _) = reencrypt_field(&sealed, old_dek, new_dek)?;
        tx.execute(
            "UPDATE sessions SET initial_prompt = ?1 WHERE id = ?2",
            params![resealed, id],
        )?;
        updated += 1;
    }

    // 5. session_summaries.{request, investigated, learned, completed, next_steps}
    let sum_rows: Vec<(i64, String, String, String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, request, investigated, learned, completed, next_steps FROM session_summaries
             WHERE project = ?1
               AND (request LIKE 'ENC:v1:%' OR investigated LIKE 'ENC:v1:%'
                    OR learned LIKE 'ENC:v1:%' OR completed LIKE 'ENC:v1:%'
                    OR next_steps LIKE 'ENC:v1:%')",
        )?;
        let rows = stmt.query_map(params![project], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, req, inv, lrn, cmp, nxt) in sum_rows {
        let (n_req, c1) = reencrypt_field(&req, old_dek, new_dek)?;
        let (n_inv, c2) = reencrypt_field(&inv, old_dek, new_dek)?;
        let (n_lrn, c3) = reencrypt_field(&lrn, old_dek, new_dek)?;
        let (n_cmp, c4) = reencrypt_field(&cmp, old_dek, new_dek)?;
        let (n_nxt, c5) = reencrypt_field(&nxt, old_dek, new_dek)?;
        if c1 || c2 || c3 || c4 || c5 {
            tx.execute(
                "UPDATE session_summaries SET request = ?1, investigated = ?2, learned = ?3, completed = ?4, next_steps = ?5 WHERE id = ?6",
                params![n_req, n_inv, n_lrn, n_cmp, n_nxt, id],
            )?;
            updated += 1;
        }
    }

    Ok(updated)
}

fn fetch_active_invite(
    conn: &rusqlite::Connection,
    raw_token: &str,
    now: DateTime<Utc>,
) -> Result<InviteAuthResult> {
    let trimmed = raw_token.trim();
    if !trimmed.starts_with("skn_inv_") || trimmed.len() < 16 {
        return Ok(InviteAuthResult::Invalid);
    }
    let token_hash = sha256_hex(trimmed.as_bytes());
    let rec_opt = conn
        .query_row(
            "SELECT id, project, label, token_prefix, scopes_json, wire_tier,
                    max_uses, use_count, expires_at, revoked_at, last_used_at, created_by, created_at
             FROM project_invites WHERE token_hash = ?1",
            params![token_hash],
            row_to_invite,
        )
        .optional()?;
    let Some(rec) = rec_opt else {
        return Ok(InviteAuthResult::Invalid);
    };
    if rec.revoked_at.is_some() {
        return Ok(InviteAuthResult::Revoked);
    }
    if let Some(exp) = &rec.expires_at {
        if let Ok(dt) = DateTime::parse_from_rfc3339(exp) {
            if dt.with_timezone(&Utc) <= now {
                return Ok(InviteAuthResult::Expired);
            }
        }
    }
    Ok(InviteAuthResult::Valid(Box::new(rec)))
}

fn compute_invite_status(
    expires_at: Option<&str>,
    revoked_at: Option<&str>,
    max_uses: i64,
    use_count: i64,
    now: DateTime<Utc>,
) -> String {
    if revoked_at.is_some() {
        return "revoked".to_string();
    }
    if let Some(exp) = expires_at {
        if let Ok(dt) = DateTime::parse_from_rfc3339(exp) {
            if dt.with_timezone(&Utc) <= now {
                return "expired".to_string();
            }
        }
    }
    if max_uses > 0 && use_count > max_uses {
        return "expired".to_string();
    }
    "active".to_string()
}

fn row_to_invite(r: &rusqlite::Row<'_>) -> rusqlite::Result<InviteRecord> {
    let scopes_s: String = r.get(4)?;
    let tier_s: String = r.get(5)?;
    let max_uses: i64 = r.get(6)?;
    let use_count: i64 = r.get(7)?;
    let expires_at: Option<String> = r.get(8)?;
    let revoked_at: Option<String> = r.get(9)?;
    let last_used_at: Option<String> = r.get(10)?;
    let status = compute_invite_status(
        expires_at.as_deref(),
        revoked_at.as_deref(),
        max_uses,
        use_count,
        Utc::now(),
    );
    Ok(InviteRecord {
        id: r.get(0)?,
        project: r.get(1)?,
        label: r.get(2)?,
        token_prefix: r.get(3)?,
        scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        wire_tier: WireTier::parse_str(&tier_s).unwrap_or(WireTier::T1),
        max_uses,
        use_count,
        expires_at,
        revoked_at,
        last_used_at,
        status,
        created_by: r.get(11)?,
        created_at: r.get(12)?,
    })
}

fn row_to_skill(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectSkill> {
    let ta_s: String = r.get(5)?;
    let gl_s: String = r.get(7)?;
    Ok(ProjectSkill {
        id: r.get(0)?,
        project: r.get(1)?,
        slug: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        target_agents: serde_json::from_str(&ta_s).unwrap_or_else(|_| vec!["*".to_string()]),
        trigger_mode: r.get(6)?,
        file_globs: serde_json::from_str(&gl_s).unwrap_or_default(),
        body_md: r.get(8)?,
        version: r.get(9)?,
        source: r.get(10)?,
        pinned: r.get::<_, i64>(11)? != 0,
        status: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

/// `user:<id>` and since when, if the computer belongs to a member.
fn member_of_device(conn: &rusqlite::Connection, device_fp: &str) -> Result<Option<(String, String)>> {
    Ok(conn
        .query_row(
            "SELECT 'user:' || u.id, d.created_at FROM devices d JOIN users u ON u.id = d.owner_user_id
             WHERE d.device_fp = ?1 AND d.device_fp != '' AND d.status = 'approved' AND u.role = 'member'",
            params![device_fp],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// What a worker may start, by the names the Hub uses. `*` is from before workers listed their programs.
fn found_agents(allowed: &[String]) -> Vec<String> {
    let mut found: Vec<String> = if allowed.iter().any(|a| a == "*") {
        ["claude", "gemini", "codex"].map(String::from).to_vec()
    } else {
        allowed.iter().map(|a| canonical_runtime(a)).collect()
    };
    found.dedup();
    found
}

fn agent_switches(conn: &Connection, runner_id: &str, project: &str) -> Result<HashMap<String, bool>> {
    let mut stmt = conn.prepare("SELECT runtime, is_on FROM agent_switches WHERE runner_id = ?1 AND project = ?2 COLLATE NOCASE")?;
    let rows = stmt.query_map(params![runner_id, project], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A wake that waits for a computer is for the one it names. A member's computer also takes no other person's
/// wake that names none, nor one from before it was connected.
fn is_wake_for(w: &WakeRequest, runner: &WakeRunner, member: Option<&(String, String)>) -> bool {
    if !w.runner_id.is_empty() {
        return w.runner_id == runner.runner_id;
    }
    let named = crate::skills::parse_agent_id(&w.target_agent_id).map(|(_, computer)| computer);
    if named.as_ref().is_some_and(|c| *c != runner.computer()) {
        return false;
    }
    // What somebody else asked of any computer is for one whose worker is new enough.
    if named.is_none() && !runner.knows_who_asked() && w.owner_key != member.map_or("host", |(owner, _)| owner) {
        return false;
    }
    member.is_none_or(|(owner, since)| w.owner_key == *owner || (named.is_some() && w.created_at >= *since))
}

fn row_to_wake(r: &rusqlite::Row<'_>) -> rusqlite::Result<WakeRequest> {
    Ok(WakeRequest {
        id: r.get(0)?,
        project: r.get(1)?,
        sprint: r.get(2)?,
        target_agent: r.get(3)?,
        target_agent_id: r.get(4)?,
        runner_id: r.get(5)?,
        requested_by: r.get(6)?,
        prompt: r.get(7)?,
        resume_session_id: r.get(8)?,
        fork_session: r.get::<_, i64>(9)? != 0,
        conversation_id: r.get(10)?,
        owner_key: r.get(11)?,
        handoff_context: r.get(12)?,
        model: String::new(),
        effort: String::new(),
        status: r.get(13)?,
        result_note: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

fn row_to_conversation(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentConversationRecord> {
    let run_s: String = r.get(8)?;
    Ok(AgentConversationRecord {
        id: r.get(0)?,
        project: r.get(1)?,
        agent_id: r.get(2)?,
        owner_key: r.get(3)?,
        runtime: r.get(4)?,
        runner_id: r.get(5)?,
        tool_session_id: r.get(6)?,
        state: r.get(7)?,
        running: serde_json::from_str(&run_s).unwrap_or_default(),
        started_at: r.get(9)?,
        last_activity_at: r.get(10)?,
        last_activity_epoch: r.get(11)?,
        ends_at: r.get(12)?,
        ended_at: r.get(13)?,
        end_reason: r.get(14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use crate::skills::compile_skill_bundle;

    #[test]
    fn an_answer_to_one_wake_does_not_count_for_the_next() {
        let db = SkeinDb::open_in_memory().unwrap();
        let say = |wake: Option<&str>| {
            db.insert_message_v3(
                "p", "s1", "Claude", Some("claude@mac"), "agent", "Paul", "reply", "", None, WireTier::T1, "hi",
                "chat", &[], wake, None, 1, 0, None, None,
            )
            .unwrap();
        };
        let answered =
            |wake: &str| db.agent_posted_since("p", "s1", "claude@mac", "claude", "2000-01-01T00:00:00Z", wake).unwrap();
        say(Some("wk_1"));
        assert!(answered("wk_1"));
        assert!(!answered("wk_2"));
        // An agent that posts by itself may not know its wake.
        say(None);
        assert!(answered("wk_2"));
    }

    #[test]
    fn bootstrap_swap_agent_evolve_and_revert_skills() {
        let db = SkeinDb::open_in_memory().unwrap();
        let (skills, count) = db
            .bootstrap_project_skills("my-app", &["rust".into()], Some("Test app"), false)
            .unwrap();
        assert!(count >= 4);
        assert!(skills.iter().any(|s| s.slug == "skein-team-workflow"));
        assert!(skills.iter().any(|s| s.slug == "claude-runtime-playbook"));
        assert!(skills.iter().any(|s| s.slug == "gemini-antigravity-playbook"));

        // Swap in codex mid-project -> auto-adds codex playbook without deleting anything
        let (_agent, added) = db
            .upsert_project_agent(
                "my-app",
                &ProjectAgentInput {
                    runtime: "codex".into(),
                    display_name: None,
                    role_hint: None,
                    enabled: true,
                    preferred_tier: Some(WireTier::T1),
                },
            )
            .unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].slug, "codex-runtime-playbook");

        // Update skill -> version bumps to 2 -> revert restores v1
        let target = &skills[0];
        let v2 = db
            .update_skill(
                "my-app",
                &target.id,
                &UpdateSkillRequest {
                    body_md: Some("# Evolved v2 body".into()),
                    change_reason: Some("Learned gotcha".into()),
                    author: Some("skein-auto".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(v2.version, 2);
        let revs = db.list_skill_revisions("my-app", &target.id).unwrap();
        assert_eq!(revs.len(), 2);

        let reverted = db.revert_skill("my-app", &target.id, 1, "user").unwrap();
        assert_eq!(reverted.version, 3);
        assert_eq!(reverted.body_md, target.body_md);

        // Compile universal bundle
        let settings = db.get_project_settings("my-app").unwrap();
        let agents = db.list_project_agents("my-app").unwrap();
        let all_skills = db.list_skills("my-app", None, None).unwrap();
        let bundle = compile_skill_bundle("my-app", &settings, &agents, &all_skills, "all");
        assert!(bundle.agents_md_block.contains("<!-- SKEIN:MANAGED:START -->"));
        assert!(bundle.files.iter().any(|f| f.path.starts_with(".agents/skills/")));
        assert!(bundle.files.iter().any(|f| f.path.starts_with(".claude/skills/")));
    }

    #[test]
    fn multi_workstation_git_snapshot_merge_and_scrub() {
        let db = SkeinDb::open_in_memory().unwrap();
        let _ = db
            .upsert_git_snapshot(
                "skein",
                &GitSnapshotInput {
                    source_id: "macbook".into(),
                    agent_name: "Neon-Core".into(),
                    repo_name: "paulsperfectpc/Skein".into(),
                    remote_url: "https://paul:secret@github.com/paulsperfectpc/Skein.git".into(),
                    default_branch: "main".into(),
                    current_branch: "feat/core".into(),
                    head_sha: "aaaa111".into(),
                    dirty_modified: 0,
                    dirty_untracked: 0,
                    dirty_staged: 0,
                    ahead: 2,
                    behind: 0,
                    branches: vec![GitBranch {
                        name: "feat/core".into(),
                        sha: "aaaa111".into(),
                        upstream: "origin/feat/core".into(),
                        ahead: 2,
                        behind: 0,
                        is_current: true,
                        last_commit_msg: "core commit".into(),
                        last_commit_author: "Neon-Core".into(),
                        last_commit_at: "2026-12-21T23:00:00Z".into(),
                        owner_agent: "Neon-Core".into(),
                    }],
                    commits: vec![],
                    prs: vec![],
                },
            )
            .unwrap();

        let ov = db
            .upsert_git_snapshot(
                "skein",
                &GitSnapshotInput {
                    source_id: "desktop".into(),
                    agent_name: "Claude".into(),
                    repo_name: "paulsperfectpc/Skein".into(),
                    remote_url: "https://github.com/paulsperfectpc/Skein.git".into(),
                    default_branch: "main".into(),
                    current_branch: "feat/web".into(),
                    head_sha: "bbbb222".into(),
                    dirty_modified: 2,
                    dirty_untracked: 1,
                    dirty_staged: 0,
                    ahead: 1,
                    behind: 0,
                    branches: vec![GitBranch {
                        name: "feat/web".into(),
                        sha: "bbbb222".into(),
                        upstream: "".into(),
                        ahead: 1,
                        behind: 0,
                        is_current: true,
                        last_commit_msg: "web commit".into(),
                        last_commit_author: "Claude".into(),
                        last_commit_at: "2026-12-21T23:05:00Z".into(),
                        owner_agent: "Claude".into(),
                    }],
                    commits: vec![],
                    prs: vec![GitPr {
                        number: 14,
                        title: "Sprint 2".into(),
                        state: "open".into(),
                        draft: false,
                        head_branch: "feat/core".into(),
                        base_branch: "main".into(),
                        author: "paulsperfectpc".into(),
                        url: "https://github.com/paulsperfectpc/Skein/pull/14".into(),
                        checks_status: "passing".into(),
                        updated_at: "2026-12-21T23:06:00Z".into(),
                    }],
                },
            )
            .unwrap();

        assert!(!ov.remote_url.contains("secret"));
        assert_eq!(ov.workstations.len(), 2);
        assert_eq!(ov.branches.len(), 2);
        assert_eq!(ov.open_prs.len(), 1);
        assert_eq!(ov.health_state, "dirty");
        assert!(ov.health_label.contains("2 unsaved edits"));
    }

    #[test]
    fn wake_runner_and_request_lifecycle() {
        let db = SkeinDb::open_in_memory().unwrap();
        let runner = db
            .upsert_wake_runner(&RunnerHeartbeatRequest {
                runner_id: "win-desktop".into(),
                name: "Paul-Windows-Desktop".into(),
                os: "windows".into(),
                device_fp: "fp123".into(),
                projects: vec!["skein".into()],
                projects_meta: vec![],
                agents: vec!["claude".into(), "gemini".into()],
                transport: "nats".into(),
                status: "online".into(),
            })
            .unwrap();
        assert!(runner.is_online);

        let wake = db
            .create_wake_request(
                "skein",
                &CreateWakeRequest {
                    sprint: "s1".into(),
                    target_agent: "claude".into(),
                    requested_by: "Paul".into(),
                    prompt: "Check failing test".into(),
                    resume_session_id: "".into(),
                    fork_session: false,
                    post_to_board: true,
                },
                &runner.runner_id,
            )
            .unwrap();
        assert_eq!(wake.status, "dispatched");
        assert_eq!(db.pending_wakes_for_runner(&runner).unwrap().len(), 1);

        let done = db
            .update_wake_status(
                "skein",
                &wake.id,
                &UpdateWakeStatusRequest {
                    runner_id: runner.runner_id.clone(),
                    status: "completed".into(),
                    result_note: "Fixed unit test".into(),
                    stdout_reply: None,
                    tool_session_id: None,
                    conversation_state: None,
                    running: None,
                    resume_fallback_used: false,
                },
            )
            .unwrap();
        assert_eq!(done.status, "completed");
        assert!(db.pending_wakes_for_runner(&runner).unwrap().is_empty());

        // A wake that was running when the computer went down must not block the agent for good.
        let check_in = |status: &str| {
            db.upsert_wake_runner(&RunnerHeartbeatRequest {
                runner_id: runner.runner_id.clone(),
                name: runner.name.clone(),
                os: runner.os.clone(),
                device_fp: runner.device_fp.clone(),
                projects: runner.projects.clone(),
                projects_meta: vec![],
                agents: runner.agents.clone(),
                transport: runner.transport.clone(),
                status: status.into(),
            })
            .unwrap()
        };
        let ask = |prompt: &str| {
            db.create_wake_request(
                "skein",
                &CreateWakeRequest {
                    sprint: "s1".into(),
                    target_agent: "claude".into(),
                    requested_by: "Paul".into(),
                    prompt: prompt.into(),
                    resume_session_id: "".into(),
                    fork_session: false,
                    post_to_board: true,
                },
                &runner.runner_id,
            )
            .unwrap()
        };
        let cut_off = ask("long job");
        assert!(db.claim_wake_request("skein", &cut_off.id, &runner.runner_id).unwrap());
        let waiting = ask("next question");
        check_in("online");
        assert!(db.pending_wakes_for_runner(&runner).unwrap().is_empty());
        check_in("started");
        let pending = db.pending_wakes_for_runner(&runner).unwrap();
        assert_eq!(pending.iter().map(|w| &w.id).collect::<Vec<_>>(), [&waiting.id]);
        assert_eq!(db.get_wake_request("skein", &cut_off.id).unwrap().unwrap().status, "failed");
    }

    #[test]
    fn project_invites_lifecycle_scopes_max_uses_and_revocation() {
        let db = SkeinDb::open_in_memory().unwrap();
        let (inv, raw_tok) = db
            .create_project_invite(
                "alpha",
                &CreateInviteRequest {
                    label: "Alex".into(),
                    expires_in_secs: Some(3600),
                    max_uses: 2,
                    wire_tier: Some(WireTier::T3), // must clamp to T2
                    scopes: InviteScopes::default(),
                    created_by: "Paul".into(),
                    email: None,
                },
            )
            .unwrap();
        assert!(raw_tok.starts_with("skn_inv_"));
        assert_eq!(inv.project, "alpha");
        assert_eq!(inv.status, "active");
        assert_eq!(inv.wire_tier, WireTier::T2);
        assert!(!inv.scopes.can_read_memory);
        assert!(!inv.scopes.can_wake_runners);
        assert!(inv.scopes.can_read_board);

        // Steady-state call does not burn use_count
        match db.authenticate_invite_token(&raw_tok, false).unwrap() {
            InviteAuthResult::Valid(rec) => assert_eq!(rec.use_count, 0),
            other => panic!("expected Valid, got {other:?}"),
        }
        // Session calls increment up to max_uses (2); steady-state calls keep working for active guest!
        match db.authenticate_invite_token(&raw_tok, true).unwrap() {
            InviteAuthResult::Valid(rec) => assert_eq!(rec.use_count, 1),
            other => panic!("expected Valid, got {other:?}"),
        }
        match db.authenticate_invite_token(&raw_tok, true).unwrap() {
            InviteAuthResult::Valid(rec) => assert_eq!(rec.use_count, 2),
            other => panic!("expected Valid, got {other:?}"),
        }
        // Steady-state (increment_use=false) still allowed when use_count == max_uses!
        match db.authenticate_invite_token(&raw_tok, false).unwrap() {
            InviteAuthResult::Valid(rec) => assert_eq!(rec.use_count, 2),
            other => panic!("expected steady-state Valid at max_uses, got {other:?}"),
        }
        // New entry (increment_use=true) is blocked once use_count >= max_uses!
        assert!(matches!(
            db.authenticate_invite_token(&raw_tok, true).unwrap(),
            InviteAuthResult::MaxUsesExceeded
        ));

        // Exact case-sensitive project jail check on AuthPrincipal
        let guest = AuthPrincipal::Guest {
            ctx: IdentityContext::open_dev(),
            invite: Box::new(inv.clone()),
        };
        assert!(guest.can_access_project("alpha"));
        assert!(!guest.can_access_project("Alpha"));

        // Second invite: revoke immediately -> Revoked
        let (inv2, raw2) = db
            .create_project_invite(
                "alpha",
                &CreateInviteRequest {
                    label: "Sam".into(),
                    expires_in_secs: Some(3600),
                    max_uses: 0,
                    wire_tier: None,
                    scopes: InviteScopes::default(),
                    created_by: "Paul".into(),
                    email: None,
                },
            )
            .unwrap();
        let revoked = db.revoke_project_invite("alpha", &inv2.id).unwrap().unwrap();
        assert_eq!(revoked.status, "revoked");
        assert!(matches!(
            db.authenticate_invite_token(&raw2, false).unwrap(),
            InviteAuthResult::Revoked
        ));
        assert!(matches!(
            db.authenticate_invite_token("skn_inv_deadbeef00000000", false).unwrap(),
            InviteAuthResult::Invalid
        ));
        assert_eq!(db.list_project_invites("alpha").unwrap().len(), 2);
    }

    #[test]
    fn project_keys_enable_toggle_and_rotate() {
        let db = SkeinDb::open_in_memory().unwrap();
        let master = crate::crypto::generate_dek();
        assert!(!db.get_project_encryption_status("beta").unwrap().enabled);

        let out1 = db
            .configure_project_encryption("beta", &master, true, false)
            .unwrap();
        assert!(out1.status.enabled);
        assert!(out1.status.key_fingerprint.starts_with("dek_"));
        assert!(out1.old_dek.is_none());
        let dek1 = out1.new_dek.unwrap();

        // Seal rows across ALL 5 tables (messages, observations, user_prompts, sessions, session_summaries)
        let sealed_msg = crate::crypto::seal_text(&dek1, "top secret msg").unwrap();
        let sealed_nar = crate::crypto::seal_text(&dek1, "top secret narrative").unwrap();
        let sealed_prm = crate::crypto::seal_text(&dek1, "top secret prompt").unwrap();
        let sealed_init = crate::crypto::seal_text(&dek1, "top secret initial").unwrap();
        let sealed_sum = crate::crypto::seal_text(&dek1, "top secret learned").unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO messages (project, sprint, sender, recipient, kind, tier, text, created_at)
                 VALUES ('beta', 's1', 'Host', 'All', 'handoff', 'T1', ?1, '2026-12-24T00:00:00Z')",
                params![sealed_msg],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions (content_session_id, memory_session_id, project, agent_runtime, agent_name, initial_prompt, started_at_epoch)
                 VALUES ('cs-beta', 'ms-beta', 'beta', 'claude', 'Claude', ?1, 1700000000)",
                params![sealed_init],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_prompts (content_session_id, project, prompt_number, prompt_text, created_at_epoch)
                 VALUES ('cs-beta', 'beta', 1, ?1, 1700000001)",
                params![sealed_prm],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO observations (memory_session_id, project, agent_name, type, title, narrative, created_at_epoch)
                 VALUES ('ms-beta', 'beta', 'Claude', 'note', 'T', ?1, 1700000002)",
                params![sealed_nar],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session_summaries (memory_session_id, project, request, investigated, learned, completed, next_steps, created_at_epoch)
                 VALUES ('ms-beta', 'beta', 'req', 'inv', ?1, 'cmp', 'nxt', 1700000003)",
                params![sealed_sum],
            )
            .unwrap();
        }
        let out_off = db
            .configure_project_encryption("beta", &master, false, false)
            .unwrap();
        assert!(!out_off.status.enabled);
        assert!(db.get_project_dek_for_write("beta", &master).unwrap().is_none());
        let read_dek = db.get_project_dek_for_read("beta", &master).unwrap().unwrap();
        assert_eq!(read_dek, dek1);

        // Rotate DEK -> atomically re-encrypts ALL 5 tables so dek2 decrypts every row!
        let out2 = db
            .configure_project_encryption("beta", &master, true, true)
            .unwrap();
        assert!(out2.status.enabled);
        assert_ne!(out2.status.key_fingerprint, out1.status.key_fingerprint);
        assert_eq!(out2.old_dek.unwrap(), dek1);
        let dek2 = out2.new_dek.unwrap();
        {
            let conn = db.conn.lock().unwrap();
            let s_msg: String = conn.query_row("SELECT text FROM messages WHERE project = 'beta'", [], |r| r.get(0)).unwrap();
            let s_nar: String = conn.query_row("SELECT narrative FROM observations WHERE project = 'beta'", [], |r| r.get(0)).unwrap();
            let s_prm: String = conn.query_row("SELECT prompt_text FROM user_prompts WHERE project = 'beta'", [], |r| r.get(0)).unwrap();
            let s_init: String = conn.query_row("SELECT initial_prompt FROM sessions WHERE project = 'beta'", [], |r| r.get(0)).unwrap();
            let s_sum: String = conn.query_row("SELECT learned FROM session_summaries WHERE project = 'beta'", [], |r| r.get(0)).unwrap();
            assert_eq!(crate::crypto::open_text(&dek2, &s_msg).unwrap(), "top secret msg");
            assert_eq!(crate::crypto::open_text(&dek2, &s_nar).unwrap(), "top secret narrative");
            assert_eq!(crate::crypto::open_text(&dek2, &s_prm).unwrap(), "top secret prompt");
            assert_eq!(crate::crypto::open_text(&dek2, &s_init).unwrap(), "top secret initial");
            assert_eq!(crate::crypto::open_text(&dek2, &s_sum).unwrap(), "top secret learned");
        }

        // Corrupt ENC:v1 row MUST abort rotation atomically and preserve dek2!
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO messages (project, sprint, sender, recipient, kind, tier, text, created_at)
                 VALUES ('beta', 's1', 'Host', 'All', 'handoff', 'T1', 'ENC:v1:corrupt:payload', '2026-12-24T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        assert!(db.configure_project_encryption("beta", &master, true, true).is_err());
        assert_eq!(
            db.get_project_encryption_status("beta").unwrap().key_fingerprint,
            out2.status.key_fingerprint
        );
        assert_eq!(db.get_project_dek_for_read("beta", &master).unwrap().unwrap(), dek2);
    }

    #[test]
    fn import_from_claude_mem_is_idempotent_and_preserves_timestamps() {
        let tmp = TestDir::new("idem");
        std::fs::create_dir_all(&tmp).unwrap();
        let src_path = tmp.join("claude-mem.db");
        {
            let c = rusqlite::Connection::open(&src_path).unwrap();
            c.execute_batch(
                r#"
                CREATE TABLE sdk_sessions (content_session_id TEXT, memory_session_id TEXT, project TEXT, user_prompt TEXT, started_at_epoch INTEGER, status TEXT, prompt_counter INTEGER);
                CREATE TABLE user_prompts (content_session_id TEXT, prompt_number INTEGER, prompt_text TEXT, created_at_epoch INTEGER);
                CREATE TABLE observations (memory_session_id TEXT, project TEXT, type TEXT, title TEXT, subtitle TEXT, facts TEXT, narrative TEXT, concepts TEXT, files_read TEXT, files_modified TEXT, prompt_number INTEGER, discovery_tokens INTEGER, created_at_epoch INTEGER);
                CREATE TABLE session_summaries (memory_session_id TEXT, project TEXT, request TEXT, investigated TEXT, learned TEXT, completed TEXT, next_steps TEXT, created_at_epoch INTEGER);
                INSERT INTO sdk_sessions VALUES ('cs-9', 'ms-9', 'proj-x', 'hello', 1700000100, 'completed', 1);
                INSERT INTO user_prompts VALUES ('cs-9', 1, 'hello prompt', 1700000200);
                INSERT INTO observations VALUES ('ms-9', 'proj-x', 'note', 'Title', NULL, '[]', 'Body', '[]', '[]', '[]', 1, 10, 1700000300);
                INSERT INTO session_summaries VALUES ('ms-9', 'proj-x', 'r', 'i', 'l', 'c', 'n', 1700000400);
                "#,
            )
            .unwrap();
        }
        let db = SkeinDb::open_in_memory().unwrap();
        assert_eq!(db.import_from_claude_mem(&src_path).unwrap(), (1, 1, 1, 1));
        // Second import must be 100% idempotent (0 new rows inserted)!
        assert_eq!(db.import_from_claude_mem(&src_path).unwrap(), (0, 0, 0, 0));
        let prompts = db.list_prompts("proj-x", None, 10).unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].created_at_epoch, 1700000200);
        let sums = db.list_summaries("proj-x", 10).unwrap();
        assert_eq!(sums.len(), 1);
        assert_eq!(sums[0].created_at_epoch, 1700000400);
    }

    #[test]
    fn project_scoped_queries_block_cross_project_idor() {
        let db = SkeinDb::open_in_memory().unwrap();
        db.upsert_scratch_meta(&ScratchObject {
            handle: "#o1234abcd".into(),
            project: "proj-b".into(),
            filename: "secret.txt".into(),
            sha256: "abc".into(),
            raw_bytes: 10,
            stored_bytes: 10,
            task_id: None,
            uploader: "Host".into(),
            kind: "file".into(),
            pinned: false,
            ttl_secs: 3600,
            expires_at_epoch: 9_999_999_999,
            created_at: "2026-12-24T00:00:00Z".into(),
        })
        .unwrap();
        assert!(db.get_scratch_meta_for_project("proj-a", "#o1234abcd").unwrap().is_none());
        assert!(db.set_scratch_pin_for_project("proj-a", "#o1234abcd", true).unwrap().is_none());
        assert!(!db.delete_scratch_meta_for_project("proj-a", "#o1234abcd").unwrap());
        assert!(db.get_scratch_meta_for_project("proj-b", "#o1234abcd").unwrap().is_some());

        let (plan, sections) = db
            .insert_plan(
                "proj-b",
                &UploadPlanRequest {
                    sprint: "s1".into(),
                    title: "Secret Plan".into(),
                    format: "markdown".into(),
                    content: "# Intro\nHidden".into(),
                },
            )
            .unwrap();
        let slug = &sections[0].slug;
        assert!(db.get_plan_toc_for_project("proj-a", &plan.id).unwrap().is_empty());
        assert!(db.get_plan_section_for_project("proj-a", &plan.id, slug).unwrap().is_none());
        assert!(db.get_plan_section_for_project("proj-b", &plan.id, slug).unwrap().is_some());

        let obs = db
            .insert_observation(
                "sess-b",
                "proj-b",
                "Host",
                "note",
                "Secret",
                None,
                &[],
                "hidden",
                &[],
                &[],
                &[],
                None,
                0,
            )
            .unwrap();
        let (a_obs, _, _) = db
            .fetch_memory_records_for_project(
                "proj-a",
                &MemoryFetchRequest {
                    observation_ids: vec![obs.id],
                    summary_ids: vec![],
                    prompt_ids: vec![],
                },
            )
            .unwrap();
        assert!(a_obs.is_empty());
        let (b_obs, _, _) = db
            .fetch_memory_records_for_project(
                "proj-b",
                &MemoryFetchRequest {
                    observation_ids: vec![obs.id],
                    summary_ids: vec![],
                    prompt_ids: vec![],
                },
            )
            .unwrap();
        assert_eq!(b_obs.len(), 1);
    }
}
