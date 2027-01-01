//! Shared files on their way in and out (`/api/v1/projects/{project}/scratch`).
//!
//! A file is packed while it arrives, encrypted where it lies and unpacked while it leaves. So it is in
//! memory once and in its packed form, and `Transfers` keeps several files from adding up.

use std::{
    collections::HashMap,
    future::Future,
    io::{Read, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use axum::{
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use futures::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use skein_core::{
    config::file_too_large,
    crypto::ENC_BLOB_HEAD,
    types::{IdentityContext, Origin, ScratchObject},
};
use tokio::{
    sync::{mpsc, Semaphore, SemaphorePermit},
    time::{timeout, timeout_at, Instant},
};

use crate::guest::{self, api_err, guest_name, is_guest, ApiErr};
use crate::server::{authorize_at, err_500, guest_scratch_room, Body as Checked, HubState};

/// How long a file waits for the ones before it. Cloudflare gives up on an answer after 100 seconds.
const WAIT: Duration = Duration::from_secs(60);
/// How long the other side may do nothing while it holds one of the places.
pub(crate) const STALLED: Duration = Duration::from_secs(60);
/// The slowest pace for a whole file, in bytes a second. Otherwise one byte a minute keeps a place for good.
const SLOWEST: u64 = 100_000;
const PIECE: usize = 64 * 1024;

/// Keeps the files that move at the same time from filling the memory. Large ones go one after the other.
/// The rest share a quarter of the limit, so a picture does not wait for somebody's build.
pub(crate) struct Transfers {
    pub max_file: u64,
    large: Semaphore,
    small: Semaphore,
}

const SHARES: u32 = 1024;

impl Transfers {
    pub fn new(max_file: u64) -> Self {
        Self { max_file, large: Semaphore::new(1), small: Semaphore::new(SHARES as usize) }
    }

    pub(crate) async fn place(&self, bytes: u64) -> Result<SemaphorePermit<'_>, ApiErr> {
        let small = self.max_file / 4;
        let place = if bytes > small {
            timeout(WAIT, self.large.acquire()).await
        } else {
            let shares = (bytes * u64::from(SHARES)).div_ceil(small).max(1);
            timeout(WAIT, self.small.acquire_many(shares as u32)).await
        };
        place.map_err(|_| busy())?.map_err(err_500)
    }
}

/// When a file of this size has to be through.
fn deadline(bytes: u64) -> Instant {
    Instant::now() + STALLED + Duration::from_secs(bytes / SLOWEST)
}

/// Waits for the other side, but not longer than it may do nothing and not past the deadline.
async fn in_time<T>(deadline: Instant, next: impl Future<Output = T>) -> Option<T> {
    let now = Instant::now();
    if now >= deadline {
        return None;
    }
    timeout_at(deadline.min(now + STALLED), next).await.ok()
}

fn busy() -> ApiErr {
    api_err(
        StatusCode::SERVICE_UNAVAILABLE,
        "ERR:FILES_BUSY",
        "Other large files are on their way right now. Try again in a minute.",
    )
}

fn too_large(bytes: Option<u64>, limit: u64) -> ApiErr {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({ "error": file_too_large(bytes, limit), "code": "ERR:FILE_TOO_LARGE", "max_file_bytes": limit })),
    )
}

/// A compressed file with room for the encryption header in front.
pub(crate) struct Packed {
    pub buf: Vec<u8>,
    pub sha256: String,
    pub raw_bytes: u64,
}

impl Packed {
    pub fn of(raw: &[u8]) -> Result<Self> {
        let mut packer = Packer::new(raw.len())?;
        packer.add(raw)?;
        packer.finish()
    }
}

struct Packer {
    zstd: zstd::stream::write::Encoder<'static, Vec<u8>>,
    sha: Sha256,
    raw_bytes: u64,
}

impl Packer {
    /// Reserves everything at once, because a growing buffer is in memory twice while it moves.
    fn new(expected: usize) -> Result<Self> {
        let mut buf = Vec::with_capacity(ENC_BLOB_HEAD + zstd::zstd_safe::compress_bound(expected) + 1024);
        buf.resize(ENC_BLOB_HEAD, 0);
        Ok(Self { zstd: zstd::stream::write::Encoder::new(buf, 3)?, sha: Sha256::new(), raw_bytes: 0 })
    }

