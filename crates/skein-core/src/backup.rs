//! One file with everything a Hub knows, closed with a password.
//!
//! It has the people, projects, messages, memories, files and settings. It never has a key: not the main
//! key, no project keys, no keys of computers, guests or providers, and no open sign-ins. Sealed texts are
//! opened on the way into the file, and the new Hub seals them again with keys of its own.
//!
//! The file starts with `SKEINBK1` and a small header with the salt. After that come pieces of AES-256-GCM.
//! The nonce of a piece is its number and whether it is the last, and the header belongs to each of them, so
//! a piece that was changed, swapped, dropped or cut off is always noticed. A piece starts with its kind:
//! first the manifest, then rows and files, at the end how many there were.

use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::{Path, PathBuf},
};

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use anyhow::{bail, ensure, Context, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rand::RngCore;
use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    config::{file_too_large, MemoryConfig, SavedSettings},
    crypto::{derive_sqlcipher_key_hex, open_text, seal_text, unwrap_dek, ENC_BLOB_HEAD, ENC_TEXT_PREFIX},
    db::SkeinDb,
    types::{EmailSettings, ScratchObject},
};

const MAGIC: &[u8; 8] = b"SKEINBK1";
/// Shorter passwords fall to somebody who has the file and time.
pub const MIN_PASSWORD_LEN: usize = 12;
/// A piece with rows is closed at about this size, before it is packed.
const ROWS: usize = 1024 * 1024;
/// A file goes into pieces of this size.
pub const DATA: usize = 1024 * 1024;
/// More than any real piece has. Without limits a made-up file could fill the memory.
const MAX_PIECE: usize = 64 * 1024 * 1024;
const MAX_ROWS: u64 = 256 * 1024 * 1024;

const MANIFEST: u8 = 1;
const ROW: u8 = 2;
const FILE: u8 = 3;
const FILE_DATA: u8 = 4;
const END: u8 = 5;

// ---------- What goes in ----------

struct Table {
    name: &'static str,
    /// Texts that are sealed with the key of their project.
    sealed: &'static [&'static str],
    /// What the file has instead of the real value.
    instead: &'static [(&'static str, &'static str)],
}

const fn all(name: &'static str) -> Table {
    Table { name, sealed: &[], instead: &[] }
}

/// In this order, because sealing needs the projects first. `scratch_objects` comes with the files.
const TABLES: &[Table] = &[
    all("users"),
    all("identities"),
    all("user_backgrounds"),
    // A provider without its secret cannot sign anybody in, so it waits until the secret is there again.
    Table { name: "auth_providers", sealed: &[], instead: &[("enabled", "0"), ("secret_enc", "''"), ("last_test_ok", "0")] },
    all("projects"),
    all("deleted_projects"),
    Table { name: "project_settings", sealed: &[], instead: &[("github_token_ref", "''")] },
    all("project_agents"),
    all("project_members"),
    Table { name: "project_viewers", sealed: &[], instead: &[("enabled", "0"), ("token_prefix", "''"), ("token_hash", "''")] },
    all("project_skills"),
    all("skill_revisions"),
    all("plans"),
    all("file_origins"),
    all("plan_sections"),
    all("tasks"),
    Table { name: "messages", sealed: &["text"], instead: &[] },
    // Nothing that was waiting or running on the old Hub may start on the new one.
    Table {
        name: "wake_requests",
        sealed: &[],
        instead: &[("status", "CASE WHEN status IN ('asking', 'queued', 'dispatched', 'running') THEN 'failed' ELSE status END")],
    },
    Table { name: "wake_activity_steps", sealed: &["text"], instead: &[] },
    Table { name: "sessions", sealed: &["initial_prompt"], instead: &[] },
    Table { name: "observations", sealed: &["title", "subtitle", "narrative"], instead: &[] },
    Table {
        name: "session_summaries",
        sealed: &["request", "investigated", "learned", "completed", "next_steps"],
        instead: &[],
    },
    Table { name: "user_prompts", sealed: &["prompt_text"], instead: &[] },
    all("savings_counters"),
    all("agent_savings"),
    all("agent_last_seen"),
    all("git_snapshots"),
    all("audit_events"),
];

/// Everything else, and why. A test makes sure that no table is forgotten.
pub(crate) const LEFT_OUT: &[(&str, &str)] = &[
    ("project_keys", "keys: a new Skein makes its own"),
    ("devices", "keys of computers and agents"),
    ("computer_codes", "codes to connect a computer"),
    ("web_sessions", "open sign-ins"),
    ("project_invites", "keys of guests"),
    ("invite_uses", "belongs to project_invites"),
    ("wake_runners", "keys of computers"),
    ("runner_commands", "orders to computers that are not connected any more"),
    ("approvals", "questions of agents that were open when the backup was made"),
    ("agent_switches", "which agents a computer may start: its owner decides again after the restore"),
    ("agent_models", "what an agent is started with on a computer: its owner chooses again after the restore"),
    ("lending", "who may use whose agents: everybody is asked again after the restore"),
    ("lend_asks", "belongs to lending"),
    ("agent_conversations", "conversations that go on in a tool on a computer"),
    ("agent_handshakes", "how computers were connected"),
    ("message_deliveries", "what still had to be brought to an agent"),
    ("memory_jobs", "notes that wait for a model, counted in the manifest"),
    ("memory_events", "which notes came in twice"),
    ("observation_vectors", "Skein makes them again"),
    ("scratch_objects", "comes with the files"),
    ("hub_settings", "has keys: what may move is in the manifest"),
    ("pending_deletes", "cleanup still waiting on this Skein for NATS or files"),
    ("sqlite_sequence", "SQLite's own"),
];

