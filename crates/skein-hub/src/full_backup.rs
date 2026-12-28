//! A whole Hub as one sealed file, and back into a new one. What is inside is in `skein_core::backup`.
//!
//! Creating: the owner chooses a password (`POST /api/v1/backup`) and gets an address that works once, so the
//! browser can save a file of any size by itself. Restoring is part of the setup of an empty Hub. The file
//! comes in pieces, because proxies limit how much one request may have. Until the last step the Hub stays
//! as empty as it was.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Extension, Path as UrlPath, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use skein_core::{
    auth::{generate_session_token, hash_password, recovery_key_last6, write_recovery_wrap},
    backup::{Manifest, Restore, Room, Sealer, Settings, Snapshot, Totals, DATA, MIN_PASSWORD_LEN},
    config::SavedSettings,
    crypto,
    security::{constant_time_eq, sha256_hex},
    types::{IdentityContext, ScratchObject},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, OwnedSemaphorePermit, Semaphore},
    time::timeout,
};
use tracing::warn;

use crate::access_shield::CallerInfo;
use crate::auth_routes::{extend_setup, require_valid_setup_cookie, setup_done};
use crate::files::STALLED;
use crate::guest::{api_err, ApiErr};
use crate::server::{authorize, err_500, HubState};

/// How long the address of a new backup works.
const TICKET: Duration = Duration::from_secs(60);
/// Small enough for every proxy, and for a small machine to get through before the browser gives up.
const PIECE: usize = 16 * 1024 * 1024;
/// A large backup over a slow line.
const RESTORE_SECS: i64 = 24 * 60 * 60;
const UNFINISHED: &str = ".skein-restore-";

pub fn full_backup_router() -> Router<Arc<HubState>> {
    Router::new()
        .route("/api/v1/backup", post(create))
        .route("/api/v1/backup/{ticket}", get(download))
        .route("/api/v1/setup/restore", post(begin).delete(cancel))
        .route("/api/v1/setup/restore/{number}", put(piece))
        .route("/api/v1/setup/restore/finish", post(finish))
}

pub(crate) struct FullBackups {
    tickets: Mutex<HashMap<String, Ticket>>,
    one: Arc<Semaphore>,
    restore: tokio::sync::Mutex<Option<Job>>,
}

struct Ticket {
    password: String,
    until: Instant,
    ctx: IdentityContext,
}

impl FullBackups {
    /// Also removes what a restore left behind when the Hub was stopped in the middle of it.
    pub fn new(data_dir: &Path, scratch_dir: &Path) -> Self {
        for dir in [data_dir, scratch_dir] {
            for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if old.file_name().to_string_lossy().starts_with(UNFINISHED) {
                    let _ = std::fs::remove_dir_all(old.path()).or_else(|_| std::fs::remove_file(old.path()));
                }
            }
        }
        Self { tickets: Default::default(), one: Arc::new(Semaphore::new(1)), restore: Default::default() }
    }
}

/// `ERR:CODE: What to tell people.` becomes an answer, everything else is our own fault.
fn told(e: anyhow::Error) -> ApiErr {
    let text = e.to_string();
    match text.split_once(": ") {
        Some((code, sentence)) if code.starts_with("ERR:") => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": sentence, "code": code })),
        ),
        _ => err_500(format!("{e:#}")),
    }
}

// ---------- Creating ----------

#[derive(Deserialize)]
struct CreateRequest {
    password: String,
}

async fn create(State(state): State<Arc<HubState>>, headers: HeaderMap, body: Bytes) -> Result<Json<Value>, ApiErr> {
    let ctx = authorize(&state, &headers, &Method::POST, "/api/v1/backup", &body, None, true)?;
    let req: CreateRequest =
        serde_json::from_slice(&body).map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:BAD_REQUEST", e.to_string()))?;
    if req.password.chars().count() < MIN_PASSWORD_LEN {
        let why = format!("Use at least {MIN_PASSWORD_LEN} characters.");
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:BACKUP_PASSWORD_SHORT", why));
    }
    if !state.db.has_owner_user().map_err(err_500)? {
        return Err(api_err(StatusCode::CONFLICT, "ERR:NOT_SET_UP", "Finish the setup of this Hub first."));
    }
    let manifest = tokio::task::spawn_blocking({
        let state = state.clone();
        move || state.db.snapshot(&state.master_key)?.manifest(Settings::default())
    })
    .await
    .map_err(err_500)?
    .map_err(err_500)?;

    let (raw, hash) = generate_session_token();
    let mut tickets = state.full_backup.tickets.lock().unwrap();
    tickets.retain(|_, t| t.until > Instant::now());
    tickets.insert(hash, Ticket { password: req.password, until: Instant::now() + TICKET, ctx });
    Ok(Json(json!({ "url": format!("/api/v1/backup/{raw}"), "contents": contents(&manifest) })))
}

