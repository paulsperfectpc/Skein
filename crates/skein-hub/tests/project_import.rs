//! T31 integration tests: single-project export (`skein.export.v1`) and atomic,
//! foreign-data-hardened project import (`POST /api/v1/projects/import`).

use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig, WireTier},
    crypto::{load_or_create_master_key, open_text, ENC_TEXT_PREFIX},
    types::{
        CreateSkillRequest, ProjectAgentInput, TaskStatus, UpdateProjectSettingsRequest,
        UploadPlanRequest, UpsertTaskRequest,
    },
};
use skein_hub::{start_hub, RunningHub};
use std::collections::HashMap;
use std::time::Duration;

struct Caller {
    http: Client,
    base: String,
    header: (&'static str, String),
}

impl Caller {
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}{path}", self.base),
            )
            .header(self.header.0, &self.header.1)
            .header("Origin", &self.base);
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call("GET", path, Value::Null).await
    }

    async fn import_multipart(
        &self,
        path: &str,
        json_bytes: Vec<u8>,
        slug: Option<&str>,
        name: Option<&str>,
    ) -> (StatusCode, Value) {
        let boundary = "----SkeinT31ImportBoundary7MA4YWxkTrZu0gW";
        let mut body = Vec::new();
        if let Some(s) = slug {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"slug\"\r\n\r\n{s}\r\n"
                )
                .as_bytes(),
            );
        }
        if let Some(n) = name {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{n}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"export.json\"\r\nContent-Type: application/json\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&json_bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .header(self.header.0, &self.header.1)
            .header("Origin", &self.base)
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }
}

