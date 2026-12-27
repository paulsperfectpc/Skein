use anyhow::{Context, Result};
use async_nats::jetstream::{self, kv, stream};
use async_nats::HeaderMap;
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
