//! `skein-core` — Shared domain models, wire guardrails, BPE token accounting,
//! secret scrubbing, `claude-mem`-faithful SQLite memory store, and security primitives.

pub mod auth;
pub mod backup;
pub mod config;
pub mod crypto;
pub mod db;
pub mod db_auth;
pub mod db_lend;
pub mod db_memory;
pub mod db_settings;
pub mod db_v2;
pub mod guardrails;
pub mod db_approvals;
pub mod mem_save;
pub mod models;
pub mod project_import;
pub mod security;
pub mod skills;
#[doc(hidden)]
pub mod test_dir;
pub mod types;

pub const APP_NAME: &str = "skein";
pub const TAGLINE: &str = "Interwoven agent context.";
pub const DEFAULT_SCRATCH_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const MIN_SCRATCH_MAX_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
/// What one shared file may have. Cloudflare lets no more through, and many Hubs are behind it.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 100_000_000;
pub const MIN_MAX_FILE_BYTES: u64 = 1_000_000;