    fn add(&mut self, piece: &[u8]) -> Result<()> {
        self.raw_bytes += piece.len() as u64;
        self.sha.update(piece);
        Ok(self.zstd.write_all(piece)?)
    }

    fn finish(self) -> Result<Packed> {
        Ok(Packed { buf: self.zstd.finish()?, sha256: hex::encode(self.sha.finalize()), raw_bytes: self.raw_bytes })
    }
}

/// Notes who sent a file and from where. The computer and the person come from the key the call came with, never
/// from what the call says. What it says only names the agent, and its helper.
///
/// A person in the browser is not noted: the file has their name already. When they add a file that an agent sent
/// before (the same content has the same handle), the file is theirs from then on, and what was noted about the
/// agent goes: the page shows who put it there last.
pub(crate) fn note_sender(state: &HubState, ctx: &IdentityContext, file: &ScratchObject, agent: &str, agent_id: Option<&str>, helper: &str) {
    if ctx.device_fp.starts_with("web:") {
        let _ = state.db.clear_file_origin(&file.handle);
        return;
    }
    let (computer, person) = state.db.computer_and_person(&ctx.device_fp).ok().flatten().unwrap_or_default();
    let app = skein_core::skills::build_agent_id(&skein_core::skills::canonical_runtime(agent), crate::mcp_http::OVER_HTTP);
    let model = [agent_id, Some(app.as_str())].into_iter().flatten().find_map(|id| crate::mcp_http::doing(&file.project, id)).map(|d| d.model).unwrap_or_default();
    let mut from = Origin {
        agent: agent.to_string(),
        // Without a computer it is an app that is connected with a link.
        how: if computer.is_empty() { "saved" } else { "" }.to_string(),
        computer,
        person,
        helper: skein_core::models::tidy_name(helper),
    };
    // Who came with a link has no account. The Hub wrote the name of the link behind the name of the agent. Only for a
    // link: a computer can put the same words into its name, and that must not make it somebody else's.
    if guest::is_link_guest(ctx) {
        if let Some((agent, link)) = from.agent.strip_suffix(')').and_then(|a| a.rsplit_once(" (guest:")) {
            (from.agent, from.person) = (agent.to_string(), link.to_string());
        }
    }
    let _ = state.db.set_file_origin(&file.handle, &file.project, &from, &model);
}

#[derive(Clone, Default, Deserialize)]
pub(crate) struct UploadQuery {
    pub filename: Option<String>,
    pub task_id: Option<String>,
    pub uploader: Option<String>,
    /// The agent that sends it, as it is known in the list of agents. Only to look up its model.
    pub agent_id: Option<String>,
    /// The kind of helper inside the agent that sends it.
    pub helper: Option<String>,
    pub ttl_secs: Option<u64>,
    pub pin: Option<bool>,
}

/// Packs a file while it arrives.
async fn receive<E: std::fmt::Display>(
    mut pieces: impl Stream<Item = Result<Bytes, E>> + Unpin,
    expected: u64,
    limit: u64,
) -> Result<Packed, ApiErr> {
    let deadline = deadline(expected);
    let mut packer = Packer::new(expected as usize).map_err(err_500)?;
    while let Some(piece) = in_time(deadline, pieces.next()).await.ok_or_else(|| {
        let why = "The upload stopped halfway or was too slow. Try again.";
        api_err(StatusCode::REQUEST_TIMEOUT, "ERR:UPLOAD_STALLED", why)
    })? {
        let piece = piece.map_err(|e| api_err(StatusCode::BAD_REQUEST, "ERR:UPLOAD_BROKEN", e.to_string()))?;
        if packer.raw_bytes + piece.len() as u64 > limit {
            return Err(too_large(None, limit));
        }
        packer.add(&piece).map_err(err_500)?;
    }
    packer.finish().map_err(err_500)
}

