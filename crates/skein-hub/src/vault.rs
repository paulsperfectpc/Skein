//! Per-project encryption at rest: seals on write, opens on read, and re-seals scratch files after
//! a key rotation.
//!
//! Sealed: board message text, memory prompts, summaries and observation narratives, and scratch
//! file contents. Not sealed: observation titles and facts (memory search needs them), tasks,
//! plans, skills, file names and wake prompts.

use anyhow::{Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use tracing::warn;

use skein_core::{
    crypto::{open_in_place, open_text, seal_in_place, seal_text, unwrap_dek, ENC_BLOB_HEAD, ENC_BLOB_MAGIC, ENC_TEXT_PREFIX},
    guardrails::preview_words,
    types::*,
};

use crate::server::HubState;

impl HubState {
    pub(crate) fn seal(&self, project: &str, text: &str) -> Result<String> {
        if text.starts_with(ENC_TEXT_PREFIX) {
            // Someone typed our marker. Stored as is, it could never be opened and would block rotation.
            return self.seal(project, &format!(" {text}"));
        }
        match self.db.get_project_dek_for_write(project, &self.master_key)? {
            Some(dek) => seal_text(&dek, text),
            None => Ok(text.to_string()),
        }
    }

    /// Opens sealed text in place. Text that cannot be opened stays sealed, so one damaged row
    /// does not fail a whole listing.
    pub(crate) fn open<'a>(&self, project: &str, texts: impl IntoIterator<Item = &'a mut String>) {
        let mut sealed = texts.into_iter().filter(|t| t.starts_with(ENC_TEXT_PREFIX)).peekable();
        if sealed.peek().is_none() {
            return;
        }
        let dek = match self.db.get_project_dek_for_read(project, &self.master_key) {
            Ok(Some(dek)) => dek,
            Ok(None) => return,
            Err(e) => return warn!("cannot load the encryption key of project {project}: {e:#}"),
        };
        for text in sealed {
            match open_text(&dek, text) {
                Ok(plain) => *text = plain,
                Err(e) => warn!("cannot decrypt a record in project {project}: {e:#}"),
            }
        }
    }

    /// Stores a board message and returns it readable. NATS gets the stored form, because
    /// JetStream writes to disk too.
    pub(crate) async fn store_message(
        &self,
        project: &str,
        text: &str,
        insert: impl FnOnce(&str) -> Result<(bool, Message)>,
    ) -> Result<(bool, Message)> {
        self.store_message_from(project, text, "", insert).await
    }

    /// `helper`: the kind of helper inside the agent that wrote it, as the call said. Only a mark for people.
    pub(crate) async fn store_message_from(
        &self,
        project: &str,
        text: &str,
        helper: &str,
        insert: impl FnOnce(&str) -> Result<(bool, Message)>,
    ) -> Result<(bool, Message)> {
        let (created, mut msg) = {
            let _no_rotation = self.dek_lock.read().unwrap();
            insert(&self.seal(project, text)?)?
        };
        // With which model an agent wrote it, as far as its program said. An app with a link is known by its kind.
        if created && msg.sender_type == "agent" {
            let app = skein_core::skills::build_agent_id(&skein_core::skills::canonical_runtime(&msg.sender), crate::mcp_http::OVER_HTTP);
            let said = [msg.sender_agent_id.as_deref(), Some(app.as_str())].into_iter().flatten().find_map(|id| crate::mcp_http::doing(project, id));
            let said = said.unwrap_or_default();
            let made = skein_core::types::Made { model: said.model, effort: said.effort, helper: skein_core::models::tidy_name(helper) };
            let made = Some(made).filter(|m| !m.is_empty());
            if let Some(made) = made {
                let _ = self.db.mark_message(msg.id, &made);
                msg.made = Some(made);
            }
        }
        if created {
            if let Some(nats) = &self.nats {
                let _ = nats.publish_board_msg(&msg).await;
            }
        }
        self.open(project, [&mut msg.text]);
        Ok((created, msg))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn messages_filtered(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        to: Option<&str>,
        audience: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let terms: Vec<String> = query
            .unwrap_or("")
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let fetch_limit = if terms.is_empty() { limit } else { 500 };
        let mut msgs = self
            .db
            .list_messages_filtered(project, sprint, after, to, audience, fetch_limit)?;
        self.open(project, msgs.iter_mut().map(|m| &mut m.text));
        if !terms.is_empty() {
            msgs.retain(|m| {
                let haystack = format!(
                    "{} {} {} {}",
                    m.text, m.sender, m.recipient, m.tag
                )
                .to_ascii_lowercase();
                terms.iter().all(|t| haystack.contains(t))
            });
            msgs.truncate(limit);
        }
        Ok(msgs)
    }

    pub(crate) fn messages(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        to: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        self.messages_filtered(project, sprint, after, to, None, None, limit)
    }

    /// Same shape as `SkeinDb::list_message_index`, but previews readable text.
    pub(crate) fn message_index(
        &self,
        project: &str,
        sprint: Option<&str>,
        after: i64,
        to: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MessageIndexItem>> {
        let msgs = self.messages(project, sprint, after, to, limit)?;
        Ok(msgs
            .into_iter()
            .map(|m| MessageIndexItem {
                id: m.id,
                sender: m.sender,
                recipient: m.recipient,
                tag: m.tag,
                task_id: m.task_id,
                preview: preview_words(&m.text, 10),
                est_tokens: m.tokens_actual,
                created_at: m.created_at,
                whose: String::new(),
            })
            .collect())
    }

    pub(crate) fn fetch_memory(
        &self,
        project: &str,
        req: &MemoryFetchRequest,
    ) -> Result<(Vec<Observation>, Vec<SessionSummary>, Vec<UserPrompt>)> {
        let mut found = self.db.fetch_memory_records_for_project(project, req)?;
        self.open(project, found.0.iter_mut().map(|o| &mut o.narrative));
        self.open(project, found.1.iter_mut().flat_map(summary_texts));
        self.open(project, found.2.iter_mut().map(|p| &mut p.prompt_text));
        Ok(found)
    }

    pub(crate) fn prompts(&self, project: &str, session: Option<&str>, limit: usize) -> Result<Vec<UserPrompt>> {
        let mut found = self.db.list_prompts(project, session, limit)?;
        self.open(project, found.iter_mut().map(|p| &mut p.prompt_text));
        Ok(found)
    }

    pub(crate) fn summaries(&self, project: &str, limit: usize) -> Result<Vec<SessionSummary>> {
        let mut found = self.db.list_summaries(project, limit)?;
        self.open(project, found.iter_mut().flat_map(summary_texts));
        Ok(found)
    }

    pub(crate) fn session_observations(&self, project: &str, session: &str) -> Result<Vec<Observation>> {
        let mut found = self.db.list_observations_for_session(session)?;
        found.retain(|o| o.project == project);
        self.open(project, found.iter_mut().map(|o| &mut o.narrative));
        Ok(found)
    }

    // ---------- Scratch files ----------

    pub(crate) fn blob_path(&self, handle: &str) -> PathBuf {
        self.scratch_dir.join(format!("{}.zst", handle.trim_start_matches('#')))
    }

    /// Seals a packed file where it lies. `buf` has `ENC_BLOB_HEAD` free bytes in front.
    pub(crate) fn seal_blob(&self, project: &str, buf: &mut Vec<u8>) -> Result<()> {
        // Always seal files on disk (Phase 2 Wave 3): use per-project DEK when configured,
        // otherwise seal with the domain-separated Hub file key derived from `master_key`.
        let key = match self.db.get_project_dek_for_write(project, &self.master_key)? {
            Some(dek) => dek,
            None => skein_core::crypto::derive_hub_file_key(&self.master_key),
        };
        seal_in_place(&key, buf)
    }

    /// Opens a stored file where it lies and says where its content starts.
    pub(crate) fn open_blob(&self, project: &str, buf: &mut Vec<u8>) -> Result<usize> {
        if !buf.starts_with(ENC_BLOB_MAGIC) {
            return Ok(0); // from before files were sealed
        }
        let hub_key = skein_core::crypto::derive_hub_file_key(&self.master_key);
        if let Some(current) = self.db.get_project_dek_for_read(project, &self.master_key)? {
            if open_in_place(&current, buf).is_ok() {
                return Ok(ENC_BLOB_HEAD);
            }
            if let Some(old) = self.previous_dek(project)? {
                if open_in_place(&old, buf).is_ok() {
                    return Ok(ENC_BLOB_HEAD);
                }
            }
        }
        open_in_place(&hub_key, buf)?;
        Ok(ENC_BLOB_HEAD)
    }

    /// The key from before a rotation. It exists only until every scratch file is re-sealed.
    fn previous_dek(&self, project: &str) -> Result<Option<[u8; 32]>> {
        self.db.previous_project_key(project)?.map(|wrapped| unwrap_dek(&self.master_key, &wrapped)).transpose()
    }

    /// Turns encryption on or off, or rotates the key. Blocking: rotation rewrites scratch files.
    pub(crate) fn configure_encryption(
        &self,
        project: &str,
        enabled: bool,
        rotate: bool,
    ) -> Result<ProjectEncryptionStatus> {
        let _no_writes = self.dek_lock.write().unwrap();
        self.reseal_scratch(project).context("finishing the previous key rotation")?;
        if rotate {
            if let Some(key) = self.db.get_project_key(project)?.filter(|k| !k.wrapped_dek_b64.is_empty()) {
                self.db.set_previous_project_key(project, Some(&key.wrapped_dek_b64))?;
            }
        }
        let out = self.db.configure_project_encryption(project, &self.master_key, enabled, rotate)?;
        self.reseal_scratch(project).context("re-sealing scratch files")?;
        Ok(out.status)
    }

    /// Moves every sealed scratch file of a project to its current key, then drops the old key.
    fn reseal_scratch(&self, project: &str) -> Result<()> {
        if self.previous_dek(project)?.is_none() {
            return Ok(());
        }
        let dek = self
            .db
            .get_project_dek_for_read(project, &self.master_key)?
            .with_context(|| format!("project {project} has no encryption key"))?;
        for obj in self.db.list_scratch(Some(project))? {
            let path = self.blob_path(&obj.handle);
            let mut data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if !data.starts_with(ENC_BLOB_MAGIC) || open_in_place(&dek, &mut data).is_ok() {
                continue;
            }
            self.open_blob(project, &mut data)?;
            seal_in_place(&dek, &mut data)?;
            replace_file(&path, &data)?;
        }
        self.db.set_previous_project_key(project, None)
    }

    /// Seals the files that version 2 stored readable. Runs before the Hub answers anybody, so no
    /// file is deleted or replaced meanwhile. A file that fails stays readable and is tried again next time.
    pub(crate) fn seal_old_files(&self) -> Result<usize> {
        let mut sealed = 0;
        for obj in self.db.list_scratch(None)? {
            match self.seal_old_file(&obj) {
                Ok(done) => sealed += usize::from(done),
                Err(e) => warn!("could not encrypt the stored file {}: {e:#}", obj.handle),
            }
        }
        Ok(sealed)
    }

    fn seal_old_file(&self, obj: &ScratchObject) -> Result<bool> {
        let path = self.blob_path(&obj.handle);
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        let mut head = Vec::with_capacity(ENC_BLOB_MAGIC.len());
        file.by_ref().take(ENC_BLOB_MAGIC.len() as u64).read_to_end(&mut head)?;
        if head == ENC_BLOB_MAGIC {
            return Ok(false);
        }
        let mut buf = vec![0; ENC_BLOB_HEAD];
        buf.extend_from_slice(&head);
        file.read_to_end(&mut buf)?;
        self.seal_blob(&obj.project, &mut buf)?;
        replace_file(&path, &buf)?;
        Ok(true)
    }
}

fn replace_file(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

pub(crate) fn summary_texts(s: &mut SessionSummary) -> [&mut String; 5] {
    [
        &mut s.request,
        &mut s.investigated,
        &mut s.learned,
        &mut s.completed,
        &mut s.next_steps,
    ]
}
