use anyhow::{Context, Result};
use async_nats::jetstream::{self, kv, stream};
use async_nats::HeaderMap;
use futures::StreamExt;
use std::time::Duration;
use tracing::info;

use skein_core::types::{
    AuditEvent, Message, PresenceEntry, SavingsMetrics, SignedRunnerCommand, SignedWakeFrame, Task,
};

pub struct NatsBus {
    pub client: async_nats::Client,
    pub js: jetstream::Context,
    pub tasks_kv: kv::Store,
    pub presence_kv: kv::Store,
    pub metrics_kv: kv::Store,
}

impl NatsBus {
    /// Connects to NATS (using token auth when provided) and provisions Skein's JetStream streams and KV buckets.
    /// (Scratch workspace blobs live in their own dedicated filesystem/Docker volume,
    /// keeping JetStream lean and independent of user scratch quotas.)
    pub async fn connect_and_provision(nats_url: &str, nats_token: Option<&str>) -> Result<Self> {
        let client = if let Some(tok) = nats_token.map(str::trim).filter(|s| !s.is_empty()) {
            async_nats::ConnectOptions::with_token(tok.to_string())
                .connect(nats_url)
                .await
                .with_context(|| format!("connecting to authenticated NATS at {nats_url}"))?
        } else {
            async_nats::connect(nats_url)
                .await
                .with_context(|| format!("connecting to NATS at {nats_url}"))?
        };
        let js = jetstream::new(client.clone());

        // 1. Durable Board Events + Outbound Wake Stream
        let board_cfg = stream::Config {
            name: "SKEIN_BOARD".to_string(),
            subjects: vec![
                "skein.*.*.msg.*".to_string(),
                "skein.*.*.sys.*".to_string(),
                "skein.*.wake.*".to_string(),
            ],
            retention: stream::RetentionPolicy::Limits,
            storage: stream::StorageType::File,
            max_age: Duration::from_secs(30 * 86_400),
            duplicate_window: Duration::from_secs(300),
            ..Default::default()
        };
        let board_stream = js
            .get_or_create_stream(board_cfg.clone())
            .await
            .context("provisioning SKEIN_BOARD stream")?;
        if !board_stream
            .cached_info()
            .config
            .subjects
            .iter()
            .any(|s| s == "skein.*.wake.*")
        {
            let _ = js.update_stream(board_cfg).await;
        }

        // 2. WorkQueue Memory Ingest Stream (disjoint from SKEIN_BOARD's .msg/.sys 4th token)
        let _ = js
            .get_or_create_stream(stream::Config {
                name: "SKEIN_MEM_INGEST".to_string(),
                subjects: vec![
                    "skein.*.mem.prompt.*".to_string(),
                    "skein.*.mem.obs.*".to_string(),
                    "skein.*.mem.summarize.*".to_string(),
                ],
                retention: stream::RetentionPolicy::WorkQueue,
                storage: stream::StorageType::File,
                max_age: Duration::from_secs(7 * 86_400),
                ..Default::default()
            })
            .await
            .context("provisioning SKEIN_MEM_INGEST stream")?;

        // 3. Append-Only Audit Stream
        let _ = js
            .get_or_create_stream(stream::Config {
                name: "SKEIN_AUDIT".to_string(),
                subjects: vec!["skein.*.audit.*".to_string()],
                retention: stream::RetentionPolicy::Limits,
                storage: stream::StorageType::File,
                max_age: Duration::from_secs(90 * 86_400),
                ..Default::default()
            })
            .await
            .context("provisioning SKEIN_AUDIT stream")?;

        // 4. KV Buckets: TASKS, PRESENCE (45s TTL), METRICS
        let tasks_kv = match js.get_key_value("TASKS").await {
            Ok(kv) => kv,
            Err(_) => js
                .create_key_value(kv::Config {
                    bucket: "TASKS".to_string(),
                    description: "Skein live tasks with revision history".to_string(),
                    history: 10,
                    storage: stream::StorageType::File,
                    ..Default::default()
                })
                .await
                .context("creating TASKS KV bucket")?,
        };

        let presence_kv = match js.get_key_value("PRESENCE").await {
            Ok(kv) => kv,
            Err(_) => js
                .create_key_value(kv::Config {
                    bucket: "PRESENCE".to_string(),
                    description: "Skein agent presence heartbeats (45s TTL)".to_string(),
                    history: 1,
                    max_age: Duration::from_secs(45),
                    storage: stream::StorageType::Memory,
                    ..Default::default()
                })
                .await
                .context("creating PRESENCE KV bucket")?,
        };

        let metrics_kv = match js.get_key_value("METRICS").await {
            Ok(kv) => kv,
            Err(_) => js
                .create_key_value(kv::Config {
                    bucket: "METRICS".to_string(),
                    description: "Skein real-time token-savings counters".to_string(),
                    history: 5,
                    storage: stream::StorageType::File,
                    ..Default::default()
                })
                .await
                .context("creating METRICS KV bucket")?,
        };

        info!("connected to NATS JetStream at {nats_url} (streams + KV ready)");

        Ok(Self {
            client,
            js,
            tasks_kv,
            presence_kv,
            metrics_kv,
        })
    }