/// Every table listed in `TABLES` or `LEFT_OUT` that carries a `project` column, excluding
/// `audit_events` (audit trails are append-only and never erased when a project is deleted).
/// Single source of truth shared between backup and project deletion.
pub fn project_scoped_tables(conn: &Connection) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for name in TABLES.iter().map(|t| t.name).chain(LEFT_OUT.iter().map(|(n, _)| *n)) {
        if name == "audit_events" || name == "sqlite_sequence" {
            continue;
        }
        let cols = columns_of(conn, name)?;
        if cols.iter().any(|c| c == "project") {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// What the file has from `hub_settings`. Access rules are left out on purpose: they are about the old
/// network, and in a new one they could lock everybody out.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub hub: SavedSettings,
    #[serde(default)]
    pub memory: Option<MemoryConfig>,
    #[serde(default)]
    pub email: Option<EmailSettings>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Manifest {
    pub skein_version: String,
    pub created_at: String,
    pub people: u64,
    pub projects: u64,
    pub messages: u64,
    pub memories: u64,
    pub files: u64,
    pub file_bytes: u64,
    pub largest_file: u64,
    /// Projects whose texts are sealed with a key of their own.
    pub encrypted_projects: Vec<String>,
    /// Notes that no model had read yet. They stay on the old Hub.
    pub waiting_notes: u64,
    pub settings: Settings,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    pub rows: BTreeMap<String, u64>,
    pub files: u64,
    /// Files in the list of the old Hub that were not on its disk any more.
    pub missing: Vec<String>,
}

// ---------- The sealed file ----------

#[derive(Serialize, Deserialize)]
struct Header {
    salt: String,
    /// Argon2id: memory in KiB, rounds and lanes.
    m: u32,
    t: u32,
    p: u32,
}

impl Header {
    fn key(&self, password: &str) -> Result<Aes256Gcm> {
        // From the file, so somebody else may have chosen them.
        ensure!(
            (8 * 1024..=256 * 1024).contains(&self.m) && (1..=10).contains(&self.t) && (1..=4).contains(&self.p),
            "ERR:NOT_A_BACKUP: This is not a Skein backup."
        );
        let params = Params::new(self.m, self.t, self.p, Some(32)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut key = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &B64.decode(&self.salt).context("ERR:BACKUP_DAMAGED: This backup is damaged.")?, &mut key)
            .map_err(|e| anyhow::anyhow!("deriving the key of a backup: {e}"))?;
        Ok(Aes256Gcm::new_from_slice(&key)?)
    }
}

fn nonce(number: u64, last: bool) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[3] = u8::from(last);
    nonce[4..].copy_from_slice(&number.to_be_bytes());
    nonce
}

pub struct Sealer {
    cipher: Aes256Gcm,
    header: Vec<u8>,
    number: u64,
}

impl Sealer {
    /// Also returns the start of the file.
    pub fn new(password: &str) -> Result<(Self, Vec<u8>)> {
        ensure!(password.chars().count() >= MIN_PASSWORD_LEN, "ERR:BACKUP_PASSWORD_SHORT: Use at least {MIN_PASSWORD_LEN} characters.");
        let mut salt = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        // Slow on purpose: whoever has the file can try passwords for as long as they like.
        let (m, t) = if cfg!(test) { (8 * 1024, 1) } else { (64 * 1024, 3) };
        let head = Header { salt: B64.encode(salt), m, t, p: 1 };
        let json = serde_json::to_vec(&head)?;
        let header = [&MAGIC[..], &(json.len() as u32).to_be_bytes(), &json].concat();
        Ok((Self { cipher: head.key(password)?, header: header.clone(), number: 0 }, header))
    }

    fn seal(&mut self, kind: u8, data: &[u8], last: bool) -> Result<Vec<u8>> {
        let msg = [&[kind], data].concat();
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce(self.number, last)), Payload { msg: &msg, aad: &self.header })
            .map_err(|e| anyhow::anyhow!("sealing a backup: {e}"))?;
        ensure!(sealed.len() <= MAX_PIECE, "a single entry of {} bytes is too large for a backup", data.len());
        self.number += 1;
        Ok([&(sealed.len() as u32).to_be_bytes()[..], &sealed].concat())
    }

    pub fn manifest(&mut self, manifest: &Manifest) -> Result<Vec<u8>> {
        self.seal(MANIFEST, &serde_json::to_vec(manifest)?, false)
    }

    /// The start of a file. Its packed content follows in pieces of `DATA`.
    pub fn file(&mut self, obj: &ScratchObject, packed_bytes: usize) -> Result<Vec<u8>> {
        self.seal(FILE, &serde_json::to_vec(&json!({ "file": obj, "packed": packed_bytes }))?, false)
    }

    pub fn file_data(&mut self, piece: &[u8]) -> Result<Vec<u8>> {
        self.seal(FILE_DATA, piece, false)
    }

    pub fn end(mut self, totals: &Totals) -> Result<Vec<u8>> {
        self.seal(END, &serde_json::to_vec(totals)?, true)
    }
}

/// Takes the file in pieces of any size and gives back what was sealed.
struct Opener {
    password: String,
    /// What has arrived and is not used yet.
    waiting: Vec<u8>,
    open: Option<(Aes256Gcm, Vec<u8>)>,
    number: u64,
    done: bool,
}

impl Opener {
    fn next(&mut self) -> Result<Option<(u8, Vec<u8>)>> {
        if self.done {
            ensure!(self.waiting.is_empty(), "ERR:BACKUP_DAMAGED: There is something behind the end of this backup.");
            return Ok(None);
        }
        if self.open.is_none() {
            let start = self.waiting.len().min(MAGIC.len());
            ensure!(self.waiting[..start] == MAGIC[..start], "ERR:NOT_A_BACKUP: This is not a Skein backup.");
            let Some(json) = framed(&self.waiting[start..], 4096, "ERR:NOT_A_BACKUP: This is not a Skein backup.")? else {
                return Ok(None);
            };
            let head: Header = serde_json::from_slice(json).context("ERR:NOT_A_BACKUP: This is not a Skein backup.")?;
            let len = MAGIC.len() + 4 + json.len();
            let cipher = head.key(&self.password)?;
            self.open = Some((cipher, self.waiting.drain(..len).collect()));
        }
        let (cipher, header) = self.open.as_ref().expect("opened above");
        let Some(sealed) = framed(&self.waiting, MAX_PIECE, "ERR:BACKUP_DAMAGED: This backup is damaged.")? else {
            return Ok(None);
        };
        let try_as = |last| cipher.decrypt(Nonce::from_slice(&nonce(self.number, last)), Payload { msg: sealed, aad: header });
        let mut data = match try_as(false) {
            Ok(data) => data,
            Err(_) => match try_as(true) {
                Ok(data) => {
                    self.done = true;
                    data
                }
                Err(_) if self.number == 0 => {
                    bail!("ERR:BACKUP_PASSWORD_WRONG: This password does not open the backup, or the file is damaged.")
                }
                Err(_) => bail!("ERR:BACKUP_DAMAGED: This backup is damaged."),
            },
        };
        let used = 4 + sealed.len();
        self.waiting.drain(..used);
        self.number += 1;
        ensure!(!data.is_empty(), "ERR:BACKUP_DAMAGED: This backup is damaged.");
        let kind = data.remove(0);
        Ok(Some((kind, data)))
    }
}

/// A length and as many bytes, once all of them are there.
fn framed<'a>(from: &'a [u8], max: usize, wrong: &'static str) -> Result<Option<&'a [u8]>> {
    let Some(len) = from.first_chunk::<4>() else { return Ok(None) };
    let len = u32::from_be_bytes(*len) as usize;
    ensure!(len <= max, wrong);
    Ok(from.get(4..4 + len))
}

// ---------- Reading a Hub ----------

/// The Hub as it was at one moment. People can go on working while it is read.
pub struct Snapshot {
    conn: Connection,
    keys: HashMap<String, [u8; 32]>,
    encrypted: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Rows {
    table: String,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

impl SkeinDb {
    pub fn snapshot(&self, master_key: &[u8; 32]) -> Result<Snapshot> {
        let path: String =
            self.conn.lock().unwrap().query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get(0))?;
        let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\"; BEGIN;", derive_sqlcipher_key_hex(master_key)))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let (mut keys, mut encrypted) = (HashMap::new(), Vec::new());
        {
            let mut stmt = conn.prepare("SELECT project, enabled, wrapped_dek_b64 FROM project_keys WHERE wrapped_dek_b64 != ''")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let project: String = r.get(0)?;
                keys.insert(project.clone(), unwrap_dek(master_key, &r.get::<_, String>(2)?)?);
                if r.get::<_, i64>(1)? != 0 {
                    encrypted.push(project);
                }
            }
        }
        Ok(Snapshot { conn, keys, encrypted })
    }
}

impl Snapshot {
    pub fn manifest(&self, settings: Settings) -> Result<Manifest> {
        let count = |what: &str| self.conn.query_row(&format!("SELECT {what}"), [], |r| r.get::<_, i64>(0)).map(|n| n as u64);
        Ok(Manifest {
            skein_version: env!("CARGO_PKG_VERSION").to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            people: count("COUNT(*) FROM users WHERE role != 'backup'")?,
            projects: count("COUNT(*) FROM projects")?,
            messages: count("COUNT(*) FROM messages")?,
            memories: count("COUNT(*) FROM observations")?,
            files: count("COUNT(*) FROM scratch_objects")?,
            file_bytes: count("COALESCE(SUM(stored_bytes), 0) FROM scratch_objects")?,
            largest_file: count("COALESCE(MAX(raw_bytes), 0) FROM scratch_objects")?,
            encrypted_projects: self.encrypted.clone(),
            waiting_notes: count("COUNT(*) FROM memory_jobs")?,
            settings,
        })
    }

