use anyhow::{Context, Result};
use async_nats::jetstream::{self, kv, object_store, stream};
use async_nats::HeaderMap;
use bytes::Bytes;
use tokio::io::AsyncReadExt;
use std::time::Duration;
use tracing::{info, warn};

use skein_core::types::{AuditEvent, Message, PresenceEntry, SavingsMetrics, Task};

pub struct NatsBus {
    pub client: async_nats::Client,
    pub js: jetstream::Context,
    pub tasks_kv: kv::Store,
    pub presence_kv: kv::Store,
    pub metrics_kv: kv::Store,
    pub scratch_store: object_store::ObjectStore,
}

impl NatsBus {
    pub async fn connect_and_provision(nats_url: &str, scratch_max_bytes: u64) -> Result<Self> {
        let client = async_nats::connect(nats_url)
            .await
            .with_context(|| format!("connecting to NATS at {nats_url}"))?;
        let js = jetstream::new(client.clone());

        // 1. Durable Board Events Stream
        let _ = js
            .get_or_create_stream(stream::Config {
                name: "SKEIN_BOARD".to_string(),
                subjects: vec![
                    "skein.*.*.msg.*".to_string(),
                    "skein.*.*.sys.*".to_string(),
                ],
                retention: stream::RetentionPolicy::Limits,
                storage: stream::StorageType::File,
                max_age: Duration::from_secs(30 * 86_400),
                duplicate_window: Duration::from_secs(300),
                ..Default::default()
            })
            .await
            .context("provisioning SKEIN_BOARD stream")?;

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

        // 5. Flexible Object Store: SCRATCH_POOL (default 2 GiB, live-resizable)
        let scratch_store = match js.get_object_store("SCRATCH_POOL").await {
            Ok(os) => os,
            Err(_) => js
                .create_object_store(object_store::Config {
                    bucket: "SCRATCH_POOL".to_string(),
                    description: Some("Skein flexible agent scratch pool & plans".to_string()),
                    max_bytes: scratch_max_bytes as i64,
                    storage: stream::StorageType::File,
                    ..Default::default()
                })
                .await
                .context("creating SCRATCH_POOL object store")?,
        };

        info!(
            "connected to NATS JetStream at {nats_url} (SCRATCH_POOL quota = {} bytes)",
            scratch_max_bytes
        );

        Ok(Self {
            client,
            js,
            tasks_kv,
            presence_kv,
            metrics_kv,
            scratch_store,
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

    pub async fn put_scratch_obj(&self, key: &str, data: &[u8]) -> Result<()> {
        let mut cursor = std::io::Cursor::new(data.to_vec());
        self.scratch_store.put(key, &mut cursor).await?;
        Ok(())
    }

    pub async fn get_scratch_obj(&self, key: &str) -> Result<Bytes> {
        let mut obj = self.scratch_store.get(key).await?;
        let mut buf = Vec::new();
        obj.read_to_end(&mut buf).await?;
        Ok(Bytes::from(buf))
    }

    pub async fn delete_scratch_obj(&self, key: &str) -> Result<()> {
        let _ = self.scratch_store.delete(key).await;
        Ok(())
    }

    /// Live-resizes the underlying JetStream `OBJ_SCRATCH_POOL` stream `max_bytes` without wiping blobs.
    pub async fn resize_scratch_pool(&self, new_max_bytes: u64) -> Result<()> {
        let stream_name = "OBJ_SCRATCH_POOL";
        match self.js.get_stream(stream_name).await {
            Ok(mut s) => {
                let mut cfg = s.info().await?.config.clone();
                cfg.max_bytes = new_max_bytes as i64;
                self.js.update_stream(cfg).await?;
                info!("live-resized NATS Object Store SCRATCH_POOL to {new_max_bytes} bytes");
            }
            Err(err) => {
                warn!("could not locate OBJ_SCRATCH_POOL for live resize: {err}");
            }
        }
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