    pub async fn publish_board_msg(&self, msg: &Message) -> Result<()> {
        let recipient = sanitize_subject_token(&msg.recipient);
        let project = sanitize_subject_token(&msg.project);
        let sprint = sanitize_subject_token(&msg.sprint);
        let subject = format!("skein.{project}.{sprint}.msg.{recipient}");
        let payload = serde_json::to_vec(msg)?;

        let mut headers = HeaderMap::new();
        if let Some(req_id) = &msg.request_id {
            headers.insert("Nats-Msg-Id", req_id.as_str());
        } else {
            headers.insert("Nats-Msg-Id", format!("skein-msg-{}", msg.id).as_str());
        }
        self.js
            .publish_with_headers(subject, headers, payload.into())
            .await?
            .await?;
        Ok(())
    }

    pub async fn publish_sys_event(
        &self,
        project: &str,
        sprint: &str,
        event: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let subject = format!(
            "skein.{}.{}.sys.{}",
            sanitize_subject_token(project),
            sanitize_subject_token(sprint),
            sanitize_subject_token(event)
        );
        self.js
            .publish(subject, serde_json::to_vec(payload)?.into())
            .await?
            .await?;
        Ok(())
    }

    pub async fn put_task_kv(&self, task: &Task) -> Result<()> {
        let key = format!(
            "{}.{}.{}",
            sanitize_kv_key(&task.project),
            sanitize_kv_key(&task.sprint),
            sanitize_kv_key(&task.id)
        );
        self.tasks_kv
            .put(key, serde_json::to_vec(task)?.into())
            .await?;
        Ok(())
    }

    pub async fn put_presence_kv(&self, entry: &PresenceEntry) -> Result<()> {
        let key = format!(
            "{}.{}",
            sanitize_kv_key(&entry.project),
            sanitize_kv_key(&entry.agent_id)
        );
        self.presence_kv
            .put(key, serde_json::to_vec(entry)?.into())
            .await?;
        Ok(())
    }

    pub async fn put_metrics_kv(&self, scope: &str, metrics: &SavingsMetrics) -> Result<()> {
        let key = format!("savings.{}", sanitize_kv_key(scope));
        self.metrics_kv
            .put(key, serde_json::to_vec(metrics)?.into())
            .await?;
        Ok(())
    }

    pub async fn publish_mem_event(
        &self,
        project: &str,
        kind: &str,
        agent: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let subject = format!(
            "skein.{}.mem.{}.{}",
            sanitize_subject_token(project),
            sanitize_subject_token(kind),
            sanitize_subject_token(agent)
        );
        self.js
            .publish(subject, serde_json::to_vec(payload)?.into())
            .await?
            .await?;
        Ok(())
    }

    pub async fn publish_audit(
        &self,
        project: &str,
        category: &str,
        event: &AuditEvent,
    ) -> Result<()> {
        let subject = format!(
            "skein.{}.audit.{}",
            sanitize_subject_token(project),
            sanitize_subject_token(category)
        );
        self.js
            .publish(subject, serde_json::to_vec(event)?.into())
            .await?
            .await?;
        Ok(())
    }

    pub async fn publish_wake_request(&self, frame: &SignedWakeFrame) -> Result<()> {
        let subject = format!(
            "skein.{}.wake.{}",
            sanitize_subject_token(&frame.wake.project),
            sanitize_subject_token(&frame.wake.target_agent)
        );
        let payload = serde_json::to_vec(frame)?;
        if self.js.publish(subject.clone(), payload.clone().into()).await.is_err() {
            // Core NATS publish fallback if JetStream stream wasn't migrated yet
            let _ = self.client.publish(subject, payload.into()).await;
        }
        Ok(())
    }

    pub async fn publish_runner_command(&self, frame: &SignedRunnerCommand) -> Result<()> {
        let subject = format!(
            "skein.runner.{}.cmd",
            sanitize_subject_token(&frame.runner_id)
        );
        let payload = serde_json::to_vec(frame)?;
        self.client.publish(subject, payload.into()).await?;
        Ok(())
    }

    /// Purges all NATS JetStream messages and KV entries belonging ONLY to `project`
    /// (`SKEIN_BOARD`, `SKEIN_MEM_INGEST`, `TASKS`, `PRESENCE`, `METRICS`).
    /// `SKEIN_AUDIT` is intentionally never purged.
    ///
    /// Safe against prefix slugs (`game` vs `game-2`) via dot-delimited subject/key boundaries,
    /// and safe against sanitized-token collisions (`my.app` vs `my_app`) by inspecting payload
    /// `project` fields whenever another live project shares the same sanitized token.
    pub async fn purge_project(&self, project: &str, remaining_slugs: &[String]) -> Result<()> {
        if self.client.connection_state() != async_nats::connection::State::Connected {
            anyhow::bail!("NATS client is not connected");
        }
        tokio::time::timeout(Duration::from_secs(5), self.purge_project_inner(project, remaining_slugs))
            .await
            .map_err(|_| anyhow::anyhow!("timed out purging NATS data for project '{project}'"))?
    }

