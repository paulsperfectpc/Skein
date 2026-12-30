//! Settings of the Hub and its sealed secrets, in the database.
//!
//! They used to be files next to it. In the database they are part of every copy of it, so a Hub that
//! starts on an empty disk with its database has them again. Secrets are sealed with the main key.

use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::{
    config::{MemoryConfig, SavedSettings},
    crypto::{open_text, seal_text, ENC_TEXT_PREFIX},
    db::SkeinDb,
    types::{AccessPolicy, EmailSettings},
};

pub(crate) const TABLE: &str = "CREATE TABLE IF NOT EXISTS hub_settings (name TEXT PRIMARY KEY, value TEXT NOT NULL);";

const HUB: &str = "hub";
const MEMORY: &str = "memory";
const MODEL_KEYS: &str = "model_keys";
const ACCESS: &str = "access";
const CLOUDFLARE_TOKEN: &str = "cloudflare_token";
const EMAIL: &str = "email";
const EMAIL_PASSWORD: &str = "email_password";
const GITHUB_TOKEN: &str = "github_token/";
const PREVIOUS_KEY: &str = "previous_key/";
/// Set once the files of an older Skein have been read. They stay where they are, so that going back to
/// that version is possible, but nobody looks at them again.
const FILES_READ: &str = "files_read";

fn trimmed(text: String) -> Option<String> {
    Some(text.trim().to_string()).filter(|t| !t.is_empty())
}