/// What people see about a backup.
fn contents(m: &Manifest) -> Value {
    json!({
        "created_at": m.created_at,
        "skein_version": m.skein_version,
        "people": m.people,
        "projects": m.projects,
        "messages": m.messages,
        "memories": m.memories,
        "files": m.files,
        "file_bytes": m.file_bytes,
        "waiting_notes": m.waiting_notes,
    })
}

/// The address is the permission: it is random, works once and only for a minute.
async fn download(State(state): State<Arc<HubState>>, UrlPath(ticket): UrlPath<String>) -> Result<Response, ApiErr> {
    let ticket = state.full_backup.tickets.lock().unwrap().remove(&sha256_hex(ticket.as_bytes()));
    let Some(ticket) = ticket.filter(|t| t.until > Instant::now()) else {
        return Err(api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", "This address works only once and for one minute. Start the backup again."));
    };
    // One that was just cancelled takes a moment to end.
    let Ok(Ok(one)) = timeout(Duration::from_secs(10), state.full_backup.one.clone().acquire_owned()).await else {
        return Err(api_err(StatusCode::CONFLICT, "ERR:BACKUP_RUNNING", "Another backup is being made right now."));
    };
    state.audit(&ticket.ctx, "hub", "http", "https", "backup.create", "global", b"", 0).await;
    let name = format!("skein-{}.skeinbackup", chrono::Local::now().format("%Y-%m-%d-%H%M"));
    let (tx, mut rx) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || write(&state, &ticket.password, one, tx));
    let pieces = futures::stream::poll_fn(move |cx| rx.poll_recv(cx));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(pieces),
    )
        .into_response())
}

fn write(state: &Arc<HubState>, password: &str, _one: OwnedSemaphorePermit, tx: mpsc::Sender<std::io::Result<Bytes>>) {
    let send = |piece: Vec<u8>| -> Result<()> {
        // The database keeps its old state for as long as this runs, so nobody may hold it up.
        Handle::current().block_on(timeout(STALLED, tx.send(Ok(piece.into()))))??;
        Ok(())
    };
    if let Err(e) = write_all(state, password, send) {
        warn!("a full backup was not finished: {e:#}");
        // Breaks the connection, so the browser does not show it as done.
        let _ = tx.try_send(Err(std::io::Error::other("the backup was not finished")));
    }
}

fn write_all(state: &Arc<HubState>, password: &str, mut send: impl FnMut(Vec<u8>) -> Result<()>) -> Result<()> {
    let snapshot: Snapshot = state.db.snapshot(&state.master_key)?;
    let (mut sealer, header) = Sealer::new(password)?;
    send(header)?;
    let email = crypto::load_email_settings(&state.data_dir);
    let settings = Settings {
        hub: SavedSettings::load(&state.data_dir),
        memory: crypto::load_persisted_memory_config(&state.data_dir),
        // Its password stays here. Without one it cannot send, except where none is needed.
        email: (!email.host.is_empty()).then_some(skein_core::types::EmailSettings {
            enabled: email.enabled && email.username.is_empty(),
            password_set: false,
            last_test: None,
            ..email
        }),
    };
    send(sealer.manifest(&snapshot.manifest(settings)?)?)?;
    let mut totals = Totals { rows: snapshot.rows(&mut sealer, &mut send)?, ..Default::default() };
    for file in snapshot.files()? {
        let place = Handle::current().block_on(state.transfers.place(file.stored_bytes));
        let _place = place.map_err(|(_, e)| anyhow::anyhow!("{}", e["error"]))?;
        let opened = std::fs::read(state.blob_path(&file.handle)).map_err(anyhow::Error::from).and_then(|mut buf| {
            let from = state.open_blob(&file.project, &mut buf)?;
            Ok((buf, from))
        });
        let (buf, from) = match opened {
            Ok(opened) => opened,
            Err(e) => {
                warn!("{} ({}) is not in the backup: {e:#}", file.filename, file.handle);
                totals.missing.push(file.filename);
                continue;
            }
        };
        let packed = &buf[from..];
        send(sealer.file(&file, packed.len())?)?;
        for piece in packed.chunks(DATA) {
            send(sealer.file_data(piece)?)?;
        }
        totals.files += 1;
    }
    send(sealer.end(&totals)?)
}