/// Unpacks a file while it leaves. Stops when the reader is gone or too slow.
async fn hand_out(mut file: impl Read, bytes: u64, tx: mpsc::Sender<std::io::Result<Bytes>>) {
    let deadline = deadline(bytes);
    loop {
        let mut piece = vec![0; PIECE];
        let piece = match file.read(&mut piece) {
            Ok(0) => return,
            Ok(n) => {
                piece.truncate(n);
                Ok(Bytes::from(piece))
            }
            Err(e) => Err(e),
        };
        let broken = piece.is_err();
        if !matches!(in_time(deadline, tx.send(piece)).await, Some(Ok(()))) || broken {
            return;
        }
    }
}

pub(crate) async fn upload(
    State(state): State<Arc<HubState>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let path = format!("/api/v1/projects/{project}/scratch");
    let arrived = Utc::now().timestamp();
    let check = |body| authorize_at(&state, &headers, &Method::POST, &path, body, Some(&project), false, arrived);
    let room = |ctx: &_, bytes| match is_guest(ctx) {
        true => guest_scratch_room(&state, bytes).map_err(|m| api_err(StatusCode::INSUFFICIENT_STORAGE, "ERR:SCRATCH_FULL", m)),
        false => Ok(()),
    };

    // Who is asking and how much it is comes first. Until then nothing of the body is read.
    let ctx = check(Checked::NotYet)?;
    let limit = state.transfers.max_file;
    let announced = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if announced.is_some_and(|b| b > limit) {
        return Err(too_large(announced, limit));
    }
    room(&ctx, announced.unwrap_or(0))?;

    let expected = announced.unwrap_or(limit);
    let _place = state.transfers.place(expected).await?;
    let packed = receive(body.into_data_stream(), expected, limit).await?;

    let ctx = check(Checked::Hashed(&packed.sha256))?;
    if packed.raw_bytes == 0 {
        return Err(api_err(StatusCode::BAD_REQUEST, "ERR:EMPTY_BODY", "This file is empty."));
    }
    room(&ctx, packed.raw_bytes)?;

    let filename = q.filename.unwrap_or_else(|| "artifact.bin".to_string());
    let uploader = guest_name(&ctx, &q.uploader.unwrap_or_else(|| ctx.user_id.clone()));
    let (ttl_secs, pin) = if is_guest(&ctx) { (None, false) } else { (q.ttl_secs, q.pin.unwrap_or(false)) };
    let (hash, bytes) = (packed.sha256.clone(), packed.raw_bytes);
    let obj = {
        let (state, project, uploader) = (state.clone(), project.clone(), uploader.clone());
        tokio::task::spawn_blocking(move || {
            state.keep(&project, &filename, packed, q.task_id, &uploader, "file", ttl_secs, pin)
        })
        .await
        .map_err(err_500)?
        .map_err(|e| match e.to_string() {
            m if m.contains("ERR:STORAGE_FULL") => api_err(StatusCode::INSUFFICIENT_STORAGE, "ERR:STORAGE_FULL", m),
            m if m.contains("ERR:PROJECT_DELETED") => api_err(StatusCode::GONE, "ERR:PROJECT_DELETED", m),
            _ => err_500(e),
        })?
    };
    note_sender(&state, &ctx, &obj, &uploader, q.agent_id.as_deref(), q.helper.as_deref().unwrap_or_default());
    state.announce(&obj).await;
    state.audit_hash(&ctx, &uploader, "http", "nats", "scratch.put", &project, &hash, bytes, 0).await;
    Ok((StatusCode::CREATED, Json(json!({ "object": obj, "handle": obj.handle }))))
}

/// Reads and decrypts a stored file. What comes back is still packed, and unpacks as it is read.
async fn open(state: &Arc<HubState>, obj: &ScratchObject) -> Result<impl Read + Send + 'static> {
    let (state, project, path) = (state.clone(), obj.project.clone(), state.blob_path(&obj.handle));
    tokio::task::spawn_blocking(move || {
        let mut buf = std::fs::read(path)?;
        let from = state.open_blob(&project, &mut buf)?;
        let mut packed = std::io::Cursor::new(buf);
        packed.set_position(from as u64);
        Ok(zstd::stream::read::Decoder::with_buffer(packed)?)
    })
    .await?
}