impl SkeinDb {
    fn setting<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let conn = self.conn.lock().unwrap();
        let sql = "SELECT value FROM hub_settings WHERE name = ?1";
        let value: String = conn.query_row(sql, [name], |r| r.get(0)).optional().ok()??;
        serde_json::from_str(&value).ok()
    }

    fn set_setting<T: Serialize>(&self, name: &str, value: Option<&T>) -> Result<()> {
        let value = value.map(serde_json::to_string).transpose()?;
        let conn = self.conn.lock().unwrap();
        match value {
            Some(value) => conn.execute("INSERT OR REPLACE INTO hub_settings (name, value) VALUES (?1, ?2)", params![name, value])?,
            None => conn.execute("DELETE FROM hub_settings WHERE name = ?1", [name])?,
        };
        Ok(())
    }

    fn secret(&self, name: &str, master: &[u8; 32]) -> Option<String> {
        trimmed(open_text(master, &self.setting::<String>(name)?).ok()?)
    }

    fn set_secret(&self, name: &str, master: &[u8; 32], raw: &str) -> Result<()> {
        let sealed = (!raw.trim().is_empty()).then(|| seal_text(master, raw.trim())).transpose()?;
        self.set_setting(name, sealed.as_ref())
    }

    // ---------- Settings ----------

    pub fn saved_settings(&self) -> SavedSettings {
        self.setting(HUB).unwrap_or_default()
    }

    /// Changes some of them and keeps the rest.
    pub fn update_saved_settings(&self, change: impl FnOnce(&mut SavedSettings)) -> Result<()> {
        let mut saved = self.saved_settings();
        change(&mut saved);
        self.set_setting(HUB, Some(&saved))
    }

    /// Without `api_key_env`: which variable holds a key is for the config file of this machine to say. Settings can
    /// come from the backup of another Hub.
    pub fn memory_config(&self) -> Option<MemoryConfig> {
        self.setting::<MemoryConfig>(MEMORY).map(|cfg| MemoryConfig { api_key_env: None, ..cfg })
    }

    pub fn save_memory_config(&self, cfg: &MemoryConfig) -> Result<()> {
        self.set_setting(MEMORY, Some(&MemoryConfig { api_key_env: None, ..cfg.clone() }))
    }

    /// The access rules. The public address can also come from `SKEIN_PUBLIC_URL`.
    pub fn access_policy(&self) -> AccessPolicy {
        let mut policy: AccessPolicy = self.setting(ACCESS).unwrap_or_default();
        if policy.public_url.trim().is_empty() {
            if let Ok(url) = std::env::var("SKEIN_PUBLIC_URL") {
                policy.public_url = url.trim().trim_end_matches('/').to_string();
            }
        }
        policy
    }

    pub fn save_access_policy(&self, policy: &AccessPolicy) -> Result<()> {
        self.set_setting(ACCESS, Some(policy))
    }

    pub fn email_settings(&self) -> EmailSettings {
        self.setting(EMAIL).unwrap_or_default()
    }

    pub fn save_email_settings(&self, cfg: &EmailSettings) -> Result<()> {
        self.set_setting(EMAIL, Some(cfg))
    }

    // ---------- Sealed secrets ----------

    /// The key for an AI provider that somebody entered in Settings.
    pub fn model_key(&self, master: &[u8; 32], provider: &str) -> Option<String> {
        let keys: BTreeMap<String, String> = self.setting(MODEL_KEYS)?;
        trimmed(open_text(master, keys.get(&provider.trim().to_ascii_lowercase())?).ok()?)
    }

    /// An empty key removes the saved one.
    pub fn save_model_key(&self, master: &[u8; 32], provider: &str, raw: &str) -> Result<()> {
        let mut keys: BTreeMap<String, String> = self.setting(MODEL_KEYS).unwrap_or_default();
        let provider = provider.trim().to_ascii_lowercase();
        match raw.trim() {
            "" => keys.remove(&provider),
            key => keys.insert(provider, seal_text(master, key)?),
        };
        self.set_setting(MODEL_KEYS, Some(&keys))
    }

    /// The key that is used: the one from Settings, or one from the environment.
    pub fn effective_model_key(&self, master: &[u8; 32], cfg: &MemoryConfig) -> Option<String> {
        let provider = cfg.provider.trim().to_ascii_lowercase();
        self.model_key(master, &provider).or_else(|| {
            let usual = match provider.as_str() {
                "gemini" => Some("GEMINI_API_KEY"),
                "openrouter" => Some("OPENROUTER_API_KEY"),
                "anthropic" => Some("ANTHROPIC_API_KEY"),
                "opencode" => Some("OPENCODE_API_KEY"),
                "openai" => Some("OPENAI_API_KEY"),
                // Any other address must not get the key of OpenAI.
                _ => None,
            };
            trimmed(std::env::var(cfg.api_key_env.as_deref().or(usual)?).ok()?)
        })
    }

    pub fn cloudflare_token(&self, master: &[u8; 32]) -> Option<String> {
        self.secret(CLOUDFLARE_TOKEN, master)
    }

    pub fn save_cloudflare_token(&self, master: &[u8; 32], raw: &str) -> Result<()> {
        self.set_secret(CLOUDFLARE_TOKEN, master, raw)
    }

    pub fn email_password(&self, master: &[u8; 32]) -> Option<String> {
        open_text(master, &self.setting::<String>(EMAIL_PASSWORD)?).ok().filter(|p| !p.is_empty())
    }

    /// Saved exactly as typed. A password may begin or end with a space.
    pub fn save_email_password(&self, master: &[u8; 32], raw: &str) -> Result<()> {
        let sealed = (!raw.is_empty()).then(|| seal_text(master, raw)).transpose()?;
        self.set_setting(EMAIL_PASSWORD, sealed.as_ref())
    }

    pub fn github_token(&self, master: &[u8; 32], project: &str) -> Option<String> {
        self.secret(&format!("{GITHUB_TOKEN}{project}"), master)
    }

    pub fn save_github_token(&self, master: &[u8; 32], project: &str, raw: &str) -> Result<()> {
        self.set_secret(&format!("{GITHUB_TOKEN}{project}"), master, raw)
    }

    /// The key a project had before it was changed, wrapped by the main key. It is there until every file is
    /// sealed with the new one, so a Hub that stops halfway can go on.
    pub fn previous_project_key(&self, project: &str) -> Result<Option<String>> {
        // Not `setting`: an error must not look like "there is none", or the next change would overwrite it.
        let conn = self.conn.lock().unwrap();
        let sql = "SELECT value FROM hub_settings WHERE name = ?1";
        let value: Option<String> = conn.query_row(sql, [format!("{PREVIOUS_KEY}{project}")], |r| r.get(0)).optional()?;
        Ok(value.map(|v| serde_json::from_str(&v)).transpose()?)
    }

    pub fn set_previous_project_key(&self, project: &str, wrapped: Option<&str>) -> Result<()> {
        self.set_setting(&format!("{PREVIOUS_KEY}{project}"), wrapped.map(str::to_string).as_ref())
    }

    // ---------- From an older Skein ----------

    /// For a database that has nothing to do with the files next to it.
    pub(crate) fn ignore_settings_files(&self) -> Result<()> {
        self.set_setting(FILES_READ, Some(&true))
    }

    /// Reads the files in which an older Skein kept these settings. Once, and all of them or none.
    pub fn read_settings_files(&self, data_dir: &Path, master: &[u8; 32]) -> Result<()> {
        if self.setting::<bool>(FILES_READ).is_some() {
            return Ok(());
        }
        let text = |path: &Path| std::fs::read_to_string(path).ok();
        let json = |name: &str| serde_json::from_str::<Value>(&text(&data_dir.join(name))?).ok();
        let mut found: Vec<(String, Value)> = Vec::new();
        for (file, name) in [("hub_settings.json", HUB), ("memory_config.json", MEMORY), ("byom_keys.json", MODEL_KEYS), ("access_policy.json", ACCESS), ("email_config.json", EMAIL)] {
            found.extend(json(file).map(|value| (name.to_string(), value)));
        }
        for (file, field, name) in [("cf_vault.json", "api_token_enc", CLOUDFLARE_TOKEN), ("email_vault.json", "password_enc", EMAIL_PASSWORD)] {
            found.extend(json(file).and_then(|v| v.get(field).cloned()).map(|sealed| (name.to_string(), sealed)));
        }
        for project in std::fs::read_dir(data_dir.join("projects")).into_iter().flatten().flatten() {
            let name = project.file_name().to_string_lossy().into_owned();
            let path = project.path().join(".github_token");
            if let Some(token) = text(&path).and_then(trimmed) {
                let sealed = if token.starts_with(ENC_TEXT_PREFIX) {
                    token
                } else {
                    // A very old Hub kept it readable, and the file stays.
                    let sealed = seal_text(master, &token)?;
                    let _ = std::fs::write(&path, &sealed);
                    sealed
                };
                found.push((format!("{GITHUB_TOKEN}{name}"), sealed.into()));
            }
            if let Some(key) = text(&project.path().join("dek.previous")) {
                found.push((format!("{PREVIOUS_KEY}{name}"), key.into()));
            }
        }
        found.push((FILES_READ.to_string(), true.into()));

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (name, value) in found {
            tx.execute("INSERT OR IGNORE INTO hub_settings (name, value) VALUES (?1, ?2)", params![name, value.to_string()])?;
        }
        Ok(tx.commit()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    const MASTER: [u8; 32] = [7; 32];

    #[test]
    fn secrets_are_sealed_and_an_empty_one_is_removed() {
        let db = SkeinDb::open_in_memory().unwrap();
        db.save_model_key(&MASTER, "Gemini ", " g-key ").unwrap();
        db.save_model_key(&MASTER, "openai", "o-key").unwrap();
        db.save_cloudflare_token(&MASTER, "cf-token").unwrap();
        db.save_email_password(&MASTER, " with spaces ").unwrap();
        db.save_github_token(&MASTER, "ferry", "gh-token").unwrap();
        let all: String = db.conn.lock().unwrap().query_row("SELECT group_concat(value) FROM hub_settings", [], |r| r.get(0)).unwrap();
        for secret in ["g-key", "o-key", "cf-token", "with spaces", "gh-token"] {
            assert!(!all.contains(secret), "{secret} is readable");
        }
        assert_eq!(db.model_key(&MASTER, "gemini").as_deref(), Some("g-key"));
        assert_eq!(db.email_password(&MASTER).as_deref(), Some(" with spaces "));
        assert_eq!(db.github_token(&MASTER, "ferry").as_deref(), Some("gh-token"));
        assert_eq!(db.github_token(&MASTER, "other"), None);
        assert_eq!(db.cloudflare_token(&[8; 32]), None, "another main key opens nothing");

        db.save_model_key(&MASTER, "gemini", "").unwrap();
        db.save_cloudflare_token(&MASTER, " ").unwrap();
        assert_eq!((db.model_key(&MASTER, "gemini"), db.cloudflare_token(&MASTER)), (None, None));
        assert_eq!(db.model_key(&MASTER, "openai").as_deref(), Some("o-key"));
    }

    #[test]
    fn the_files_of_an_older_hub_are_read_once() {
        let dir = TestDir::new("settings");
        std::fs::create_dir_all(dir.join("projects/ferry")).unwrap();
        let sealed = |text: &str| seal_text(&MASTER, text).unwrap();
        // Written the way 2.1.0 did.
        for (name, content) in [
            ("hub_settings.json", r#"{"conversation_idle_hours": 5, "scratch_max_bytes": 7}"#.to_string()),
            ("memory_config.json", serde_json::to_string_pretty(&MemoryConfig { model: "mine".into(), ..Default::default() }).unwrap()),
            ("byom_keys.json", format!(r#"{{"openai": "{}"}}"#, sealed("o-key"))),
            ("access_policy.json", serde_json::to_string(&AccessPolicy { access_mode: "paused".into(), ..Default::default() }).unwrap()),
            ("cf_vault.json", format!(r#"{{"api_token_enc": "{}"}}"#, sealed("cf-token"))),
            ("email_config.json", serde_json::to_string(&EmailSettings { host: "mail.example.com".into(), ..Default::default() }).unwrap()),
            ("email_vault.json", format!(r#"{{"password_enc": "{}"}}"#, sealed("mail-password"))),
            ("projects/ferry/.github_token", "readable-token\n".to_string()),
            ("projects/ferry/dek.previous", "wrapped".to_string()),
        ] {
            std::fs::write(dir.join(name), content).unwrap();
        }
        let db = SkeinDb::open_in_memory().unwrap();
        db.read_settings_files(&dir, &MASTER).unwrap();
        assert_eq!((db.saved_settings().conversation_idle_hours, db.saved_settings().scratch_max_bytes), (Some(5), Some(7)));
        assert_eq!(db.memory_config().unwrap().model, "mine");
        assert_eq!(db.access_policy().access_mode, "paused");
        assert_eq!(db.email_settings().host, "mail.example.com");
        assert_eq!(db.model_key(&MASTER, "openai").as_deref(), Some("o-key"));
        assert_eq!(db.cloudflare_token(&MASTER).as_deref(), Some("cf-token"));
        assert_eq!(db.email_password(&MASTER).as_deref(), Some("mail-password"));
        assert_eq!(db.github_token(&MASTER, "ferry").as_deref(), Some("readable-token"));
        assert_eq!(db.previous_project_key("ferry").unwrap().as_deref(), Some("wrapped"));
        let file = std::fs::read_to_string(dir.join("projects/ferry/.github_token")).unwrap();
        assert_eq!((file.contains("readable"), open_text(&MASTER, &file).unwrap().as_str()), (false, "readable-token"));

        // Removed means removed, although the file is still there.
        db.save_model_key(&MASTER, "openai", "").unwrap();
        db.set_previous_project_key("ferry", None).unwrap();
        db.read_settings_files(&dir, &MASTER).unwrap();
        assert_eq!((db.model_key(&MASTER, "openai"), db.previous_project_key("ferry").unwrap()), (None, None));
        db.conn.lock().unwrap().execute("DROP TABLE hub_settings", []).unwrap();
        assert!(db.previous_project_key("ferry").is_err(), "an error is not the same as no key");
    }
}