// ---------- Restoring ----------

/// A restore on its way. Dropping it takes everything away again.
struct Job {
    restore: Option<Restore>,
    next: u64,
    database: PathBuf,
    files: PathBuf,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.restore = None; // closes the database first
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", self.database.display()));
        }
        let _ = std::fs::remove_dir_all(&self.files);
    }
}

impl Job {
    fn new(state: &HubState, password: &str) -> Result<Self> {
        let id = uuid::Uuid::new_v4().simple();
        let database = state.data_dir.join(format!("{UNFINISHED}{id}.sqlite3"));
        // Next to the real files, because a rename only works on the same disk.
        let files = state.scratch_dir.join(format!("{UNFINISHED}{id}"));
        let mut job = Self { restore: None, next: 0, database, files };
        std::fs::create_dir_all(&job.files)?;
        let room = Room { max_file: state.transfers.max_file, all_files: *state.scratch_max_bytes.read().unwrap() };
        job.restore = Some(Restore::new(password, &job.database, &state.master_key, room)?);
        Ok(job)
    }

    fn feed(&mut self, part: &[u8]) -> Result<()> {
        let files = self.files.clone();
        let restore = self.restore.as_mut().context("this restore is over")?;
        restore.feed(part, |file: &ScratchObject, sealed| Ok(std::fs::write(files.join(name_of(file)), sealed)?))?;
        self.next += 1;
        Ok(())
    }

    fn progress(&self) -> Value {
        let restore = self.restore.as_ref();
        json!({
            "next": self.next,
            "complete": restore.is_some_and(Restore::is_complete),
            "contents": restore.and_then(Restore::manifest).map(contents),
        })
    }
}

fn name_of(file: &ScratchObject) -> String {
    format!("{}.zst", file.handle.trim_start_matches('#'))
}

fn only_into_an_empty_hub(state: &HubState) -> Result<(), ApiErr> {
    match state.db.is_untouched().map_err(err_500)? {
        true => Ok(()),
        false => Err(api_err(
            StatusCode::CONFLICT,
            "ERR:HUB_NOT_EMPTY",
            "This Hub already has something in it. A backup can only be restored into a new, empty Hub.",
        )),
    }
}

#[derive(Deserialize)]
struct BeginRequest {
    recovery_key_end: String,
    password: String,
}

async fn begin(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
    Json(req): Json<BeginRequest>,
) -> Result<Response, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    only_into_an_empty_hub(&state)?;
    let saved = state.auth.setup_session.read().unwrap().as_ref().and_then(|s| s.recovery_key.clone());
    let end: String = req.recovery_key_end.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_uppercase();
    if !saved.is_some_and(|key| constant_time_eq(end.as_bytes(), recovery_key_last6(&key).as_bytes())) {
        let why = "last 6 characters of recovery key did not match";
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:RECOVERY_KEY_MISMATCH", why));
    }
    let mut running = state.full_backup.restore.lock().await;
    *running = None; // starting again takes the first try away
    let job = tokio::task::spawn_blocking({
        let state = state.clone();
        move || Job::new(&state, &req.password)
    });
    *running = Some(job.await.map_err(err_500)?.map_err(told)?);
    let mut resp = Json(json!({ "piece_bytes": PIECE })).into_response();
    let caller = caller.map(|c| c.0).unwrap_or_default();
    if let Some(cookie) = extend_setup(&state, &headers, &caller, RESTORE_SECS) {
        resp.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(resp)
}

fn no_restore() -> ApiErr {
    api_err(StatusCode::CONFLICT, "ERR:RESTORE_GONE", "The Hub was restarted in the meantime. Start the restore again.")
}

async fn piece(
    State(state): State<Arc<HubState>>,
    UrlPath(number): UrlPath<u64>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    let part = to_bytes(body, PIECE).await.map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:UPLOAD_BROKEN", e.to_string()))?;
    // On its own, so it goes on when the connection breaks. The browser then sends the piece again.
    tokio::spawn(async move { take_piece(&state, number, part).await.map(Json) }).await.map_err(err_500)?
}