/// The first `max` bytes of a file, for a tool that answers with text.
pub(crate) async fn start_of(state: &Arc<HubState>, obj: &ScratchObject, max: u64) -> Result<Vec<u8>> {
    let _place = state.transfers.place(obj.stored_bytes).await.map_err(|(_, e)| anyhow::anyhow!("{}", e["error"]))?;
    let mut start = Vec::new();
    open(state, obj).await?.take(max).read_to_end(&mut start)?;
    Ok(start)
}

pub(crate) async fn download(
    State(state): State<Arc<HubState>>,
    Path((project, handle)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    let path = format!("/api/v1/projects/{project}/scratch/{handle}");
    let now = Utc::now().timestamp();
    authorize_at(&state, &headers, &Method::GET, &path, Checked::Read(b""), Some(&project), false, now)?;
    let obj = state.db.get_scratch_meta_for_project(&project, &handle).map_err(err_500)?.ok_or_else(|| {
        api_err(StatusCode::NOT_FOUND, "ERR:NOT_FOUND", format!("scratch handle {handle} not found"))
    })?;

    let (tx, rx) = mpsc::channel::<std::io::Result<Bytes>>(2);
    let (ready, opened) = tokio::sync::oneshot::channel();
    let stored = obj.clone();
    // Holds its place until the last piece is on its way, also when the reader is slow.
    tokio::spawn(async move {
        let _place = match state.transfers.place(stored.stored_bytes).await {
            Ok(place) => place,
            Err(e) => return drop(ready.send(Err(e))),
        };
        let file = match open(&state, &stored).await {
            Ok(file) => file,
            Err(e) => return drop(ready.send(Err(err_500(e)))),
        };
        if ready.send(Ok(())).is_ok() {
            hand_out(file, stored.raw_bytes, tx).await;
        }
    });
    opened.await.map_err(err_500)??;

    let pieces = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|p| (p, rx)) });
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, obj.raw_bytes.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", obj.filename.replace('"', ""))),
            (header::HeaderName::from_static("x-skein-sha256"), obj.sha256),
        ],
        Body::from_stream(pieces),
    )
        .into_response())
}

// ---------- Links for apps that have no program of their own ----------

/// How long a link works.
pub(crate) const LINK_SECS: u64 = 900;
const MOST_LINKS: usize = 2000;

/// An app that is connected with only a link cannot put a picture into a tool call. It gets an address for one file,
/// and that address stands for the key of the app.
#[derive(Clone)]
pub(crate) struct FileLink {
    project: String,
    what: LinkFor,
    /// What the app signed in with. It is checked again when the link is used, so a key that ends also ends its links.
    headers: HeaderMap,
    /// The invited person behind the app.
    person: Option<String>,
    until: Instant,
}

#[derive(Clone)]
pub(crate) enum LinkFor {
    Fetch(String),
    Send(UploadQuery),
}

/// shortcut: only in memory, so a restart of the Hub ends the links. Store them when they have to last longer.
pub(crate) type FileLinks = Mutex<HashMap<String, FileLink>>;

pub(crate) fn make_link(state: &HubState, headers: &HeaderMap, project: &str, person: Option<String>, what: LinkFor) -> Result<String> {
    let mut links = state.file_links.lock().unwrap();
    let now = Instant::now();
    links.retain(|_, l| l.until > now);
    anyhow::ensure!(links.len() < MOST_LINKS, "too many file links are open, try again in a few minutes");
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let until = now + Duration::from_secs(LINK_SECS);
    links.insert(token.clone(), FileLink { project: project.to_string(), what, headers: headers.clone(), person, until });
    Ok(format!("{}/api/v1/file-links/{token}", guest::caller_base(headers, state)))
}

/// The link behind an address, if it still works and its person may still share files.
fn link(state: &HubState, token: &str) -> Result<FileLink, ApiErr> {
    let found = state.file_links.lock().unwrap().get(token).filter(|l| l.until > Instant::now()).cloned();
    found
        .filter(|l| l.person.as_deref().is_none_or(|who| guest::person(state, &l.project, who).is_some_and(|p| p.scopes.can_use_scratch)))
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "ERR:LINK_ENDED", "This link does not work any more. Ask for a new one."))
}