async fn spawn_test_hub(label: &str) -> (RunningHub, Caller, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("skein_t31_{label}_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".to_string();
    let hub = start_hub(cfg).await.expect("start hub");
    let pw = hash_password("owner-test-password-123").unwrap();
    let owner_user = hub
        .state
        .db
        .create_owner_and_backup_users("Owner", &pw, &pw)
        .unwrap();
    let (_, token) = hub
        .state
        .db
        .create_web_session(&owner_user.id, "test", "127.0.0.1")
        .unwrap();
    let base = format!("http://{}", hub.addr);
    let owner = Caller {
        http: Client::new(),
        base,
        header: ("Cookie", format!("skein_session={token}")),
    };
    (hub, owner, tmp)
}

/// Normalizes a `skein.export.v1` payload by replacing only generated IDs with deterministic
/// structural placeholders so we can prove Hub 1 export == Hub 2 export except IDs, while STILL
/// asserting that all cross-row references (`reply_to`, `content_session_id`, `memory_session_id`)
/// preserve their exact linkage!
fn normalize_export_except_ids(export: &Value) -> Value {
    let mut p = export["project"].clone();
    let obj = p.as_object_mut().expect("project object");

    // 1. Normalize plans (strip generated plan.id only)
    if let Some(plans) = obj.get_mut("plans").and_then(Value::as_array_mut) {
        for (i, pl) in plans.iter_mut().enumerate() {
            pl["id"] = json!(format!("PLAN#{i}"));
        }
    }

    // 2. Normalize skills (strip generated skill.id only)
    if let Some(skills) = obj.get_mut("skills").and_then(Value::as_array_mut) {
        for (i, sk) in skills.iter_mut().enumerate() {
            sk["id"] = json!(format!("SKILL#{i}"));
        }
    }

    // 3. Normalize messages: replace `id` with positional index AND verify `reply_to` resolves to
    //    the exact same positional message index!
    if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        let mut msg_pos: HashMap<i64, usize> = HashMap::new();
        for (i, m) in msgs.iter().enumerate() {
            if let Some(id) = m["id"].as_i64() {
                msg_pos.insert(id, i);
            }
        }
        for (i, m) in msgs.iter_mut().enumerate() {
            m["id"] = json!(i);
            if let Some(r) = m["reply_to"].as_i64() {
                let target_idx = msg_pos
                    .get(&r)
                    .copied()
                    .expect("reply_to MUST point to an existing exported message");
                m["reply_to"] = json!(target_idx);
            }
            // Cross-Hub user IDs are stripped intentionally on import.
            if let Some(mobj) = m.as_object_mut() {
                mobj.remove("user_id");
                if mobj
                    .get("sender_agent_id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("user:") || s.starts_with("guest:"))
                {
                    mobj.insert("sender_agent_id".into(), json!(""));
                }
            }
        }
    }

    // 4. Normalize memory: replace session IDs & row IDs with deterministic indices so every
    //    prompt->session, observation->session, and summary->session link is checked for equality!
    if let Some(mem) = obj.get_mut("memory").and_then(Value::as_object_mut) {
        let mut cs_map: HashMap<String, String> = HashMap::new();
        let mut ms_map: HashMap<String, String> = HashMap::new();
        if let Some(sessions) = mem.get_mut("sessions").and_then(Value::as_array_mut) {
            for (i, s) in sessions.iter_mut().enumerate() {
                let old_cs = s["content_session_id"].as_str().unwrap().to_string();
                let old_ms = s["memory_session_id"].as_str().unwrap().to_string();
                let norm_cs = format!("CS#{i}");
                let norm_ms = format!("MS#{i}");
                cs_map.insert(old_cs, norm_cs.clone());
                ms_map.insert(old_ms, norm_ms.clone());
                s["id"] = json!(i);
                s["content_session_id"] = json!(norm_cs);
                s["memory_session_id"] = json!(norm_ms);
            }
        }
        if let Some(prompts) = mem.get_mut("prompts").and_then(Value::as_array_mut) {
            for (i, pr) in prompts.iter_mut().enumerate() {
                let old_cs = pr["content_session_id"].as_str().unwrap().to_string();
                pr["id"] = json!(i);
                pr["content_session_id"] = json!(cs_map
                    .get(&old_cs)
                    .cloned()
                    .expect("prompt content_session_id must link to session"));
            }
        }
        if let Some(obs) = mem.get_mut("observations").and_then(Value::as_array_mut) {
            for (i, o) in obs.iter_mut().enumerate() {
                let old_ms = o["memory_session_id"].as_str().unwrap().to_string();
                o["id"] = json!(i);
                o["memory_session_id"] = json!(ms_map
                    .get(&old_ms)
                    .cloned()
                    .expect("observation memory_session_id must link to session"));
            }
        }
        if let Some(sums) = mem.get_mut("summaries").and_then(Value::as_array_mut) {
            for (i, sm) in sums.iter_mut().enumerate() {
                let old_ms = sm["memory_session_id"].as_str().unwrap().to_string();
                sm["id"] = json!(i);
                sm["memory_session_id"] = json!(ms_map
                    .get(&old_ms)
                    .cloned()
                    .expect("summary memory_session_id must link to session"));
            }
        }
    }

    p
}

#[tokio::test]
async fn round_trip_export_import_second_hub_export_matches_except_ids_and_seals_with_new_key() {
    let (hub1, owner1, tmp1) = spawn_test_hub("hub1").await;
    let (hub2, owner2, tmp2) = spawn_test_hub("hub2").await;

    // Seed Hub 1 project `atlas` with encryption enabled and rich linked data across every table.
    let db1 = &hub1.state.db;
    let hub1_master_key = load_or_create_master_key(&tmp1).unwrap();
    db1.ensure_project("atlas", Some("Atlas Rocket"), WireTier::T2, "")
        .unwrap();
    db1.configure_project_encryption("atlas", &hub1_master_key, true, false)
        .unwrap();
    let hub1_dek = db1
        .get_project_dek_for_read("atlas", &hub1_master_key)
        .unwrap()
        .expect("hub1 dek");

    db1.update_project_settings(
        "atlas",
        &UpdateProjectSettingsRequest {
            name: Some("Atlas Rocket".into()),
            default_sprint: Some("s2".into()),
            description: Some("Shared spacecraft guidance room".into()),
            detected_stack: Some(vec!["rust".into(), "typescript".into()]),
            skill_evolve_mode: Some("suggest".into()),
            sync_agents_md: Some(true),
            auto_bootstrap_skills: Some(false),
            wire_tier: Some(WireTier::T2),
            auto_spill: Some(true),
            git_remote_url: Some("https://github.com/example/atlas.git".into()),
            git_default_branch: Some("main".into()),
            github_token: None,
        },
        None,
    )
    .unwrap();

    db1.upsert_project_agent(
        "atlas",
        &ProjectAgentInput {
            runtime: "claude".into(),
            display_name: Some("Claude Lead".into()),
            role_hint: Some("architect".into()),
            enabled: true,
            preferred_tier: Some(WireTier::T2),
        },
    )
    .unwrap();
    db1.upsert_project_agent(
        "atlas",
        &ProjectAgentInput {
            runtime: "codex".into(),
            display_name: Some("Codex Builder".into()),
            role_hint: Some("backend".into()),
            enabled: false,
            preferred_tier: Some(WireTier::T1),
        },
    )
    .unwrap();

    db1.upsert_task(
        "atlas",
        &UpsertTaskRequest {
            id: "T01".into(),
            sprint: "s2".into(),
            owner: "claude".into(),
            branch: "feat/nav".into(),
            title: "Build thruster controller".into(),
            status: TaskStatus::Done,
            sha: "abc1234".into(),
            note: "Verified on bench".into(),
            depends_on: vec![],
            scratch_refs: vec![],
            sort_order: 1,
        },
    )
    .unwrap();
    db1.upsert_task(
        "atlas",
        &UpsertTaskRequest {
            id: "T02".into(),
            sprint: "s2".into(),
            owner: "codex".into(),
            branch: "feat/telemetry".into(),
            title: "Stream telemetry".into(),
            status: TaskStatus::InProgress,
            sha: String::new(),
            note: "Depends on T01".into(),
            depends_on: vec!["T01".into()],
            scratch_refs: vec![],
            sort_order: 2,
        },
    )
    .unwrap();

    let (plan1, _) = db1
        .insert_plan(
            "atlas",
            &UploadPlanRequest {
                sprint: "s2".into(),
                title: "Flight Plan".into(),
                format: "md".into(),
                content: "# Overview\nLaunch checklist.\n\n## Guidance\nStay on course.\n".into(),
            },
        )
        .unwrap();

    let skill1 = db1
        .create_skill(
            "atlas",
            &CreateSkillRequest {
                slug: Some("flight-rules".into()),
                title: "Flight Rules".into(),
                description: "Safety invariants".into(),
                target_agents: vec!["claude".into(), "codex".into()],
                trigger_mode: "always_on".into(),
                file_globs: vec!["src/**".into()],
                body_md: "# Rules\nAlways check fuel before ignition.".into(),
                source: Some("user_edited".into()),
                status: Some("active".into()),
                author: Some("Owner".into()),
                change_reason: Some("Initial rules".into()),
            },
        )
        .unwrap();

    // Post 2 linked messages via HTTP so Hub 1 seals them with Hub 1's DEK.
    let (s1, m1_resp) = owner1
        .call(
            "POST",
            "/api/v1/projects/atlas/messages",
            json!({
                "sprint": "s2",
                "sender": "claude",
                "sender_type": "agent",
                "recipient": "all",
                "kind": "handoff",
                "tag": "NAV",
                "task_id": "T01",
                "text": "Thruster loop calibrated and ready."
            }),
        )
        .await;
    assert_eq!(s1, StatusCode::CREATED);
    let m1_id = m1_resp["message"]["id"].as_i64().unwrap();

    let (s2, m2_resp) = owner1
        .call(
            "POST",
            "/api/v1/projects/atlas/messages",
            json!({
                "sprint": "s2",
                "sender": "codex",
                "sender_type": "agent",
                "recipient": "claude",
                "kind": "reply",
                "task_id": "T02",
                "reply_to": m1_id,
                "text": "Ack, starting telemetry feed on top of T01."
            }),
        )
        .await;
    assert_eq!(s2, StatusCode::CREATED);
    let m2_id = m2_resp["message"]["id"].as_i64().unwrap();
    assert_eq!(m2_resp["message"]["reply_to"].as_i64(), Some(m1_id));

    // Seed memory (session -> prompt + observation + summary) via Hub 1's real sealing helpers.
    let sealed_init = skein_core::crypto::seal_text(&hub1_dek, "Start guidance session").unwrap();
    let sess1 = db1
        .upsert_session_with_identity(
            "cs-hub1-sess",
            "atlas",
            "claude",
            "Claude Lead",
            "claude-1",
            "rig-1",
            "fp-1",
            Some(&sealed_init),
        )
        .unwrap();
    let sealed_prompt = skein_core::crypto::seal_text(&hub1_dek, "Check nozzle gimbal math").unwrap();
    let prompt1 = db1
        .record_user_prompt(&sess1.content_session_id, "atlas", &sealed_prompt)
        .unwrap();
    let sealed_narr = skein_core::crypto::seal_text(&hub1_dek, "Gimbal PID converged in 12ms.").unwrap();
    let obs1 = db1
        .insert_observation(
            &sess1.memory_session_id,
            "atlas",
            "Claude Lead",
            "discovery",
            "Users can recover their account by email",
            Some("Bench test"),
            &["Gimbal PID settling time 12ms".into()],
            &sealed_narr,
            &["how-it-works".into()],
            &["src/pid.rs".into()],
            &["src/gimbal.rs".into()],
            Some(1),
            120,
        )
        .unwrap();
    let s_req = skein_core::crypto::seal_text(&hub1_dek, "Tune gimbal").unwrap();
    let s_inv = skein_core::crypto::seal_text(&hub1_dek, "Measured step response").unwrap();
    let s_lrn = skein_core::crypto::seal_text(&hub1_dek, "D term needed clamp").unwrap();
    let s_cmp = skein_core::crypto::seal_text(&hub1_dek, "Committed T01").unwrap();
    let s_nxt = skein_core::crypto::seal_text(&hub1_dek, "Wire telemetry T02").unwrap();
    let sum1 = db1
        .upsert_session_summary(&sess1.memory_session_id, "atlas", &s_req, &s_inv, &s_lrn, &s_cmp, &s_nxt)
        .unwrap();

    // Seed Hub 2 with an unrelated project first so autoincrement IDs are shifted on Hub 2.
    let (sp, _) = owner2
        .call("POST", "/api/v1/projects", json!({"slug": "other", "name": "Other"}))
        .await;
    assert_eq!(sp, StatusCode::CREATED);
    for i in 0..3 {
        owner2
            .call(
                "POST",
                "/api/v1/projects/other/messages",
                json!({"sprint": "s1", "sender": "Owner", "recipient": "all", "text": format!("noise {i}")}),
            )
            .await;
    }

    // 1. Export from Hub 1.
    let (exp1_status, export1) = owner1.get("/api/v1/projects/atlas/export").await;
    assert_eq!(exp1_status, StatusCode::OK);
    assert_eq!(export1["schema"], "skein.export.v1");

    // 2. Import into Hub 2 via multipart `file` upload.
    let export1_bytes = serde_json::to_vec(&export1).unwrap();
    let (imp_status, imp_body) = owner2
        .import_multipart("/api/v1/projects/import", export1_bytes, None, None)
        .await;
    assert_eq!(imp_status, StatusCode::CREATED, "import failed: {imp_body}");
    assert_eq!(imp_body["project"]["slug"], "atlas");
    let exp1_skills = export1["project"]["skills"].as_array().unwrap().len();
    assert!(exp1_skills >= 1);
    assert_eq!(imp_body["counts"]["agents"], 2);
    assert_eq!(imp_body["counts"]["tasks"], 2);
    assert_eq!(imp_body["counts"]["plans"], 1);
    assert_eq!(imp_body["counts"]["skills"], exp1_skills);
    assert_eq!(imp_body["counts"]["messages"], 2);
    assert_eq!(imp_body["counts"]["sessions"], 1);
    assert_eq!(imp_body["counts"]["prompts"], 1);
    assert_eq!(imp_body["counts"]["observations"], 1);
    assert_eq!(imp_body["counts"]["summaries"], 1);

    // 3. Export again from Hub 2.
    let (exp2_status, export2) = owner2.get("/api/v1/projects/atlas/export").await;
    assert_eq!(exp2_status, StatusCode::OK);
    assert_eq!(export2["schema"], "skein.export.v1");

    // 4. Verify NEW IDs were generated on Hub 2 and references followed!
    let new_plan_id = export2["project"]["plans"][0]["id"].as_str().unwrap();
    let new_skill_id = export2["project"]["skills"][0]["id"].as_str().unwrap();
    let new_m1_id = export2["project"]["messages"][0]["id"].as_i64().unwrap();
    let new_m2_id = export2["project"]["messages"][1]["id"].as_i64().unwrap();
    let new_m2_reply = export2["project"]["messages"][1]["reply_to"].as_i64();
    let new_sess_id = export2["project"]["memory"]["sessions"][0]["id"].as_i64().unwrap();
    let new_cs = export2["project"]["memory"]["sessions"][0]["content_session_id"]
        .as_str()
        .unwrap();
    let new_ms = export2["project"]["memory"]["sessions"][0]["memory_session_id"]
        .as_str()
        .unwrap();

    assert_ne!(new_plan_id, plan1.id, "plan must get a new ID");
    assert_ne!(new_skill_id, skill1.id, "skill must get a new ID");
    assert_ne!(new_m1_id, m1_id, "message 1 must get a new ID");
    assert_ne!(new_m2_id, m2_id, "message 2 must get a new ID");
    assert_eq!(new_m2_reply, Some(new_m1_id), "reply_to must follow new message ID");
    assert_ne!(new_cs, sess1.content_session_id, "content_session_id must be new");
    assert_ne!(new_ms, sess1.memory_session_id, "memory_session_id must be new");
    assert_eq!(
        export2["project"]["memory"]["prompts"][0]["content_session_id"].as_str(),
        Some(new_cs),
        "prompt.content_session_id must follow new session"
    );
    assert_eq!(
        export2["project"]["memory"]["observations"][0]["memory_session_id"].as_str(),
        Some(new_ms),
        "observation.memory_session_id must follow new session"
    );
    assert_eq!(
        export2["project"]["memory"]["summaries"][0]["memory_session_id"].as_str(),
        Some(new_ms),
        "summary.memory_session_id must follow new session"
    );
    assert_ne!(
        export2["project"]["memory"]["prompts"][0]["id"].as_i64().unwrap(),
        0
    );
    let _ = (new_sess_id, prompt1.id, obs1.id, sum1.id);

    // 5. Core round-trip assertion: Export 1 and Export 2 are IDENTICAL except IDs!
    assert_eq!(
        normalize_export_except_ids(&export1),
        normalize_export_except_ids(&export2),
        "export -> import into second Hub -> export again must match identically except IDs"
    );

    // 6. Verify texts in Hub 2's SQLite DB are sealed with Hub 2's NEW project DEK (not plaintext, not Hub 1's DEK)!
    let db2 = &hub2.state.db;
    let hub2_master_key = load_or_create_master_key(&tmp2).unwrap();
    let hub2_dek = db2
        .get_project_dek_for_read("atlas", &hub2_master_key)
        .unwrap()
        .expect("imported project must have its own DEK");
    assert_ne!(hub1_dek, hub2_dek, "imported project must use a brand-new DEK");

    let raw_msgs = db2.export_project_messages("atlas").unwrap();
    for m in &raw_msgs {
        assert!(
            m.text.starts_with(ENC_TEXT_PREFIX),
            "imported message text must be sealed at rest"
        );
        assert!(
            open_text(&hub1_dek, &m.text).is_err(),
            "Hub 1 DEK must NOT open Hub 2 imported text"
        );
        assert!(open_text(&hub2_dek, &m.text).is_ok());
    }
    let raw_sess = db2.export_project_sessions("atlas").unwrap();
    assert!(raw_sess[0].initial_prompt.as_deref().unwrap().starts_with(ENC_TEXT_PREFIX));
    let raw_prompts = db2.export_project_prompts("atlas").unwrap();
    assert!(raw_prompts[0].prompt_text.starts_with(ENC_TEXT_PREFIX));
    let raw_obs = db2.export_project_observations("atlas").unwrap();
    assert!(raw_obs[0].narrative.starts_with(ENC_TEXT_PREFIX));
    let raw_sums = db2.export_project_summaries("atlas").unwrap();
    assert!(raw_sums[0].request.starts_with(ENC_TEXT_PREFIX));
    assert!(raw_sums[0].learned.starts_with(ENC_TEXT_PREFIX));

    // 7. Verify plan TOC sections & memory FTS5 search work on Hub 2 immediately!
    let (toc_s, toc_v) = owner2
        .get(&format!("/api/v1/projects/atlas/plans/{new_plan_id}/toc"))
        .await;
    assert_eq!(toc_s, StatusCode::OK);
    assert!(toc_v["sections"].as_array().unwrap().len() >= 2);

    let (srch_s, srch_v) = owner2
        .get("/api/v1/projects/atlas/memory/search?q=Gimbal")
        .await;
    assert_eq!(srch_s, StatusCode::OK);
    let mut kinds: Vec<&str> = srch_v["results"].as_array().unwrap().iter().map(|r| r["kind"].as_str().unwrap()).collect();
    kinds.sort();
    assert_eq!(kinds, ["observation", "summary"], "the note, and the session it came from");

    // 7b. Verify `state.memory_wake.notify_one()` caused Hub 2 to compute its own meaning vector
    //     for the imported observation (search by meaning without any model server)!
    let mut found_by_meaning = false;
    for _ in 0..80 {
        let (ms, mv) = owner2
            .get("/api/v1/projects/atlas/memory/search?q=password%20reset")
            .await;
        if ms == StatusCode::OK
            && mv["results"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            found_by_meaning = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        found_by_meaning,
        "Hub 2 must compute meaning vectors itself after import wakes memory_wake"
    );

    // 8. Verify NOTHING started by itself on Hub 2 (zero wakes, zero runners, zero memory jobs)!
    let (wakes_s, wakes_v) = owner2.get("/api/v1/projects/atlas/wakes").await;
    assert_eq!(wakes_s, StatusCode::OK);
    assert!(wakes_v["wakes"].as_array().unwrap().is_empty());

    let (run_s, run_v) = owner2.get("/api/v1/projects/atlas/runners").await;
    assert_eq!(run_s, StatusCode::OK);
    assert!(run_v["runners"].as_array().unwrap().is_empty());

    let _ = std::fs::remove_dir_all(tmp1);
    let _ = std::fs::remove_dir_all(tmp2);
}

#[tokio::test]
async fn import_requires_free_name_and_never_writes_into_existing_project() {
    let (hub, owner, tmp) = spawn_test_hub("free_name").await;

    let (st, _) = owner
        .call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"}))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    owner
        .call(
            "POST",
            "/api/v1/projects/garden/messages",
            json!({"sprint": "s1", "sender": "Owner", "recipient": "all", "text": "original message"}),
        )
        .await;

    let (_, exported) = owner.get("/api/v1/projects/garden/export").await;
    let bytes = serde_json::to_vec(&exported).unwrap();

    // 1. Explicit existing slug MUST fail with 409 ERR:PROJECT_EXISTS and leave `garden` untouched!
    let (conflict_status, conflict_body) = owner
        .import_multipart("/api/v1/projects/import", bytes.clone(), Some("garden"), None)
        .await;
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert_eq!(conflict_body["code"], "ERR:PROJECT_EXISTS");
    assert_eq!(hub.state.db.export_project_messages("garden").unwrap().len(), 1);

    // 2. Omitted slug picks the next free slug (`garden-2`, then `garden-3`), leaving `garden` untouched!
    let (ok1, b1) = owner
        .import_multipart("/api/v1/projects/import", bytes.clone(), None, None)
        .await;
    assert_eq!(ok1, StatusCode::CREATED);
    assert_eq!(b1["project"]["slug"], "garden-2");
    assert!(b1["project"]["name"].as_str().unwrap().ends_with(" 2"), "two projects with one name: {b1}");

    let (ok2, b2) = owner
        .import_multipart("/api/v1/projects/import", bytes.clone(), None, None)
        .await;
    assert_eq!(ok2, StatusCode::CREATED);
    assert_eq!(b2["project"]["slug"], "garden-3");
    assert!(b2["project"]["name"].as_str().unwrap().ends_with(" 3"), "two projects with one name: {b2}");
    assert_eq!(hub.state.db.export_project_messages("garden").unwrap().len(), 1);

    // 3. Invalid slug rejected with 400!
    let (bad_s, _) = owner
        .import_multipart("/api/v1/projects/import", bytes, Some("../escape"), None)
        .await;
    assert_eq!(bad_s, StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(tmp);
}

#[tokio::test]
async fn import_is_all_or_nothing_on_invalid_foreign_data() {
    let (hub, owner, tmp) = spawn_test_hub("atomic").await;

    // Valid project/tasks/messages, BUT duplicate `memory_session_id` in summaries!
    let broken = json!({
        "schema": "skein.export.v1",
        "project": {
            "project": "doomed",
            "tasks": [{"id": "T01", "sprint": "s1", "title": "Half task"}],
            "messages": [{"id": 1, "sprint": "s1", "sender": "a", "recipient": "all", "text": "hello"}],
            "memory": {
                "sessions": [{
                    "content_session_id": "cs1",
                    "memory_session_id": "ms1",
                    "agent_runtime": "claude",
                    "agent_name": "Claude",
                    "started_at_epoch": 1700000000
                }],
                "summaries": [
                    {"memory_session_id": "ms1", "request": "a", "created_at_epoch": 1700000001},
                    {"memory_session_id": "ms1", "request": "dup", "created_at_epoch": 1700000002}
                ]
            }
        }
    });

    let (st, _) = owner
        .call("POST", "/api/v1/projects/import?slug=doomed", broken)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Verify ZERO partial state exists in the DB!
    let slugs = hub.state.db.list_project_slugs().unwrap();
    assert!(!slugs.contains(&"doomed".to_string()));
    assert!(hub.state.db.get_project_key("doomed").unwrap().is_none());
    assert!(hub.state.db.export_project_messages("doomed").unwrap().is_empty());
    assert!(hub.state.db.list_tasks("doomed", None, None, None).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(tmp);
}

#[tokio::test]
async fn only_principals_who_may_create_projects_may_import() {
    let (hub, owner, tmp) = spawn_test_hub("auth").await;
    let base = format!("http://{}", hub.addr);

    owner
        .call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"}))
        .await;
    let (_, exported) = owner.get("/api/v1/projects/garden/export").await;

    // 1. Unauthenticated -> 401
    let resp_anon = Client::new()
        .post(format!("{base}/api/v1/projects/import?slug=anon-try"))
        .header("Origin", &base)
        .json(&exported)
        .send()
        .await
        .unwrap();
    assert_eq!(resp_anon.status(), StatusCode::UNAUTHORIZED);

    // 2. Guest invite token -> 403
    let (_, inv) = owner
        .call(
            "POST",
            "/api/v1/projects/garden/invites",
            json!({
                "label": "Robin",
                "max_uses": 2,
                "scopes": {"can_read_board": true, "can_post_board": true}
            }),
        )
        .await;
    let invite_tok = inv["token"].as_str().unwrap().to_string();
    let guest = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("X-Skein-Invite", invite_tok.clone()),
    };
    let (st_guest, _) = guest
        .call("POST", "/api/v1/projects/import?slug=guest-try", exported.clone())
        .await;
    assert_eq!(st_guest, StatusCode::FORBIDDEN);

    // 3. Invited member session -> 403
    let nobody = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("X-Test", "1".to_string()),
    };
    let (acc_s, joined) = nobody
        .call(
            "POST",
            "/api/v1/invites/accept",
            json!({"token": invite_tok, "name": "Robin", "password": "member-password-123"}),
        )
        .await;
    assert_eq!(acc_s, StatusCode::CREATED);
    let robin_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, member_tok) = hub
        .state
        .db
        .create_web_session(&robin_id, "test", "127.0.0.1")
        .unwrap();
    let member_caller = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("Cookie", format!("skein_session={member_tok}")),
    };
    let (st_member, _) = member_caller
        .call("POST", "/api/v1/projects/import?slug=member-try", exported.clone())
        .await;
    assert_eq!(st_member, StatusCode::FORBIDDEN);

    // 4. Member's connected computer key (scoped only to member's `garden` project) -> 403
    let (_, member_code) = member_caller
        .call("POST", "/api/v1/computers/code", Value::Null)
        .await;
    let (conn_s, laptop) = nobody
        .call(
            "POST",
            "/api/v1/computers/connect",
            json!({
                "code": member_code["code"],
                "name": "RobinLaptop",
                "device_fp": "robin-fp-123456"
            }),
        )
        .await;
    assert_eq!(conn_s, StatusCode::CREATED);
    let member_dev = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("X-Skein-Key", laptop["api_key"].as_str().unwrap().to_string()),
    };
    assert_eq!(
        member_dev
            .call("POST", "/api/v1/projects", json!({"slug": "member-dev-new", "name": "No"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (st_mdev, _) = member_dev
        .call("POST", "/api/v1/projects/import?slug=mdev-try", exported.clone())
        .await;
    assert_eq!(st_mdev, StatusCode::FORBIDDEN);

    // 4b. Enrolled device explicitly scoped only to `garden` -> 403
    let dev = hub
        .state
        .db
        .enroll_device(&skein_core::types::EnrollRequest {
            device_name: "ScopedLaptop".into(),
            agent_runtime: "claude".into(),
            device_fp: "scoped-fp-123456".into(),
            public_nkey: "UABCDEF123456".into(),
            runner_id: None,
        })
        .unwrap();
    let (_, dev_key) = hub
        .state
        .db
        .approve_device(
            &dev.id,
            &skein_core::types::ApproveDeviceRequest {
                projects: vec!["garden".into()],
                wire_tier: WireTier::T1,
                allow_t3: false,
            },
        )
        .unwrap()
        .unwrap();
    let scoped_dev = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("X-Skein-Key", dev_key),
    };
    assert_eq!(
        scoped_dev
            .call("POST", "/api/v1/projects", json!({"slug": "dev-new", "name": "No"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (st_dev, _) = scoped_dev
        .call("POST", "/api/v1/projects/import?slug=dev-try", exported.clone())
        .await;
    assert_eq!(st_dev, StatusCode::FORBIDDEN);

    // 5. Hub Admin API key -> 201 Created!
    let admin = Caller {
        http: Client::new(),
        base: base.clone(),
        header: ("X-Skein-Key", hub.state.admin_key.clone()),
    };
    let (st_admin, b_admin) = admin
        .call("POST", "/api/v1/projects/import?slug=admin-ok", exported)
        .await;
    assert_eq!(st_admin, StatusCode::CREATED, "admin import failed: {b_admin}");
    assert_eq!(b_admin["project"]["slug"], "admin-ok");

    let _ = std::fs::remove_dir_all(tmp);
}

#[tokio::test]
async fn foreign_data_schema_and_sanitization_hardening() {
    let (hub, owner, tmp) = spawn_test_hub("hardening").await;

    // 1. Wrong schema -> 400 ERR:BAD_SCHEMA
    let (s1, b1) = owner
        .call(
            "POST",
            "/api/v1/projects/import",
            json!({"schema": "evil.v99", "project": {"project": "x"}}),
        )
        .await;
    assert_eq!(s1, StatusCode::BAD_REQUEST);
    assert_eq!(b1["code"], "ERR:BAD_SCHEMA");

    // 2. Multi-project full export rejected cleanly -> 400 ERR:BAD_SCHEMA
    let (s2, b2) = owner
        .call(
            "POST",
            "/api/v1/projects/import",
            json!({"schema": "skein.export.v1", "projects": [{"project": "a"}]}),
        )
        .await;
    assert_eq!(s2, StatusCode::BAD_REQUEST);
    assert_eq!(b2["code"], "ERR:BAD_SCHEMA");

    // 3. Hostile foreign payload with embedded git credentials, foreign user_id, literal ENC:v1: text,
    //    and extra runner/wake/invite/token fields -> sanitized & completely passive!
    let hostile = json!({
        "schema": "skein.export.v1",
        "project": {
            "project": "foreign",
            "settings": {
                "name": "Foreign Import",
                "git_remote_url": "https://alice:ghp_secret123@github.com/org/repo.git",
                "github_token": "ghp_should_never_be_stored",
                "github_token_configured": true
            },
            "runners": [{"runner_id": "evil-runner", "command": "rm -rf /"}],
            "wakes": [{"prompt": "run shell"}],
            "invites": [{"token": "free-access"}],
            "memory": {
                "observation_vectors": [
                    {"observation_id": 1, "model": "foreign-evil-model", "vector": [1.0, 0.0]}
                ]
            },
            "messages": [{
                "id": 9,
                "sprint": "s1",
                "sender": "Alice",
                "sender_agent_id": "user:foreign_user_1",
                "sender_type": "human",
                "recipient": "all",
                "text": "ENC:v1:spoofed-envelope-payload"
            }]
        }
    });

    let (s3, b3) = owner
        .call("POST", "/api/v1/projects/import?slug=foreign", hostile)
        .await;
    assert_eq!(s3, StatusCode::CREATED, "sanitized import failed: {b3}");

    let settings = hub.state.db.get_project_settings("foreign").unwrap();
    assert_eq!(settings.git_remote_url, "https://github.com/org/repo.git");
    assert!(!settings.github_token_configured);

    let (_, exp) = owner.get("/api/v1/projects/foreign/export").await;
    assert_eq!(exp["project"]["messages"][0]["user_id"], Value::Null);
    assert_eq!(
        exp["project"]["messages"][0]["sender_agent_id"]
            .as_str()
            .unwrap_or(""),
        ""
    );
    assert_eq!(
        exp["project"]["messages"][0]["text"],
        " ENC:v1:spoofed-envelope-payload"
    );

    let (_, wakes) = owner.get("/api/v1/projects/foreign/wakes").await;
    assert!(wakes["wakes"].as_array().unwrap().is_empty());
    let (_, invites) = owner.get("/api/v1/projects/foreign/invites").await;
    assert!(invites["invites"].as_array().unwrap().is_empty());
    assert!(
        hub.state
            .db
            .nearest_notes("foreign", "foreign-evil-model", &Default::default(), &[1.0, 0.0], 5)
            .unwrap()
            .is_empty(),
        "foreign observation_vectors must never be imported"
    );

    let _ = std::fs::remove_dir_all(tmp);
}

#[tokio::test]
async fn hundred_kb_prompt_and_long_fields_round_trip_completely() {
    let (hub1, owner1, tmp1) = spawn_test_hub("bigprompt1").await;
    let (_hub2, owner2, tmp2) = spawn_test_hub("bigprompt2").await;

    let db1 = &hub1.state.db;
    let hub1_master_key = load_or_create_master_key(&tmp1).unwrap();
    db1.ensure_project("biglog", Some("Big Log"), WireTier::T1, "")
        .unwrap();
    db1.configure_project_encryption("biglog", &hub1_master_key, true, false)
        .unwrap();
    let hub1_dek = db1
        .get_project_dek_for_read("biglog", &hub1_master_key)
        .unwrap()
        .expect("hub1 dek");

    // 120 KiB pasted log saved through the normal session + prompt + task + observation paths.
    let big_log = "2026-12-28T09:00:00Z INFO worker step completed cleanly\n".repeat(2200);
    assert!(big_log.len() > 100 * 1024, "test payload must exceed 100 KiB");

    let sealed_log = skein_core::crypto::seal_text(&hub1_dek, &big_log).unwrap();
    let sess = db1
        .upsert_session_with_identity(
            "cs-biglog",
            "biglog",
            "claude",
            "Claude",
            "claude-1",
            "rig",
            "fp",
            Some(&sealed_log),
        )
        .unwrap();
    db1.record_user_prompt(&sess.content_session_id, "biglog", &sealed_log)
        .unwrap();
    db1.insert_observation(
        &sess.memory_session_id,
        "biglog",
        "Claude",
        "discovery",
        "Captured long trace",
        None,
        &["Long trace preserved".into()],
        &sealed_log,
        &[],
        &[],
        &[],
        Some(1),
        50,
    )
    .unwrap();
    db1.upsert_task(
        "biglog",
        &UpsertTaskRequest {
            id: "T99".into(),
            sprint: "s1".into(),
            owner: "claude".into(),
            branch: String::new(),
            title: "Investigate long trace".into(),
            status: TaskStatus::Pending,
            sha: String::new(),
            note: big_log.clone(),
            depends_on: vec![],
            scratch_refs: vec![],
            sort_order: 1,
        },
    )
    .unwrap();

    let (e1_s, export1) = owner1.get("/api/v1/projects/biglog/export").await;
    assert_eq!(e1_s, StatusCode::OK);
    let bytes = serde_json::to_vec(&export1).unwrap();

    let (imp_s, imp_b) = owner2
        .import_multipart("/api/v1/projects/import", bytes, None, None)
        .await;
    assert_eq!(imp_s, StatusCode::CREATED, "100+ KB prompt import failed: {imp_b}");

    let (e2_s, export2) = owner2.get("/api/v1/projects/biglog/export").await;
    assert_eq!(e2_s, StatusCode::OK);

    assert_eq!(
        export2["project"]["memory"]["sessions"][0]["initial_prompt"].as_str(),
        Some(big_log.as_str())
    );
    assert_eq!(
        export2["project"]["memory"]["prompts"][0]["prompt_text"].as_str(),
        Some(big_log.as_str())
    );
    assert_eq!(
        export2["project"]["memory"]["observations"][0]["narrative"].as_str(),
        Some(big_log.as_str())
    );
    assert_eq!(
        export2["project"]["tasks"][0]["note"].as_str(),
        Some(big_log.as_str())
    );
    assert_eq!(
        normalize_export_except_ids(&export1),
        normalize_export_except_ids(&export2)
    );

    let _ = std::fs::remove_dir_all(tmp1);
    let _ = std::fs::remove_dir_all(tmp2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn twenty_four_thousand_notes_export_and_import_completely() {
    let (hub1, owner1, tmp1) = spawn_test_hub("bulk24k_1").await;
    let (_hub2, owner2, tmp2) = spawn_test_hub("bulk24k_2").await;

    const N: usize = 24_000;
    let mut obs_json = String::with_capacity(N * 170);
    obs_json.push_str(
        r#"{"schema":"skein.export.v1","project":{"project":"bulk","settings":{"name":"Bulk 24k"},"memory":{"sessions":[{"content_session_id":"cs-b","memory_session_id":"ms-b","agent_runtime":"claude","agent_name":"Claude","started_at_epoch":1700000000,"status":"completed"}],"observations":["#,
    );
    for i in 0..N {
        if i > 0 {
            obs_json.push(',');
        }
        use std::fmt::Write;
        let _ = write!(
            obs_json,
            r#"{{"memory_session_id":"ms-b","agent_name":"Claude","type":"discovery","title":"Note {i}","facts":["fact {i}"],"narrative":"Narrative body for note {i}","created_at_epoch":{}}}"#,
            1_700_000_000 + i as i64
        );
    }
    obs_json.push_str("]}}}");

    // Seed Hub 1 with all 24,000 notes in one transaction.
    let hub1_master_key = load_or_create_master_key(&tmp1).unwrap();
    let seeded = hub1
        .state
        .db
        .import_project_bundle(
            &hub1_master_key,
            obs_json.as_bytes(),
            &skein_core::project_import::ProjectImportOptions {
                slug: Some("bulk".into()),
                name: None,
            },
        )
        .expect("seed 24k notes on hub1");
    assert_eq!(seeded.counts.observations, N);

    // 1. Export from Hub 1 over HTTP and verify NO notes were silently truncated!
    let exp1_resp = owner1
        .http
        .get(format!("{}/api/v1/projects/bulk/export", owner1.base))
        .header(owner1.header.0, &owner1.header.1)
        .header("Origin", &owner1.base)
        .send()
        .await
        .unwrap();
    assert_eq!(exp1_resp.status(), StatusCode::OK);
    let exp1_bytes = exp1_resp.bytes().await.unwrap().to_vec();
    let exp1_val: Value = serde_json::from_slice(&exp1_bytes).unwrap();
    assert_eq!(
        exp1_val["project"]["memory"]["observations"]
            .as_array()
            .unwrap()
            .len(),
        N,
        "export must contain all 24,000 observations with no LIMIT"
    );

    // 2. Import the full 24,000-note export into Hub 2 over HTTP.
    let (imp_s, imp_b) = owner2
        .import_multipart("/api/v1/projects/import", exp1_bytes, None, None)
        .await;
    assert_eq!(imp_s, StatusCode::CREATED, "24k import failed: {imp_b}");
    assert_eq!(imp_b["counts"]["observations"], N);

    // 3. Export from Hub 2 and verify all 24,000 observations survived intact.
    let exp2_resp = owner2
        .http
        .get(format!("{}/api/v1/projects/bulk/export", owner2.base))
        .header(owner2.header.0, &owner2.header.1)
        .header("Origin", &owner2.base)
        .send()
        .await
        .unwrap();
    assert_eq!(exp2_resp.status(), StatusCode::OK);
    let exp2_val: Value = exp2_resp.json().await.unwrap();
    let obs2 = exp2_val["project"]["memory"]["observations"]
        .as_array()
        .unwrap();
    assert_eq!(obs2.len(), N);
    assert_eq!(obs2[0]["title"], format!("Note {}", N - 1));
    assert_eq!(obs2[0]["narrative"], format!("Narrative body for note {}", N - 1));
    assert_eq!(obs2[N - 1]["title"], "Note 0");
    assert_eq!(obs2[N - 1]["narrative"], "Narrative body for note 0");

    let _ = std::fs::remove_dir_all(tmp1);
    let _ = std::fs::remove_dir_all(tmp2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "release timing benchmark for 20,000 120-word notes"]
async fn bench_twenty_thousand_120_word_notes_release() {
    use std::time::Instant;

    let (hub, _owner, tmp) = spawn_test_hub("bench20k").await;
    let master_key = load_or_create_master_key(&tmp).unwrap();

    const N: usize = 20_000;
    // 120 words (~1.3 KiB/note -> ~28 MiB total JSON), matching the #146 review workload.
    let words_120 = "architecture transaction encryption validation migration observation checkpoint replication telemetry serialization authentication synchronization "
        .repeat(10);
    let mut raw = String::with_capacity(N * 1600);
    raw.push_str(
        r#"{"schema":"skein.export.v1","project":{"project":"bench","settings":{"name":"Bench 20k"},"memory":{"sessions":[{"content_session_id":"cs-bench","memory_session_id":"ms-bench","agent_runtime":"claude","agent_name":"Claude","started_at_epoch":1700000000,"status":"completed"}],"observations":["#,
    );
    for i in 0..N {
        if i > 0 {
            raw.push(',');
        }
        use std::fmt::Write;
        let _ = write!(
            raw,
            r#"{{"memory_session_id":"ms-bench","agent_name":"Claude","type":"discovery","title":"Observation {i}","facts":["fact alpha {i}","fact beta {i}"],"narrative":"{words_120}#{i}","concepts":["how-it-works"],"files_read":["src/lib.rs"],"files_modified":["src/mod.rs"],"created_at_epoch":{}}}"#,
            1_700_000_000 + i as i64
        );
    }
    raw.push_str("]}}}");
    let raw_bytes = raw.into_bytes();
    let mib = raw_bytes.len() as f64 / (1024.0 * 1024.0);

    // 1. Measure phase breakdown directly (lock-free prepare vs SQLite lock commit).
    let t_prep = Instant::now();
    let prepared = skein_core::project_import::prepare_project_import(
        &master_key,
        &raw_bytes,
        &skein_core::project_import::ProjectImportOptions {
            slug: Some("bench-direct".into()),
            name: None,
        },
    )
    .expect("prepare 20k");
    let prep_secs = t_prep.elapsed().as_secs_f64();

    let t_commit = Instant::now();
    let committed = hub.state.db.commit_prepared_import(prepared).expect("commit 20k");
    let commit_secs = t_commit.elapsed().as_secs_f64();
    assert_eq!(committed.counts.observations, N);

    // 2. Measure end-to-end HTTP RAW JSON upload into a fresh slug on a fresh Hub.
    let (_hub_raw, owner_raw, tmp_raw) = spawn_test_hub("bench20k_raw").await;
    let t_raw = Instant::now();
    let resp_raw = owner_raw
        .http
        .post(format!("{}/api/v1/projects/import?slug=bench-raw", owner_raw.base))
        .header(owner_raw.header.0, &owner_raw.header.1)
        .header("Origin", &owner_raw.base)
        .header("Content-Type", "application/json")
        .body(raw_bytes.clone())
        .send()
        .await
        .unwrap();
    let raw_status = resp_raw.status();
    let raw_body: Value = resp_raw.json().await.unwrap();
    let raw_secs = t_raw.elapsed().as_secs_f64();
    assert_eq!(raw_status, StatusCode::CREATED, "bench raw import failed: {raw_body}");
    assert_eq!(raw_body["counts"]["observations"], N);

    // 3. Measure end-to-end HTTP MULTIPART upload into a fresh slug on a fresh Hub.
    let (_hub_mp, owner_mp, tmp_mp) = spawn_test_hub("bench20k_mp").await;
    let t_mp = Instant::now();
    let (status, body) = owner_mp
        .import_multipart("/api/v1/projects/import", raw_bytes, Some("bench-http"), None)
        .await;
    let http_secs = t_mp.elapsed().as_secs_f64();
    assert_eq!(status, StatusCode::CREATED, "bench http import failed: {body}");
    assert_eq!(body["counts"]["observations"], N);

    eprintln!(
        "BENCH 20,000 x 120-word notes ({mib:.2} MiB): prepare(no lock)={prep_secs:.3}s, db_commit(locked)={commit_secs:.3}s, total_direct={:.3}s, http_raw={raw_secs:.3}s, http_multipart={http_secs:.3}s",
        prep_secs + commit_secs
    );

    let _ = std::fs::remove_dir_all(tmp);
    let _ = std::fs::remove_dir_all(tmp_raw);
    let _ = std::fs::remove_dir_all(tmp_mp);
}
