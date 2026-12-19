//! `skein-hub` — NATS JetStream/KV/Object Store hub, axum HTTPS/SSE/WS server,
//! BYOM `claude-mem` memory worker, and Phase-5 security enforcement.

pub fn banner() -> String {
    format!("{} — {}", skein_core::APP_NAME, skein_core::TAGLINE)
}