pub(crate) async fn fetch_by_link(state: State<Arc<HubState>>, Path(token): Path<String>) -> Result<Response, ApiErr> {
    let l = link(&state, &token)?;
    let LinkFor::Fetch(handle) = l.what else {
        return Err(api_err(StatusCode::METHOD_NOT_ALLOWED, "ERR:LINK_IS_FOR_SENDING", "This link is for sending a file: curl -T <file> <link>"));
    };
    download(state, Path((l.project, handle)), l.headers).await
}

pub(crate) async fn send_by_link(
    state: State<Arc<HubState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiErr> {
    let mut l = link(&state, &token)?;
    let LinkFor::Send(file) = l.what else {
        return Err(api_err(StatusCode::METHOD_NOT_ALLOWED, "ERR:LINK_IS_FOR_FETCHING", "This link is for fetching a file."));
    };
    l.headers.remove(header::CONTENT_LENGTH);
    if let Some(bytes) = headers.get(header::CONTENT_LENGTH) {
        l.headers.insert(header::CONTENT_LENGTH, bytes.clone());
    }
    let sent = upload(state.clone(), Path(l.project), l.headers, Query(file), body).await?;
    state.file_links.lock().unwrap().remove(&token); // for one file
    Ok(sent)
}

/// What a file is to an app that can only read text and look at pictures.
pub(crate) enum Seen {
    Text,
    Picture(&'static str),
    Other,
}

/// Looks at the first bytes, because a name can say anything.
pub(crate) fn seen(start: &[u8]) -> Seen {
    match start {
        [0x89, b'P', b'N', b'G', ..] => Seen::Picture("image/png"),
        [0xff, 0xd8, 0xff, ..] => Seen::Picture("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Seen::Picture("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Seen::Picture("image/webp"),
        _ if start.contains(&0) => Seen::Other,
        // Cut in the middle of a letter is still text.
        _ if std::str::from_utf8(start).is_err_and(|e| e.error_len().is_some()) => Seen::Other,
        _ => Seen::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    /// The clock is paused, so it jumps ahead whenever everybody only waits.
    #[tokio::test(start_paused = true)]
    async fn a_place_for_a_large_file_is_not_held_forever() {
        const SIZE: u64 = 10_000_000; // may take 60 + 100 seconds
        let every = |secs: u64, bytes: usize, count: usize| {
            Box::pin(futures::stream::iter(0..count).then(move |_| async move {
                tokio::time::sleep(Duration::from_secs(secs)).await;
                Ok::<_, Infallible>(Bytes::from(vec![7; bytes]))
            }))
        };

        // One byte every 50 seconds is never quiet for long, and still too slow.
        let began = Instant::now();
        let (status, _) = receive(every(50, 1, 10_000), SIZE, SIZE).await.err().expect("too slow");
        assert_eq!((status, began.elapsed().as_secs()), (StatusCode::REQUEST_TIMEOUT, 160));
        // Slow but steady is fine, and so is a short break.
        assert_eq!(receive(every(15, 1_000_000, 10), SIZE, SIZE).await.ok().unwrap().raw_bytes, SIZE);
        let began = Instant::now();
        assert!(receive(every(61, 1_000_000, 10), SIZE, SIZE).await.is_err());
        assert_eq!(began.elapsed().as_secs(), 60);

        // The same for somebody who reads one piece every 50 seconds.
        let (tx, mut rx) = mpsc::channel(2);
        let began = Instant::now();
        let sender = tokio::spawn(async move {
            hand_out(std::io::repeat(7).take(SIZE), SIZE, tx).await;
            began.elapsed().as_secs()
        });
        while !sender.is_finished() {
            tokio::time::sleep(Duration::from_secs(50)).await;
            let _ = rx.try_recv();
        }
        assert_eq!(sender.await.unwrap(), 160);
        // A reader who keeps going gets all of it.
        let (tx, mut rx) = mpsc::channel(2);
        tokio::spawn(hand_out(std::io::repeat(7).take(SIZE), SIZE, tx));
        let mut got = 0;
        while let Some(piece) = rx.recv().await {
            got += piece.unwrap().len() as u64;
        }
        assert_eq!(got, SIZE);
    }
}