async fn take_piece(state: &HubState, number: u64, part: Bytes) -> Result<Value, ApiErr> {
    let mut running = state.full_backup.restore.lock().await;
    let mut job = running.take().ok_or_else(no_restore)?;
    if number != job.next {
        // The answer to the piece before got lost, and it came again.
        let answer = if number + 1 == job.next {
            Ok(job.progress())
        } else {
            Err(api_err(StatusCode::CONFLICT, "ERR:WRONG_PIECE", format!("expected piece {}", job.next)))
        };
        *running = Some(job);
        return answer;
    }
    // On an error the job is dropped, and with it everything that has arrived.
    let job = tokio::task::spawn_blocking(move || job.feed(&part).map(|()| job)).await.map_err(err_500)?.map_err(told)?;
    let progress = job.progress();
    *running = Some(job);
    Ok(progress)
}

async fn cancel(State(state): State<Arc<HubState>>, headers: HeaderMap) -> Result<StatusCode, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    *state.full_backup.restore.lock().await = None;
    Ok(StatusCode::NO_CONTENT)
}

async fn finish(
    State(state): State<Arc<HubState>>,
    headers: HeaderMap,
    caller: Option<Extension<CallerInfo>>,
) -> Result<Response, ApiErr> {
    require_valid_setup_cookie(&state, &headers)?;
    let caller = caller.map(|c| c.0).unwrap_or_default();
    // Also on its own: once the database is in place, the settings have to follow.
    tokio::spawn(finish_now(state, headers, caller)).await.map_err(err_500)?
}

async fn finish_now(state: Arc<HubState>, headers: HeaderMap, caller: CallerInfo) -> Result<Response, ApiErr> {
    let mut running = state.full_backup.restore.lock().await;
    only_into_an_empty_hub(&state)?;
    let job = running.take().ok_or_else(no_restore)?;
    let (backup_password, recovery_key) = {
        let session = state.auth.setup_session.read().unwrap();
        let keys = session.as_ref().and_then(|s| Some((s.backup_password.clone()?, s.recovery_key.clone()?)));
        keys.ok_or_else(|| api_err(StatusCode::UNAUTHORIZED, "ERR:SESSION_EXPIRED", "setup session expired"))?
    };
    let (manifest, totals) = tokio::task::spawn_blocking({
        let state = state.clone();
        move || put_in_place(&state, job, &backup_password, &recovery_key)
    })
    .await
    .map_err(err_500)?
    .map_err(told)?;

    use_settings(&state, &manifest.settings);
    state.memory_wake.notify_one();
    let owner = state.db.first_owner().and_then(|id| state.db.get_user_summary(&id)?.context("the owner is gone")).map_err(err_500)?;
    let more = json!({ "contents": contents(&manifest), "missing_files": totals.missing });
    setup_done(&state, &headers, caller, owner, "backup.restore", more).await
}

/// The files first, the database last: until it is there, the Hub is as empty as before.
fn put_in_place(state: &HubState, mut job: Job, backup_password: &str, recovery_key: &str) -> Result<(Manifest, Totals)> {
    let restore = job.restore.take().context("this restore is over")?;
    let (database, manifest, totals) = restore.finish(&hash_password(backup_password)?)?;
    let settings = &manifest.settings;
    SavedSettings::update(&state.data_dir, |s| *s = settings.hub.clone())?;
    if let Some(memory) = &settings.memory {
        crypto::save_persisted_memory_config(&state.data_dir, memory)?;
    }
    if let Some(email) = &settings.email {
        crypto::save_email_settings(&state.data_dir, email)?;
    }
    for file in std::fs::read_dir(&job.files)? {
        let file = file?;
        std::fs::rename(file.path(), state.scratch_dir.join(file.file_name()))?;
    }
    write_recovery_wrap(&state.data_dir, &state.master_key, recovery_key)?;
    state.db.replace_with(&database, &state.master_key)?;
    Ok((manifest, totals))
}

/// The same as after a restart, without one.
fn use_settings(state: &HubState, settings: &Settings) {
    let mut cfg = state.config.write().unwrap();
    if let Some(memory) = &settings.memory {
        cfg.memory = memory.clone();
    }
    if let Some(wire) = &settings.hub.wire {
        cfg.wire = wire.clone();
        state.breaker.set_limits(wire);
    }
    if let Some(hours) = settings.hub.conversation_idle_hours {
        cfg.hub.conversation_idle_hours = hours;
    }
    let set = |to: &RwLock<u64>, new: Option<u64>| {
        if let Some(new) = new {
            *to.write().unwrap() = new;
        }
    };
    set(&state.scratch_max_bytes, settings.hub.scratch_max_bytes);
    set(&state.scratch_ttl_secs, settings.hub.scratch_ttl_secs);
}