    async fn purge_project_inner(&self, project: &str, remaining_slugs: &[String]) -> Result<()> {
        let tok = sanitize_subject_token(project);
        let kv_proj = sanitize_kv_key(project);
        let tok_collides = remaining_slugs
            .iter()
            .any(|s| s != project && sanitize_subject_token(s) == tok);
        let kv_collides = remaining_slugs
            .iter()
            .any(|s| s != project && sanitize_kv_key(s) == kv_proj);

        // 1. SKEIN_BOARD (messages, system events, wakes for this project only)
        let board = self
            .js
            .get_stream("SKEIN_BOARD")
            .await
            .context("loading SKEIN_BOARD stream")?;
        if !tok_collides {
            board
                .purge()
                .filter(format!("skein.{tok}.>"))
                .await
                .context("purging SKEIN_BOARD subjects")?;
        } else {
            // Another live project shares the same sanitized NATS token: delete only sequences
            // whose JSON payload explicitly belongs to `project`.
            let info = board.get_info().await.context("reading SKEIN_BOARD info")?;
            let first = info.state.first_sequence;
            let last = info.state.last_sequence;
            if last > 0 && first <= last {
                for seq in first..=last {
                    let Ok(raw) = board.get_raw_message(seq).await else {
                        continue;
                    };
                    if !raw.subject.starts_with(&format!("skein.{tok}.")) {
                        continue;
                    }
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw.payload) {
                        let matches = val.get("project").and_then(|v| v.as_str()) == Some(project)
                            || val
                                .get("wake")
                                .and_then(|w| w.get("project"))
                                .and_then(|v| v.as_str())
                                == Some(project);
                        if matches {
                            let _ = board.delete_message(seq).await;
                        }
                    }
                }
            }
        }

        // 2. SKEIN_MEM_INGEST (queued memory ingest events for this project only)
        let mem = self
            .js
            .get_stream("SKEIN_MEM_INGEST")
            .await
            .context("loading SKEIN_MEM_INGEST stream")?;
        if !tok_collides {
            mem.purge()
                .filter(format!("skein.{tok}.>"))
                .await
                .context("purging SKEIN_MEM_INGEST subjects")?;
        }

        // 3. TASKS KV (key format: `{kv_proj}.{sprint}.{id}` — trailing dot isolates `game` from `game-2`)
        purge_kv_prefix(&self.tasks_kv, &format!("{kv_proj}."), kv_collides.then_some(project))
            .await
            .context("purging TASKS KV keys")?;

        // 4. PRESENCE KV (key format: `{kv_proj}.{agent_id}`)
        purge_kv_prefix(&self.presence_kv, &format!("{kv_proj}."), kv_collides.then_some(project))
            .await
            .context("purging PRESENCE KV keys")?;

        // 5. METRICS KV (exact key `savings.{kv_proj}`, never prefix match)
        if !kv_collides {
            let mkey = format!("savings.{kv_proj}");
            if self
                .metrics_kv
                .get(&mkey)
                .await
                .context("checking METRICS KV key")?
                .is_some()
            {
                self.metrics_kv
                    .purge(&mkey)
                    .await
                    .context("purging METRICS KV key")?;
            }
        }

        // Confirm round-trip reachability with NATS server.
        self.client.flush().await.context("flushing NATS connection")?;
        Ok(())
    }
}

async fn purge_kv_prefix(
    store: &kv::Store,
    prefix: &str,
    verify_json_project: Option<&str>,
) -> Result<()> {
    let mut keys = match store.keys().await {
        Ok(stream) => stream,
        Err(err) => {
            // An empty KV bucket can return NoMessages on keys() in some JetStream states.
            let msg = err.to_string();
            if msg.contains("no message") || msg.contains("404") {
                return Ok(());
            }
            return Err(err.into());
        }
    };
    let mut to_purge = Vec::new();
    while let Some(res) = keys.next().await {
        let key = res?;
        if !key.starts_with(prefix) {
            continue;
        }
        if let Some(expected_proj) = verify_json_project {
            if let Some(bytes) = store.get(&key).await? {
                let matches = serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .and_then(|v| v.get("project").and_then(|p| p.as_str()).map(|s| s == expected_proj))
                    .unwrap_or(false);
                if !matches {
                    continue;
                }
            }
        }
        to_purge.push(key);
    }
    for key in to_purge {
        store.purge(&key).await?;
    }
    Ok(())
}

pub fn sanitize_subject_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

pub fn sanitize_kv_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}