    /// Sends every row of every table, sealed and in pieces. Returns how many there were.
    pub fn rows(&self, sealer: &mut Sealer, mut send: impl FnMut(Vec<u8>) -> Result<()>) -> Result<BTreeMap<String, u64>> {
        let mut totals = BTreeMap::new();
        for table in TABLES {
            let columns = columns_of(&self.conn, table.name)?;
            let select: Vec<String> = columns
                .iter()
                .map(|c| match table.instead.iter().find(|(name, _)| name == c) {
                    Some((_, instead)) => format!("{instead} AS \"{c}\""),
                    None => format!("\"{c}\""),
                })
                .collect();
            let project_at = columns.iter().position(|c| c == "project");
            let sealed: Vec<bool> = columns.iter().map(|c| table.sealed.contains(&c.as_str())).collect();
            let mut stmt = self.conn.prepare(&format!("SELECT {} FROM \"{}\"", select.join(", "), table.name))?;
            let mut found = stmt.query([])?;
            let (mut batch, mut size, mut total) = (Vec::new(), 0, 0u64);
            let mut close = |batch: &mut Vec<Vec<Value>>| -> Result<()> {
                let rows = Rows { table: table.name.into(), columns: columns.clone(), rows: std::mem::take(batch) };
                let packed = zstd::encode_all(serde_json::to_vec(&rows)?.as_slice(), 3)?;
                send(sealer.seal(ROW, &packed, false)?)
            };
            while let Some(r) = found.next()? {
                let key = match project_at {
                    Some(i) if !table.sealed.is_empty() => self.keys.get(r.get_ref(i)?.as_str()?),
                    _ => None,
                };
                let mut row = Vec::with_capacity(columns.len());
                for (i, sealed) in sealed.iter().enumerate() {
                    row.push(match r.get_ref(i)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => n.into(),
                        ValueRef::Real(n) => n.into(),
                        ValueRef::Text(t) => {
                            size += t.len();
                            let text = std::str::from_utf8(t)?;
                            match key {
                                // What this key cannot open is not readable on the old Hub either, and stays as it is.
                                Some(key) if *sealed => open_text(key, text).unwrap_or_else(|_| text.to_string()).into(),
                                _ => text.into(),
                            }
                        }
                        ValueRef::Blob(b) => {
                            size += b.len() * 4 / 3;
                            json!({ "b64": B64.encode(b) })
                        }
                    });
                }
                batch.push(row);
                size += 16;
                total += 1;
                if size >= ROWS {
                    close(&mut batch)?;
                    size = 0;
                }
            }
            if !batch.is_empty() {
                close(&mut batch)?;
            }
            totals.insert(table.name.to_string(), total);
        }
        Ok(totals)
    }

    pub fn files(&self) -> Result<Vec<ScratchObject>> {
        let columns = "handle, project, filename, sha256, raw_bytes, stored_bytes, task_id, uploader, kind, pinned, ttl_secs, expires_at_epoch, created_at";
        let mut stmt = self.conn.prepare(&format!("SELECT {columns} FROM scratch_objects"))?;
        let found = stmt.query_map([], |r| {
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
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }
}

fn columns_of(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = stmt.query_map([table], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(names)
}

// ---------- Filling a new Hub ----------

/// What one file may have, and all of them together.
#[derive(Clone, Copy)]
pub struct Room {
    pub max_file: u64,
    pub all_files: u64,
}

/// A new database next to the one in use. Nothing of the Hub changes until the whole backup is in it.
pub struct Restore {
    opener: Opener,
    db: SkeinDb,
    path: PathBuf,
    master_key: [u8; 32],
    room: Room,
    manifest: Option<Manifest>,
    keys: Option<HashMap<String, [u8; 32]>>,
    file: Option<(ScratchObject, usize, Vec<u8>)>,
    /// How much room the files took so far.
    stored: u64,
    seen: Totals,
    end: Option<Totals>,
}

const NEWER: &str = "ERR:BACKUP_NEWER: This backup is from a newer version of Skein. Update this Skein first.";

impl Restore {
    /// `path` is where the new database is built.
    pub fn new(password: &str, path: &Path, master_key: &[u8; 32], room: Room) -> Result<Self> {
        let db = SkeinDb::open_encrypted(path, master_key)?;
        {
            // It is thrown away if anything goes wrong, so it does not have to survive a power cut.
            let conn = db.conn.lock().unwrap();
            conn.pragma_update(None, "synchronous", "OFF")?;
            for table in TABLES {
                conn.execute(&format!("DELETE FROM \"{}\"", table.name), [])?;
            }
        }
        Ok(Self {
            opener: Opener { password: password.to_string(), waiting: Vec::new(), open: None, number: 0, done: false },
            db,
            path: path.to_path_buf(),
            master_key: *master_key,
            room,
            manifest: None,
            keys: None,
            file: None,
            stored: 0,
            seen: Totals::default(),
            end: None,
        })
    }

    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    pub fn is_complete(&self) -> bool {
        self.end.is_some()
    }

    /// Takes the next part of the file. `store` gets every shared file, sealed with the keys of this Hub.
    pub fn feed(&mut self, part: &[u8], mut store: impl FnMut(&ScratchObject, &[u8]) -> Result<()>) -> Result<()> {
        self.opener.waiting.extend_from_slice(part);
        while let Some((kind, data)) = self.opener.next()? {
            let first = self.manifest.is_none();
            ensure!((kind == MANIFEST) == first && (kind == FILE_DATA) == self.file.is_some(), "ERR:BACKUP_DAMAGED: This backup is damaged.");
            match kind {
                MANIFEST => {
                    let manifest: Manifest = serde_json::from_slice(&data).context(NEWER)?;
                    ensure!(manifest.largest_file <= self.room.max_file, "ERR:BACKUP_NO_ROOM: {}", file_too_large(Some(manifest.largest_file), self.room.max_file));
                    self.manifest = Some(manifest);
                    let room = self.files_room();
                    let manifest = self.manifest.as_ref().expect("just set");
                    ensure!(
                        manifest.file_bytes <= room,
                        "ERR:BACKUP_NO_ROOM: The files in this backup need {}, and this Skein has room for {}.",
                        crate::config::format_bytes_human(manifest.file_bytes),
                        crate::config::format_bytes_human(room)
                    );
                }
                ROW => self.rows(&data)?,
                FILE => {
                    #[derive(Deserialize)]
                    struct Start {
                        file: ScratchObject,
                        packed: usize,
                    }
                    let start: Start = serde_json::from_slice(&data).context(NEWER)?;
                    // The handle becomes a file name on this disk.
                    let digits = start.file.handle.strip_prefix("#o").unwrap_or_default();
                    ensure!(digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_hexdigit()), "ERR:BACKUP_DAMAGED: This backup is damaged.");
                    ensure!(start.packed as u64 <= self.room.max_file + self.room.max_file / 100 + 4096, "ERR:BACKUP_DAMAGED: This backup is damaged.");
                    let mut buf = Vec::with_capacity(ENC_BLOB_HEAD + start.packed + 16);
                    buf.resize(ENC_BLOB_HEAD, 0);
                    self.file = Some((start.file, start.packed, buf));
                    self.close_file(&mut store)?;
                }
                FILE_DATA => {
                    let (_, packed, buf) = self.file.as_mut().expect("checked above");
                    ensure!(buf.len() + data.len() <= ENC_BLOB_HEAD + *packed, "ERR:BACKUP_DAMAGED: This backup is damaged.");
                    buf.extend_from_slice(&data);
                    self.close_file(&mut store)?;
                }
                END => {
                    let end: Totals = serde_json::from_slice(&data).context(NEWER)?;
                    self.seen.missing = end.missing.clone();
                    let told: BTreeMap<_, _> = end.rows.iter().filter(|(_, n)| **n > 0).map(|(t, n)| (t.clone(), *n)).collect();
                    ensure!(self.opener.done && told == self.seen.rows && end.files == self.seen.files, "ERR:BACKUP_DAMAGED: This backup is not complete.");
                    self.end = Some(end);
                }
                _ => bail!(NEWER),
            }
        }
        Ok(())
    }

    /// The keys of the new Hub, made when the projects are there.
    fn key(&mut self, project: &str) -> Result<Option<[u8; 32]>> {
        if self.keys.is_none() {
            let mut keys = HashMap::new();
            for p in &self.manifest.as_ref().expect("comes first").encrypted_projects {
                self.db.configure_project_encryption(p, &self.master_key, true, false)?;
                if let Some(key) = self.db.get_project_dek_for_write(p, &self.master_key)? {
                    keys.insert(p.clone(), key);
                }
            }
            self.keys = Some(keys);
        }
        Ok(self.keys.as_ref().and_then(|k| k.get(project)).copied())
    }

    fn rows(&mut self, packed: &[u8]) -> Result<()> {
        let mut json = Vec::new();
        zstd::stream::read::Decoder::new(packed)?.take(MAX_ROWS + 1).read_to_end(&mut json)?;
        ensure!(json.len() as u64 <= MAX_ROWS, "ERR:BACKUP_DAMAGED: This backup is damaged.");
        let Rows { table, columns, rows } = serde_json::from_slice(&json).context("ERR:BACKUP_DAMAGED: This backup is damaged.")?;
        // Names from the file end up in SQL, so only those that this Hub has are let through.
        let table = TABLES.iter().find(|t| t.name == table).context(NEWER)?;
        let known = columns_of(&self.db.conn.lock().unwrap(), table.name)?;
        ensure!(columns.iter().all(|c| known.contains(c)), NEWER);
        let project_at = columns.iter().position(|c| c == "project");
        let mut sealed_rows = Vec::with_capacity(rows.len());
        for row in rows {
            ensure!(row.len() == columns.len(), "ERR:BACKUP_DAMAGED: This backup is damaged.");
            let key = match project_at.and_then(|i| row[i].as_str()) {
                Some(project) if !table.sealed.is_empty() => self.key(project)?,
                _ => None,
            };
            let values = row.into_iter().zip(&columns).map(|(value, column)| {
                Ok(match value {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Bool(b) => i64::from(b).into(),
                    Value::Number(n) => match n.as_i64() {
                        Some(i) => i.into(),
                        None => n.as_f64().context("ERR:BACKUP_DAMAGED: This backup is damaged.")?.into(),
                    },
                    Value::String(s) => match &key {
                        Some(key) if table.sealed.contains(&column.as_str()) && !s.starts_with(ENC_TEXT_PREFIX) => seal_text(key, &s)?.into(),
                        _ => s.into(),
                    },
                    blob => B64.decode(blob["b64"].as_str().context("ERR:BACKUP_DAMAGED: This backup is damaged.")?)?.into(),
                })
            });
            sealed_rows.push(values.collect::<Result<Vec<_>>>()?);
        }
        let names: Vec<String> = columns.iter().map(|c| format!("\"{c}\"")).collect();
        let places = vec!["?"; columns.len()].join(", ");
        let mut conn = self.db.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(&format!("INSERT INTO \"{}\" ({}) VALUES ({places})", table.name, names.join(", ")))?;
            for row in &sealed_rows {
                stmt.execute(rusqlite::params_from_iter(row)).with_context(|| format!("ERR:BACKUP_DAMAGED: a row of {} does not fit", table.name))?;
            }
        }
        tx.commit()?;
        *self.seen.rows.entry(table.name.to_string()).or_default() += sealed_rows.len() as u64;
        Ok(())
    }

    fn files_room(&self) -> u64 {
        let wanted = self.manifest.as_ref().and_then(|m| m.settings.hub.scratch_max_bytes);
        wanted.unwrap_or(0).max(self.room.all_files)
    }

    /// Seals and stores the current file once all of it is there.
    fn close_file(&mut self, store: &mut impl FnMut(&ScratchObject, &[u8]) -> Result<()>) -> Result<()> {
        if self.file.as_ref().is_none_or(|(_, packed, buf)| buf.len() < ENC_BLOB_HEAD + packed) {
            return Ok(());
        }
        let (mut obj, _, mut buf) = self.file.take().expect("checked above");
        let key = self.key(&obj.project)?.unwrap_or_else(|| crate::crypto::derive_hub_file_key(&self.master_key));
        crate::crypto::seal_in_place(&key, &mut buf)?;
        obj.stored_bytes = buf.len() as u64;
        self.stored += obj.stored_bytes;
        let room = self.files_room();
        ensure!(self.stored <= room, "ERR:BACKUP_NO_ROOM: The files in this backup need more than the {} this Skein has room for.", crate::config::format_bytes_human(room));
        store(&obj, &buf)?;
        self.db.upsert_scratch_meta(&obj)?;
        self.seen.files += 1;
        Ok(())
    }

    /// Closes the finished database. `backup_hash` is the new password of the emergency sign-in.
    /// Memory settings that `known_address` refuses are not taken over: the notes follow fixed rules until the owner chose.
    pub fn finish(mut self, backup_hash: &str, known_address: impl Fn(&MemoryConfig) -> bool) -> Result<(PathBuf, Manifest, Totals)> {
        ensure!(self.end.is_some(), "ERR:BACKUP_DAMAGED: This backup is not complete.");
        let _ = self.key("")?; // also when no row needed them
        ensure!(self.db.has_owner_user()?, "ERR:BACKUP_DAMAGED: This backup has no owner in it.");
        let settings = &mut self.manifest.as_mut().expect("comes first").settings;
        if settings.memory.as_ref().is_some_and(|m| !known_address(m)) {
            settings.memory = Some(MemoryConfig { provider: "deterministic".into(), ..Default::default() });
            settings.hub.choose_memory = true;
        }
        self.db.ignore_settings_files()?;
        self.db.update_saved_settings(|s| {
            *s = settings.hub.clone();
            s.choose_computer = true; // keys of computers are in no backup
        })?;
        if let Some(memory) = &settings.memory {
            self.db.save_memory_config(memory)?;
        }
        if let Some(email) = &settings.email {
            self.db.save_email_settings(email)?;
        }
        let conn = self.db.conn.into_inner().unwrap();
        // The file can come from an older version, or from somebody who wrote it by hand.
        for table in TABLES {
            for (column, instead) in table.instead {
                conn.execute(&format!("UPDATE \"{}\" SET \"{column}\" = {instead}", table.name), [])?;
            }
        }
        let now = chrono::Utc::now().to_rfc3339();
        if conn.execute("UPDATE users SET password_hash = ?1, disabled_at = NULL, updated_at = ?2 WHERE role = 'backup'", [backup_hash, &now])? == 0 {
            let id = format!("usr_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
            conn.execute(
                "INSERT INTO users (id, name, role, password_hash, created_at, updated_at) VALUES (?1, 'Backup Admin', 'backup', ?2, ?3, ?3)",
                [&id, backup_hash, &now],
            )?;
        }
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        conn.close().map_err(|(_, e)| e)?;
        std::fs::OpenOptions::new().write(true).open(&self.path)?.sync_all()?;
        Ok((self.path, self.manifest.expect("comes first"), self.seen))
    }
}

impl SkeinDb {
    /// Whether nobody has done anything on this Hub yet. Only then a backup may take its place.
    pub fn is_untouched(&self) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        for table in ["users", "messages", "tasks", "plans", "observations", "user_prompts", "scratch_objects", "devices", "project_invites", "deleted_projects"] {
            if conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM {table})"), [], |r| r.get::<_, bool>(0))? {
                return Ok(false);
            }
        }
        Ok(conn.query_row("SELECT NOT EXISTS (SELECT 1 FROM projects WHERE slug != 'default')", [], |r| r.get(0))?)
    }

    /// The owner who has been there the longest.
    pub fn first_owner(&self) -> Result<String> {
        let sql = "SELECT id FROM users WHERE role = 'owner' AND disabled_at IS NULL ORDER BY created_at LIMIT 1";
        Ok(self.conn.lock().unwrap().query_row(sql, [], |r| r.get(0))?)
    }

    /// Puts a finished database in the place of the one in use. The rename is the one moment that counts:
    /// before it the Hub is as empty as it was, after it everything is there.
    pub fn replace_with(&self, new: &Path, master_key: &[u8; 32]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let path: PathBuf =
            conn.query_row("SELECT file FROM pragma_database_list WHERE name = 'main'", [], |r| r.get::<_, String>(0))?.into();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        let old = std::mem::replace(&mut *conn, Connection::open_in_memory()?);
        if let Err((old, e)) = old.close() {
            *conn = old;
            return Err(e.into());
        }
        // The log of the old database must never be read into the new one.
        for end in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", path.display()));
        }
        let moved = std::fs::rename(new, &path);
        *conn = Self::open_encrypted(&path, master_key)?.conn.into_inner().unwrap();
        moved.context("putting the restored database in place")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use crate::config::WireTier;

    const OLD: [u8; 32] = [1; 32];
    const NEW: [u8; 32] = [2; 32];
    const PASSWORD: &str = "a long enough password";
    const ROOM: Room = Room { max_file: 1_000_000, all_files: 10_000_000 };

    fn dir() -> TestDir {
        TestDir::made("backup")
    }

    fn tables(conn: &Connection) -> Vec<String> {
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '%\\_fts%' ESCAPE '\\'").unwrap();
        let names = stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        names
    }

    /// Every row of a table as text, with sealed texts opened.
    fn dump(db: &SkeinDb, master: &[u8; 32], table: &str) -> Vec<String> {
        let conn = db.conn.lock().unwrap();
        let columns = columns_of(&conn, table).unwrap();
        let project_at = columns.iter().position(|c| c == "project");
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().unwrap() {
            let mut line = String::new();
            for (i, column) in columns.iter().enumerate() {
                let mut text = format!("{:?}", r.get::<_, rusqlite::types::Value>(i).unwrap());
                if let Ok(raw) = r.get_ref(i).unwrap().as_str() {
                    if raw.starts_with(ENC_TEXT_PREFIX) {
                        let project: String = r.get(project_at.unwrap()).unwrap();
                        let wrapped: String = conn
                            .query_row("SELECT wrapped_dek_b64 FROM project_keys WHERE project = ?1", [project], |r| r.get(0))
                            .unwrap();
                        text = format!("Text({:?}) was sealed", open_text(&unwrap_dek(master, &wrapped).unwrap(), raw).unwrap());
                    }
                }
                line += &format!("{column}={text} ");
            }
            out.push(line);
        }
        out.sort();
        out
    }

    /// A Hub with two rows in every table, one project of which has a key of its own.
    fn full_hub(path: &Path) -> SkeinDb {
        let db = SkeinDb::open_encrypted(path, &OLD).unwrap();
        for p in ["open", "sealed"] {
            db.ensure_project(p, Some("A Game"), WireTier::T1, "").unwrap();
        }
        db.configure_project_encryption("sealed", &OLD, true, false).unwrap();
        let key = db.get_project_dek_for_write("sealed", &OLD).unwrap().unwrap();
        let conn = db.conn.lock().unwrap();
        for table in tables(&conn) {
            if ["projects", "project_keys", "sqlite_sequence"].contains(&table.as_str()) {
                continue;
            }
            let sealed = TABLES.iter().find(|t| t.name == table).map(|t| t.sealed).unwrap_or_default();
            let mut stmt = conn.prepare(&format!("SELECT name, type FROM pragma_table_info('{table}')")).unwrap();
            let columns: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
            conn.execute(&format!("DELETE FROM \"{table}\""), []).unwrap();
            for (n, project) in ["open", "sealed"].iter().enumerate() {
                let values = columns.iter().map(|(name, kind)| -> rusqlite::types::Value {
                    match (name.as_str(), kind.as_str()) {
                        ("project", _) => project.to_string().into(),
                        ("role", _) => ["owner", "backup"][n].to_string().into(),
                        ("disabled_at", _) => rusqlite::types::Value::Null,
                        ("handle", _) => format!("#o0000000{n}").into(),
                        ("status", _) => ["queued", "done"][n].to_string().into(),
                        (_, "INTEGER") => (1000 + n as i64).into(),
                        (_, "BLOB") => vec![0u8, 255, n as u8].into(),
                        (name, _) => {
                            let text = format!("SECRET-{table}-{name}-{n} ä\"\n");
                            let seal = *project == "sealed" && sealed.contains(&name);
                            if seal { seal_text(&key, &text).unwrap().into() } else { text.into() }
                        }
                    }
                });
                let marks = vec!["?"; columns.len()].join(",");
                conn.execute(&format!("INSERT INTO \"{table}\" VALUES ({marks})"), rusqlite::params_from_iter(values)).unwrap();
            }
        }
        drop(conn);
        db
    }

    fn write(db: &SkeinDb) -> Vec<u8> {
        let (mut sealer, mut out) = Sealer::new(PASSWORD).unwrap();
        let snapshot = db.snapshot(&OLD).unwrap();
        out.extend(sealer.manifest(&snapshot.manifest(Settings::default()).unwrap()).unwrap());
        let rows = snapshot
            .rows(&mut sealer, |piece| {
                out.extend(piece);
                Ok(())
            })
            .unwrap();
        let mut totals = Totals { rows, ..Default::default() };
        for file in snapshot.files().unwrap() {
            let packed = vec![9u8; DATA + 5];
            out.extend(sealer.file(&file, packed.len()).unwrap());
            for piece in packed.chunks(DATA) {
                out.extend(sealer.file_data(piece).unwrap());
            }
            totals.files += 1;
        }
        out.extend(sealer.end(&totals).unwrap());
        out
    }

    const FILES: Room = Room { max_file: 2_000_000, ..ROOM };

    fn read(file: &[u8], password: &str, room: Room, piece: usize) -> Result<(SkeinDb, Vec<String>)> {
        let folder = dir();
        let path = folder.join("new.sqlite3");
        let mut stored = Vec::new();
        let mut restore = Restore::new(password, &path, &NEW, room)?;
        for part in file.chunks(piece) {
            restore.feed(part, |obj, sealed| {
                assert!(sealed.starts_with(b"SKNE1"));
                stored.push(obj.handle.clone());
                Ok(())
            })?;
        }
        let (path, ..) = restore.finish("NEW-BACKUP-HASH", |_| true)?;
        Ok((SkeinDb::open_encrypted(&path, &NEW)?, stored))
    }

    fn code(result: Result<(SkeinDb, Vec<String>)>) -> String {
        let text = format!("{:#}", result.err().expect("must fail"));
        text.split(": ").next().unwrap().to_string()
    }

    #[test]
    fn no_table_is_forgotten() {
        let folder = dir();
        let db = SkeinDb::open_encrypted(&folder.join("a.sqlite3"), &OLD).unwrap();
        let conn = db.conn.lock().unwrap();
        let mut told: Vec<&str> = TABLES.iter().map(|t| t.name).chain(LEFT_OUT.iter().map(|t| t.0)).collect();
        let mut there = tables(&conn);
        told.sort();
        there.sort();
        assert_eq!(told, there, "a new table must be in TABLES or in LEFT_OUT, with a reason");
        for table in TABLES {
            let columns = columns_of(&conn, table.name).unwrap();
            for name in table.sealed.iter().chain(table.instead.iter().map(|(n, _)| n)) {
                assert!(columns.contains(&name.to_string()), "{}.{name}", table.name);
            }
        }
    }

    #[test]
    fn everything_comes_back_and_no_key_is_in_the_file() {
        let folder = dir();
        let old = full_hub(&folder.join("old.sqlite3"));
        let file = write(&old);
        let (new, stored) = read(&file, PASSWORD, FILES, 7919).unwrap();
        assert_eq!(stored, ["#o00000000", "#o00000001"]);
        for table in TABLES {
            let (before, after) = (dump(&old, &OLD, table.name), dump(&new, &NEW, table.name));
            // Every Hub has the project "default" as well.
            assert_eq!(before.len(), if table.name == "projects" { 3 } else { 2 }, "{}", table.name);
            if table.instead.is_empty() && table.name != "users" {
                assert_eq!(before, after, "{}", table.name);
            }
            // Sealed before means sealed after, with another key.
            let sealed = |rows: &[String]| rows.iter().map(|r| r.matches("was sealed").count()).sum::<usize>();
            assert_eq!(sealed(&after), table.sealed.len(), "{}", table.name);
        }
        for (table, why) in LEFT_OUT {
            let left = dump(&new, &NEW, table).len();
            let expected = match *table { "project_keys" => 1, "scratch_objects" => 2, "sqlite_sequence" => continue, "hub_settings" => 2, _ => 0 };
            assert_eq!(left, expected, "{table}: {why}");
            assert!(!dump(&new, &NEW, table).concat().contains("SECRET-hub_settings"), "{table}: {why}");
        }
        assert_ne!(old.get_project_dek_for_read("sealed", &OLD).unwrap(), new.get_project_dek_for_read("sealed", &NEW).unwrap());
        let users = dump(&new, &NEW, "users").join("\n");
        assert!(users.contains("SECRET-users-password_hash-0") && users.contains("NEW-BACKUP-HASH") && !users.contains("password_hash-1"));
        let wakes = dump(&new, &NEW, "wake_requests").join("\n");
        assert!(wakes.contains("failed") && wakes.contains("done") && !wakes.contains("queued"));

        // What is inside, read the way a thief with the password would.
        let mut opener = Opener { password: PASSWORD.into(), waiting: file, open: None, number: 0, done: false };
        let mut inside = String::new();
        while let Some((kind, data)) = opener.next().unwrap() {
            let data = if kind == ROW { zstd::decode_all(data.as_slice()).unwrap() } else { data };
            inside += &String::from_utf8_lossy(&data);
        }
        for secret in [
            "auth_providers-secret_enc", "project_settings-github_token_ref", "project_viewers-token", "devices-", "web_sessions-",
            "computer_codes-", "project_invites-", "wake_runners-", "project_keys-", "memory_jobs-", ENC_TEXT_PREFIX,
        ] {
            assert!(!inside.contains(&format!("SECRET-{secret}")) && !inside.contains(ENC_TEXT_PREFIX), "{secret} is in the file");
        }
        assert!(inside.contains("SECRET-messages-text-1") && inside.contains("SECRET-auth_providers-client_id-0"));
    }

    #[test]
    fn a_wrong_password_and_every_kind_of_damage_are_noticed() {
        let folder = dir();
        let file = write(&full_hub(&folder.join("old.sqlite3")));
        let try_with = |file: &[u8]| code(read(file, PASSWORD, FILES, 1 << 20));
        assert_eq!(code(read(&file, "another long password", FILES, 1 << 20)), "ERR:BACKUP_PASSWORD_WRONG");
        assert_eq!(try_with(b"PK\x03\x04 this is a zip"), "ERR:NOT_A_BACKUP");
        assert_eq!(try_with(&file[..file.len() - 1]), "ERR:BACKUP_DAMAGED");
        assert_eq!(try_with(&[&file[..], b"x"].concat()), "ERR:BACKUP_DAMAGED");
        for at in [40, 200, file.len() / 2, file.len() - 3] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(try_with(&bad).starts_with("ERR:"), "byte {at}");
        }
        let mut bad = file.clone();
        bad[40] = b'@'; // not a character of the salt
        assert_eq!(try_with(&bad), "ERR:BACKUP_DAMAGED");

        // Cut or swapped exactly between two pieces.
        let mut starts = vec![MAGIC.len()];
        while let Some(len) = file[*starts.last().unwrap()..].first_chunk::<4>() {
            starts.push(starts.last().unwrap() + 4 + u32::from_be_bytes(*len) as usize);
        }
        let piece = |i: usize| &file[starts[i]..starts[i + 1]];
        assert!(starts.len() > 30 && *starts.last().unwrap() == file.len());
        assert_eq!(try_with(&file[..starts[starts.len() - 2]]), "ERR:BACKUP_DAMAGED");
        assert_eq!(try_with(&[&file[..starts[5]], &file[starts[6]..]].concat()), "ERR:BACKUP_DAMAGED");
        assert_eq!(try_with(&[&file[..starts[5]], piece(6), piece(5), &file[starts[7]..]].concat()), "ERR:BACKUP_DAMAGED");
    }

    #[test]
    fn a_made_up_file_cannot_reach_other_places_or_fill_the_memory() {
        let start = || {
            let (mut sealer, mut out) = Sealer::new(PASSWORD).unwrap();
            out.extend(sealer.manifest(&Manifest::default()).unwrap());
            (sealer, out)
        };
        let row = |table: &str, column: &str| {
            let (mut sealer, mut out) = start();
            let rows = Rows { table: table.into(), columns: vec![column.into()], rows: vec![vec!["x".into()]] };
            out.extend(sealer.seal(ROW, &zstd::encode_all(serde_json::to_vec(&rows).unwrap().as_slice(), 3).unwrap(), false).unwrap());
            code(read(&out, PASSWORD, ROOM, 1 << 20))
        };
        assert_eq!(row("devices", "id"), "ERR:BACKUP_NEWER", "keys do not come in either");
        assert_eq!(row("sqlite_master", "name"), "ERR:BACKUP_NEWER");
        assert_eq!(row("users", "id\") SELECT 1; --"), "ERR:BACKUP_NEWER");

        let object = |handle: &str| ScratchObject {
            handle: handle.into(), project: "p".into(), filename: "a".into(), sha256: String::new(), raw_bytes: 1, stored_bytes: 1,
            task_id: None, uploader: String::new(), kind: "file".into(), pinned: false, ttl_secs: 0, expires_at_epoch: 0, created_at: String::new(),
        };
        for (handle, packed) in [("#o../../etc", 1), ("../admin", 1), ("#o0000000g", 1), ("#o00000000", 50_000_000_000)] {
            let (mut sealer, mut out) = start();
            out.extend(sealer.file(&object(handle), packed).unwrap());
            assert_eq!(code(read(&out, PASSWORD, ROOM, 1 << 20)), "ERR:BACKUP_DAMAGED", "{handle}");
        }

        let manifest = |m: Manifest| {
            let (mut sealer, mut out) = Sealer::new(PASSWORD).unwrap();
            out.extend(sealer.manifest(&m).unwrap());
            format!("{:#}", read(&out, PASSWORD, ROOM, 1 << 20).err().unwrap())
        };
        assert!(manifest(Manifest { largest_file: 5_000_000, ..Default::default() }).contains("This file is 5 MB. This Skein takes files up to 1 MB."));
        assert!(manifest(Manifest { file_bytes: 50 << 30, ..Default::default() }).contains("need 50.00 GiB"));

        // A header that asks for far too much memory.
        let json = br#"{"salt":"AAAAAAAAAAAAAAAAAAAAAA==","m":4000000,"t":3,"p":1}"#;
        let huge = [&MAGIC[..], &(json.len() as u32).to_be_bytes(), json].concat();
        assert_eq!(code(read(&huge, PASSWORD, ROOM, 1 << 20)), "ERR:NOT_A_BACKUP");
        assert!(Sealer::new("too short").is_err());
    }

    #[test]
    fn the_new_database_takes_the_place_of_the_empty_one() {
        let folder = dir();
        let old = full_hub(&folder.join("old.sqlite3"));
        let home = dir();
        let hub = SkeinDb::open_encrypted(&home.join("skein.sqlite3"), &NEW).unwrap();
        hub.ensure_project("default", None, WireTier::T1, "").unwrap();
        let mut restore = Restore::new(PASSWORD, &home.join("restore.sqlite3"), &NEW, FILES).unwrap();
        restore.feed(&write(&old), |_, _| Ok(())).unwrap();
        assert!(!hub.has_owner_user().unwrap(), "nothing changes before the end");
        let (path, _, totals) = restore.finish("hash", |_| true).unwrap();
        assert_eq!(totals.files, 2);
        hub.replace_with(&path, &NEW).unwrap();
        assert!(hub.has_owner_user().unwrap());
        hub.ensure_project("afterwards", None, WireTier::T1, "").unwrap();
        drop(hub);
        let again = SkeinDb::open_encrypted(&home.join("skein.sqlite3"), &NEW).unwrap();
        let projects = again.list_project_slugs().unwrap();
        assert!(projects.contains(&"afterwards".to_string()) && projects.contains(&"sealed".to_string()));
        assert!(!path.exists() && !home.join("restore.sqlite3-wal").exists());
    }

    #[test]
    fn t40_delete_project_clears_every_table_except_audit_keeps_other_byte_for_byte_and_frees_pages() {
        let folder = dir();
        let path = folder.join("t40_full.sqlite3");
        let db = full_hub(&path);
        // Add non-`project`-column child rows (plan_sections, invite_uses) and per-project hub_settings
        // plus real FTS5-indexed observations/prompts/summaries for both projects.
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO plans (id, project, sprint, version, title, format, sha256, bytes, content, created_at)
                 VALUES ('plan_open', 'open', 's1', 1, 'Open Plan', 'md', 'h1', 10, '# Open', '2026-01-01T00:00:00Z'),
                        ('plan_sealed', 'sealed', 's1', 1, 'Sealed Plan', 'md', 'h2', 10, '# Sealed', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO plan_sections (plan_id, idx, slug, level, heading, est_tokens, content)
                 VALUES ('plan_open', 0, 'open-sec', 1, 'Open', 5, 'keep open section'),
                        ('plan_sealed', 0, 'sealed-sec', 1, 'Sealed', 5, 'delete sealed section')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO project_invites (id, project, label, token_prefix, token_hash, scopes_json, wire_tier, max_uses, use_count, created_by, created_at)
                 VALUES ('inv_open', 'open', 'O', 'skn_inv_o', 'ho', '{}', 'T1', 5, 1, 'u', '2026-01-01T00:00:00Z'),
                        ('inv_sealed', 'sealed', 'S', 'skn_inv_s', 'hs', '{}', 'T1', 5, 1, 'u', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO invite_uses (invite_id, user_id) VALUES ('inv_open', 'u_open'), ('inv_sealed', 'u_sealed')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO hub_settings (name, value)
                 VALUES ('github_token/open', '\"gh_open\"'),
                        ('previous_key/open', '\"pk_open\"'),
                        ('github_token/sealed', '\"gh_sealed\"'),
                        ('previous_key/sealed', '\"pk_sealed\"')",
                [],
            )
            .unwrap();
            // Insert distinctive FTS-searchable observations and bulk messages to verify freed pages.
            conn.execute(
                "INSERT INTO observations (memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, created_at_epoch)
                 VALUES ('ms_o', 'open', 'A', 'note', 'KeepOpenNeedle', '', '[]', 'open body', '[]', '[]', '[]', 1000),
                        ('ms_s', 'sealed', 'A', 'note', 'DeleteSealedNeedle', '', '[]', 'sealed body', '[]', '[]', '[]', 1000)",
                [],
            )
            .unwrap();
            let big = "x".repeat(4000);
            for i in 0..80 {
                conn.execute(
                    "INSERT INTO messages (project, sprint, sender, recipient, kind, tag, tier, text, created_at)
                     VALUES ('sealed', 's1', 'A', 'All', 'handoff', '', 'T1', ?1, '2025-01-01T00:00:00Z')",
                    rusqlite::params![format!("{big}-{i}")],
                )
                .unwrap();
            }
        }

        let (live_before, _, _) = db.live_database_bytes().unwrap();

        // Snapshot every table's rows that belong to `open` (or are global) before deleting `sealed`.
        let all_tables = {
            let conn = db.conn.lock().unwrap();
            tables(&conn)
        };
        let mut open_rows_before: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in &all_tables {
            if matches!(t.as_str(), "sqlite_sequence" | "deleted_projects" | "pending_deletes") {
                continue;
            }
            let rows: Vec<String> = dump(&db, &OLD, t)
                .into_iter()
                .filter(|line| {
                    !line.contains("project=Text(\"sealed\")")
                        && !line.contains("slug=Text(\"sealed\")")
                        && !line.contains("plan_id=Text(\"plan_sealed\")")
                        && !line.contains("invite_id=Text(\"inv_sealed\")")
                        && !line.contains("name=Text(\"github_token/sealed\")")
                        && !line.contains("name=Text(\"previous_key/sealed\")")
                })
                .collect();
            open_rows_before.insert(t.clone(), rows);
        }

        let summary = db.delete_project("sealed", false).unwrap();
        assert_eq!(summary.slug, "sealed");
        assert!(!summary.files.is_empty(), "must return scratch_objects handles for file deletion");
        assert!(db.is_project_deleted("sealed").unwrap());

        // 1. Every table (except append-only audit_events) has ZERO rows for `sealed`, and `open` is byte-for-byte identical.
        for t in &all_tables {
            if matches!(t.as_str(), "sqlite_sequence" | "deleted_projects" | "pending_deletes") {
                continue;
            }
            let after = dump(&db, &OLD, t);
            if t != "audit_events" {
                for row in &after {
                    assert!(!row.contains("project=Text(\"sealed\")"), "leftover sealed row in {t}: {row}");
                    assert!(!row.contains("slug=Text(\"sealed\")"), "leftover sealed slug in {t}: {row}");
                    assert!(!row.contains("plan_id=Text(\"plan_sealed\")"), "leftover plan_sections row: {row}");
                    assert!(!row.contains("invite_id=Text(\"inv_sealed\")"), "leftover invite_uses row: {row}");
                    assert!(!row.contains("github_token/sealed"), "leftover github_token in hub_settings: {row}");
                    assert!(!row.contains("previous_key/sealed"), "leftover previous_key in hub_settings: {row}");
                }
                assert_eq!(after, open_rows_before[t], "non-deleted rows changed in table {t}");
            } else {
                // Audit log stays intact (never erased on delete).
                assert!(after.iter().any(|r| r.contains("project=Text(\"sealed\")")));
            }
        }

        // 2. FTS5 search indexes pass integrity-check and deleted tokens are gone while `open` stays searchable.
        {
            let conn = db.conn.lock().unwrap();
            for fts in ["observations_fts", "user_prompts_fts", "session_summaries_fts"] {
                conn.execute(&format!("INSERT INTO {fts}({fts}) VALUES('integrity-check')"), [])
                    .unwrap_or_else(|e| panic!("{fts} integrity-check failed: {e}"));
            }
            let sealed_hits: i64 = conn
                .query_row("SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH 'DeleteSealedNeedle'", [], |r| r.get(0))
                .unwrap();
            let open_hits: i64 = conn
                .query_row("SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH 'KeepOpenNeedle'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(sealed_hits, 0, "FTS5 must drop deleted project's tokens");
            assert_eq!(open_hits, 1, "FTS5 must preserve other project's tokens");
        }

        // 3. Freed SQLite pages count as room (live_bytes drops without running VACUUM).
        let (live_after, _, free_after) = db.live_database_bytes().unwrap();
        assert!(free_after > 0, "deleting bulk rows must produce freelist pages");
        assert!(live_after < live_before, "live bytes must drop ({live_after} < {live_before})");

        // 4. deleted_projects marker survives full backup & restore.
        let backup_bytes = write(&db);
        let (restored, _) = read(&backup_bytes, PASSWORD, FILES, 7919).unwrap();
        assert!(restored.is_project_deleted("sealed").unwrap());

        // 5. Deleting "default" does NOT bring it back on DB reopen, and deleting the last project is refused.
        db.delete_project("default", false).unwrap();
        drop(db);
        let reopened = SkeinDb::open_encrypted(&path, &OLD).unwrap();
        let slugs = reopened.list_project_slugs().unwrap();
        assert_eq!(slugs, vec!["open".to_string()], "deleted 'default' must NOT come back on reopen");
        assert!(matches!(reopened.delete_project("open", false), Err(crate::db::DbError::LastProject(_))));
    }

    #[test]
    fn t40_delete_project_recovers_when_existing_db_fts_index_is_out_of_step() {
        let folder = dir();
        let path = folder.join("t40_fts_drift.sqlite3");
        let db = SkeinDb::open_encrypted(&path, &OLD).unwrap();
        db.create_project_explicit("drifted", Some("Drifted"), WireTier::T1, "").unwrap();
        {
            let conn = db.conn.lock().unwrap();
            // Simulate an older DB whose observations_fts drifted out of step with observations.
            conn.execute_batch("DROP TRIGGER obs_ai; DROP TRIGGER obs_ad;").unwrap();
            conn.execute(
                "INSERT INTO observations (memory_session_id, project, agent_name, type, title, subtitle, facts, narrative, concepts, files_read, files_modified, created_at_epoch)
                 VALUES ('ms1', 'drifted', 'A', 'note', 'UnindexedNote', '', '[]', 'body', '[]', '[]', '[]', 1000)",
                [],
            )
            .unwrap();
        }
        drop(db);

        // Reopen installs obs_ad trigger on the existing DB; delete MUST NOT fail on the out-of-step row.
        let reopened = SkeinDb::open_encrypted(&path, &OLD).unwrap();
        reopened.delete_project("drifted", false).unwrap();
        assert!(reopened.is_project_deleted("drifted").unwrap());
        let conn = reopened.conn.lock().unwrap();
        conn.execute("INSERT INTO observations_fts(observations_fts) VALUES('integrity-check')", [])
            .unwrap();
    }

    #[test]
    fn t40_import_from_claude_mem_clears_deleted_project_marker() {
        let work = dir();
        let db = SkeinDb::open_encrypted(&work.join("skein.sqlite3"), &OLD).unwrap();
        db.create_project_explicit("revive-cm", Some("Revive"), WireTier::T1, "").unwrap();
        db.delete_project("revive-cm", false).unwrap();
        assert!(db.is_project_deleted("revive-cm").unwrap());

        let cm = work.join("claude-mem.db");
        let src = rusqlite::Connection::open(&cm).unwrap();
        src.execute_batch(
            "CREATE TABLE sdk_sessions (content_session_id TEXT, memory_session_id TEXT, project TEXT, user_prompt TEXT, started_at TEXT, started_at_epoch INTEGER, completed_at TEXT, completed_at_epoch INTEGER, status TEXT, prompt_counter INTEGER);
             CREATE TABLE user_prompts (content_session_id TEXT, prompt_number INTEGER, prompt_text TEXT, created_at TEXT, created_at_epoch INTEGER);
             CREATE TABLE observations (memory_session_id TEXT, project TEXT, type TEXT, title TEXT, subtitle TEXT, facts TEXT, narrative TEXT, concepts TEXT, files_read TEXT, files_modified TEXT, prompt_number INTEGER, discovery_tokens INTEGER, created_at TEXT, created_at_epoch INTEGER);
             CREATE TABLE session_summaries (memory_session_id TEXT, project TEXT, request TEXT, investigated TEXT, learned TEXT, completed TEXT, next_steps TEXT, files_read TEXT, files_edited TEXT, notes TEXT, prompt_number INTEGER, discovery_tokens INTEGER, created_at TEXT, created_at_epoch INTEGER);
             INSERT INTO sdk_sessions VALUES ('cs1','ms1','revive-cm','hi','2026-01-01T00:00:00Z',1000,NULL,NULL,'active',1);",
        )
        .unwrap();
        drop(src);

        let (s, _, _, _) = db.import_from_claude_mem(&cm).unwrap();
        assert_eq!(s, 1);
        assert!(!db.is_project_deleted("revive-cm").unwrap());
        assert!(db.project_exists("revive-cm").unwrap());
    }

    /// The start of a backup says how much room its files need. What follows has to fit as well.
    #[test]
    fn a_file_written_by_hand_switches_nothing_on() {
        let folder = dir();
        let file = write(&full_hub(&folder.join("old.sqlite3")));
        let mut restore = Restore::new(PASSWORD, &folder.join("new.sqlite3"), &NEW, FILES).unwrap();
        restore.feed(&file, |_, _| Ok(())).unwrap();
        // What such a file can put there.
        restore.db.conn.lock().unwrap().execute_batch(
            "UPDATE project_settings SET github_token_ref = 'env:HOME'; UPDATE project_viewers SET enabled = 1, token_hash = 'known';
             UPDATE auth_providers SET enabled = 1, secret_enc = 'x'; UPDATE wake_requests SET status = 'queued';",
        ).unwrap();
        let (path, ..) = restore.finish("NEW-BACKUP-HASH", |_| true).unwrap();
        let new = SkeinDb::open_encrypted(&path, &NEW).unwrap();
        let left = "SELECT (SELECT COUNT(*) FROM project_settings WHERE github_token_ref != '')
            + (SELECT COUNT(*) FROM project_viewers WHERE enabled OR token_hash != '') + (SELECT COUNT(*) FROM auth_providers WHERE enabled OR secret_enc != '')
            + (SELECT COUNT(*) FROM wake_requests WHERE status = 'queued')";
        assert_eq!(new.conn.lock().unwrap().query_row(left, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn a_restore_takes_no_more_files_than_it_announced() {
        let room = Room { max_file: 1_000_000, all_files: 1_000_000 };
        let (mut sealer, mut file) = Sealer::new("a long password").unwrap();
        // Announced: no files at all.
        file.extend(sealer.manifest(&Manifest::default()).unwrap());
        let packed = vec![7u8; 200_000];
        let mut totals = Totals::default();
        for n in 0..20 {
            let object = ScratchObject {
                handle: format!("#o{n:08x}"),
                project: "p".into(),
                filename: "a".into(),
                sha256: String::new(),
                raw_bytes: 1,
                stored_bytes: 1,
                task_id: None,
                uploader: String::new(),
                kind: "file".into(),
                pinned: false,
                ttl_secs: 0,
                expires_at_epoch: 0,
                created_at: String::new(),
            };
            file.extend(sealer.file(&object, packed.len()).unwrap());
            file.extend(sealer.file_data(&packed).unwrap());
            totals.files += 1;
        }
        file.extend(sealer.end(&totals).unwrap());

        let dir = TestDir::made("room");
        let mut restore = Restore::new("a long password", &dir.join("new.sqlite3"), &[2; 32], room).unwrap();
        let mut stored = 0usize;
        let taken = restore.feed(&file, |_, sealed| {
            stored += sealed.len();
            Ok(())
        });
        assert!(
            taken.is_err(),
            "the backup announced 0 bytes of files, the Hub has room for {} bytes, and the restore stored {stored} bytes",
            room.all_files
        );
    }
}
