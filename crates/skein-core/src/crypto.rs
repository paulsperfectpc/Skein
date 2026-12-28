//! Pure-Rust AES-256-GCM Per-Project Envelope Encryption (`ENC:v1:`),
//! Encrypted In-App BYOM API Key Vault, Persisted BYOM Config, and Guest Invite Token Generation.

use aes_gcm::{
    aead::{Aead, AeadInPlace, KeyInit},
    Aes256Gcm, Nonce, Tag,
};
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rand::RngCore;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::MemoryConfig;
use crate::security::sha256_hex;

pub const ENC_TEXT_PREFIX: &str = "ENC:v1:";
pub const ENC_BLOB_MAGIC: &[u8; 5] = b"SKNE1";

/// Finds the 32-byte Hub Master Key and reports `(key, key_dir, key_outside_data)`: `SKEIN_MASTER_KEY`,
/// then `master.key` in the key directory. A new key is made only when nothing is encrypted yet.
pub fn load_or_create_master_key_with_location(data_dir: &Path) -> Result<([u8; 32], PathBuf, bool)> {
    let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let (key_dir, outside) = crate::auth::resolve_key_location(data_dir);
    if let Some(raw) = env("SKEIN_MASTER_KEY") {
        return Ok((parse_key_32(&raw).context("parsing SKEIN_MASTER_KEY")?, key_dir, true));
    }
    let key = load_or_create_key_file(data_dir, &key_dir, env("SKEIN_RECOVERY_KEY").as_deref())?;
    Ok((key, key_dir, outside))
}

fn load_or_create_key_file(data_dir: &Path, key_dir: &Path, recovery_key: Option<&str>) -> Result<[u8; 32]> {
    std::fs::create_dir_all(key_dir)?;
    let path = key_dir.join("master.key");
    let read = |path: &Path| -> Result<[u8; 32]> {
        set_owner_only_perms(path);
        let raw = std::fs::read_to_string(path).with_context(|| format!("reading master key {}", path.display()))?;
        parse_key_32(raw.trim()).with_context(|| format!("parsing {}", path.display()))
    };
    let write = |key: &[u8; 32]| -> Result<()> {
        std::fs::write(&path, hex::encode(key))?;
        set_owner_only_perms(&path);
        std::fs::File::open(&path)?.sync_all()?;
        if read(&path)? != *key {
            bail!("the master key could not be written to {}", path.display());
        }
        Ok(())
    };
    if path.exists() {
        return read(&path);
    }
    // Older Hubs kept the key next to the data it protects. It moves; it is never replaced.
    let old = data_dir.join("master.key");
    if old.exists() {
        let key = read(&old)?;
        write(&key)?;
        std::fs::remove_file(&old)?;
        return Ok(key);
    }
    let db = data_dir.join("skein.sqlite3");
    let is_encrypted = std::fs::metadata(&db).is_ok_and(|m| m.len() > 0) && !crate::db::is_plaintext_sqlite_file(&db);
    let key = match recovery_key {
        _ if !is_encrypted => generate_dek(),
        Some(rk) => crate::auth::unwrap_master_with_recovery(data_dir, rk)
            .context("SKEIN_RECOVERY_KEY does not open the data of this Hub")?,
        None => bail!(
            "the data in {} is encrypted, but its key {} is missing. Put that file back, or start once with \
             SKEIN_RECOVERY_KEY set to the recovery key you saved during setup",
            data_dir.display(),
            path.display()
        ),
    };
    write(&key)?;
    Ok(key)
}

/// Loads or generates the 32-byte Hub Master Key (`SKEIN_MASTER_KEY` env var or key directory).
pub fn load_or_create_master_key(data_dir: &Path) -> Result<[u8; 32]> {
    Ok(load_or_create_master_key_with_location(data_dir)?.0)
}

fn parse_key_32(raw: &str) -> Result<[u8; 32]> {
    if let Ok(bytes) = hex::decode(raw) {
        if bytes.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(arr);
        }
    }
    if let Ok(bytes) = B64.decode(raw) {
        if bytes.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(arr);
        }
    }
    bail!("master key must be 32 bytes encoded as 64-char hex or base64")
}

#[cfg(unix)]
fn set_owner_only_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_owner_only_perms(_path: &Path) {}

/// Generates a fresh cryptographically random 256-bit Data Encryption Key (DEK).
pub fn generate_dek() -> [u8; 32] {
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    key
}

/// Derives a domain-separated 32-byte subkey from the Hub `master_key`.
pub fn derive_subkey(master: &[u8; 32], domain: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    h.update(b":");
    h.update(master);
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// 64-char hex raw key for SQLCipher (`PRAGMA key = "x'<64hex>'"`).
pub fn derive_sqlcipher_key_hex(master: &[u8; 32]) -> String {
    hex::encode(derive_subkey(master, "skein-sqlcipher-v1"))
}

/// 64-char hex key for NATS JetStream ChaCha20 file-store encryption (`jetstream { cipher: chacha, key: "..." }`).
pub fn derive_nats_js_key_hex(master: &[u8; 32]) -> String {
    hex::encode(derive_subkey(master, "skein-nats-js-v1"))
}

/// Always-on default AES-256-GCM key for sealing scratch/working files when no per-project key override is active.
pub fn derive_hub_file_key(master: &[u8; 32]) -> [u8; 32] {
    derive_subkey(master, "skein-scratch-files-v1")
}

/// Short non-secret fingerprint for displaying key identity/rotation status in UI.
pub fn key_fingerprint(key: &[u8; 32]) -> String {
    format!("dek_{}", &sha256_hex(key)[..12])
}

/// Wraps a 32-byte per-project DEK using the Hub Master Key via AES-256-GCM.
pub fn wrap_dek(master: &[u8; 32], dek: &[u8; 32]) -> Result<String> {
    let cipher = Aes256Gcm::new_from_slice(master).map_err(|e| anyhow!("{e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), dek.as_slice())
        .map_err(|e| anyhow!("wrapping DEK: {e}"))?;
    let mut combined = Vec::with_capacity(12 + ct.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ct);
    Ok(B64.encode(combined))
}

/// Unwraps a per-project DEK previously wrapped with `wrap_dek`.
pub fn unwrap_dek(master: &[u8; 32], wrapped_b64: &str) -> Result<[u8; 32]> {
    let combined = B64
        .decode(wrapped_b64.trim())
        .context("decoding wrapped DEK base64")?;
    if combined.len() <= 12 {
        bail!("wrapped DEK payload too short");
    }
    let (nonce_bytes, ct) = combined.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(master).map_err(|e| anyhow!("{e}"))?;
    let pt = cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ct)
        .map_err(|e| anyhow!("unwrapping DEK (wrong master key?): {e}"))?;
    if pt.len() != 32 {
        bail!("unwrapped DEK length mismatch ({} != 32)", pt.len());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&pt);
    Ok(out)
}

/// Seals UTF-8 plaintext into `ENC:v1:<nonce_b64>:<ct_b64>` using AES-256-GCM.
pub fn seal_text(dek: &[u8; 32], plaintext: &str) -> Result<String> {
    if plaintext.starts_with(ENC_TEXT_PREFIX) {
        return Ok(plaintext.to_string());
    }
    let cipher = Aes256Gcm::new_from_slice(dek).map_err(|e| anyhow!("{e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_bytes())
        .map_err(|e| anyhow!("encrypting text: {e}"))?;
    Ok(format!(
        "{ENC_TEXT_PREFIX}{}:{}",
        B64.encode(nonce_bytes),
        B64.encode(ct)
    ))
}

/// Opens `ENC:v1:<nonce_b64>:<ct_b64>` back to UTF-8 plaintext.
/// Unencrypted legacy strings (without the `ENC:v1:` prefix) pass through unchanged!
pub fn open_text(dek: &[u8; 32], maybe_sealed: &str) -> Result<String> {
    let Some(rest) = maybe_sealed.strip_prefix(ENC_TEXT_PREFIX) else {
        return Ok(maybe_sealed.to_string());
    };
    let Some((nonce_b64, ct_b64)) = rest.split_once(':') else {
        bail!("malformed ENC:v1 payload");
    };
    let nonce_bytes = B64.decode(nonce_b64).context("decoding ENC:v1 nonce")?;
    if nonce_bytes.len() != 12 {
        bail!("invalid ENC:v1 nonce length");
    }
    let ct = B64.decode(ct_b64).context("decoding ENC:v1 ciphertext")?;
    let cipher = Aes256Gcm::new_from_slice(dek).map_err(|e| anyhow!("{e}"))?;
    let pt = cipher
        .decrypt(Nonce::from_slice(&nonce_bytes), ct.as_slice())
        .map_err(|e| anyhow!("decrypting ENC:v1 payload: {e}"))?;
    String::from_utf8(pt).context("decrypted payload is not valid UTF-8")
}

/// What a sealed file has in front of its content: the magic and the nonce.
pub const ENC_BLOB_HEAD: usize = ENC_BLOB_MAGIC.len() + 12;
const ENC_BLOB_TAG: usize = 16;

/// Seals `buf[ENC_BLOB_HEAD..]` with AES-256-GCM where it lies, so a large file is not in memory twice.
/// The caller leaves the first `ENC_BLOB_HEAD` bytes free.
pub fn seal_in_place(dek: &[u8; 32], buf: &mut Vec<u8>) -> Result<()> {
    let cipher = Aes256Gcm::new_from_slice(dek).map_err(|e| anyhow!("{e}"))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let (head, content) = buf.split_at_mut_checked(ENC_BLOB_HEAD).context("no room for the header of a sealed file")?;
    let tag = cipher
        .encrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), b"", content)
        .map_err(|e| anyhow!("encrypting blob: {e}"))?;
    head[..ENC_BLOB_MAGIC.len()].copy_from_slice(ENC_BLOB_MAGIC);
    head[ENC_BLOB_MAGIC.len()..].copy_from_slice(&nonce_bytes);
    buf.extend_from_slice(&tag);
    Ok(())
}

/// The way back: afterwards the content is `buf[ENC_BLOB_HEAD..]`. With the wrong key it stays sealed as it was,
/// so the caller can try another one.
pub fn open_in_place(dek: &[u8; 32], buf: &mut Vec<u8>) -> Result<()> {
    if !buf.starts_with(ENC_BLOB_MAGIC) || buf.len() < ENC_BLOB_HEAD + ENC_BLOB_TAG {
        bail!("truncated SKNE1 blob");
    }
    let end = buf.len() - ENC_BLOB_TAG;
    let nonce = *Nonce::from_slice(&buf[ENC_BLOB_MAGIC.len()..ENC_BLOB_HEAD]);
    let tag = *Tag::from_slice(&buf[end..]);
    Aes256Gcm::new_from_slice(dek)
        .map_err(|e| anyhow!("{e}"))?
        .decrypt_in_place_detached(&nonce, b"", &mut buf[ENC_BLOB_HEAD..end], &tag)
        .map_err(|e| anyhow!("decrypting SKNE1 blob: {e}"))?;
    buf.truncate(end);
    Ok(())
}

/// Generates a project-scoped guest invite token (`skn_inv_<32hex>`), its display prefix, and SHA-256 hash.
pub fn generate_invite_token() -> (String, String, String) {
    let mut raw = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let hex_part = hex::encode(raw);
    let token = format!("skn_inv_{hex_part}");
    let prefix = format!("skn_inv_{}", &hex_part[..8]);
    let hash = sha256_hex(token.as_bytes());
    (token, prefix, hash)
}

// =========================================================================
// Encrypted In-App BYOM API Key Vault (`<data_dir>/byom_keys.json`)
// & Persisted MemoryConfig (`<data_dir>/memory_config.json`)
// =========================================================================

fn byom_vault_path(data_dir: &Path) -> PathBuf {
    data_dir.join("byom_keys.json")
}

fn read_vault_map(data_dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(byom_vault_path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_vault_map(data_dir: &Path, map: &BTreeMap<String, String>) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = byom_vault_path(data_dir);
    std::fs::write(&path, serde_json::to_string_pretty(map)?)?;
    set_owner_only_perms(&path);
    Ok(())
}

/// Encrypts and saves a BYOM provider API key (Gemini, OpenAI, OpenRouter, Anthropic) in the Hub vault.
pub fn save_byom_api_key(data_dir: &Path, provider: &str, raw_key: &str) -> Result<()> {
    let prov = provider.trim().to_ascii_lowercase();
    let master = load_or_create_master_key(data_dir)?;
    let sealed = seal_text(&master, raw_key.trim())?;
    let mut map = read_vault_map(data_dir);
    map.insert(prov, sealed);
    write_vault_map(data_dir, &map)
}

/// Removes a saved BYOM provider API key from the Hub vault.
pub fn clear_byom_api_key(data_dir: &Path, provider: &str) -> Result<()> {
    let prov = provider.trim().to_ascii_lowercase();
    let mut map = read_vault_map(data_dir);
    map.remove(&prov);
    write_vault_map(data_dir, &map)
}

/// Loads and decrypts a BYOM provider API key from the Hub vault (returns `None` if absent).
pub fn load_byom_api_key(data_dir: &Path, provider: &str) -> Option<String> {
    let prov = provider.trim().to_ascii_lowercase();
    let map = read_vault_map(data_dir);
    let sealed = map.get(&prov)?;
    let master = load_or_create_master_key(data_dir).ok()?;
    open_text(&master, sealed)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Returns `true` if a provider API key exists either in the encrypted Hub vault OR in environment variables.
pub fn has_byom_api_key(data_dir: &Path, cfg: &MemoryConfig) -> bool {
    let prov = cfg.provider.trim().to_ascii_lowercase();
    if matches!(prov.as_str(), "ollama" | "lmstudio" | "deterministic" | "none") {
        return true;
    }
    if load_byom_api_key(data_dir, &prov).is_some() {
        return true;
    }
    let default_env = match prov.as_str() {
        "gemini" => "GEMINI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "anthropic" => "ANTHROPIC_API_KEY",
        _ => "OPENAI_API_KEY",
    };
    let env_name = cfg.api_key_env.as_deref().unwrap_or(default_env);
    std::env::var(env_name)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// Resolves the effective API key for a BYOM provider: encrypted Hub vault first, then env var.
pub fn resolve_byom_api_key(data_dir: &Path, cfg: &MemoryConfig) -> Option<String> {
    let prov = cfg.provider.trim().to_ascii_lowercase();
    if let Some(k) = load_byom_api_key(data_dir, &prov) {
        return Some(k);
    }
    let default_env = match prov.as_str() {
        "gemini" => "GEMINI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "anthropic" => "ANTHROPIC_API_KEY",
        _ => "OPENAI_API_KEY",
    };
    let env_name = cfg.api_key_env.as_deref().unwrap_or(default_env);
    std::env::var(env_name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn save_persisted_memory_config(data_dir: &Path, cfg: &MemoryConfig) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("memory_config.json");
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

pub fn load_persisted_memory_config(data_dir: &Path) -> Option<MemoryConfig> {
    let path = data_dir.join("memory_config.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

// =========================================================================
// Core-Unified Access Policy & Encrypted Cloudflare API Token Vault
// =========================================================================

fn cf_vault_path(data_dir: &Path) -> PathBuf {
    data_dir.join("cf_vault.json")
}

pub fn save_cf_api_token(data_dir: &Path, master: &[u8; 32], raw_token: &str) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = cf_vault_path(data_dir);
    let trimmed = raw_token.trim();
    if trimmed.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let sealed = seal_text(master, trimmed)?;
    let body = serde_json::json!({ "api_token_enc": sealed });
    std::fs::write(&path, serde_json::to_string_pretty(&body)?)?;
    set_owner_only_perms(&path);
    Ok(())
}

pub fn load_cf_api_token(data_dir: &Path, master: &[u8; 32]) -> Option<String> {
    let raw = std::fs::read_to_string(cf_vault_path(data_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let enc = v.get("api_token_enc")?.as_str()?;
    open_text(master, enc)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn has_cf_api_token(data_dir: &Path, master: &[u8; 32]) -> bool {
    load_cf_api_token(data_dir, master).is_some()
}

pub fn save_access_policy(data_dir: &Path, policy: &crate::types::AccessPolicy) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("access_policy.json");
    std::fs::write(&path, serde_json::to_string_pretty(policy)?)?;
    set_owner_only_perms(&path);
    Ok(())
}

pub fn load_access_policy(data_dir: &Path) -> crate::types::AccessPolicy {
    let path = data_dir.join("access_policy.json");
    let mut policy: crate::types::AccessPolicy = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if policy.public_url.trim().is_empty() {
        if let Ok(u) = std::env::var("SKEIN_PUBLIC_URL") {
            let trimmed = u.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                policy.public_url = trimmed.to_string();
            }
        }
    }
    policy
}

// =========================================================================
// Phase 3 SMTP Email Settings & Sealed Password Vault
// =========================================================================

fn email_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("email_config.json")
}

fn email_vault_path(data_dir: &Path) -> PathBuf {
    data_dir.join("email_vault.json")
}

pub fn save_email_settings(data_dir: &Path, cfg: &crate::types::EmailSettings) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = email_config_path(data_dir);
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    set_owner_only_perms(&path);
    Ok(())
}

pub fn load_email_settings(data_dir: &Path) -> crate::types::EmailSettings {
    std::fs::read_to_string(email_config_path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_email_password(data_dir: &Path, master: &[u8; 32], raw_password: &str) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = email_vault_path(data_dir);
    if raw_password.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let sealed = seal_text(master, raw_password)?;
    let body = serde_json::json!({ "password_enc": sealed });
    std::fs::write(&path, serde_json::to_string_pretty(&body)?)?;
    set_owner_only_perms(&path);
    Ok(())
}

pub fn load_email_password(data_dir: &Path, master: &[u8; 32]) -> Option<String> {
    let raw = std::fs::read_to_string(email_vault_path(data_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let enc = v.get("password_enc")?.as_str()?;
    open_text(master, enc).ok().filter(|s| !s.is_empty())
}

pub fn has_email_password(data_dir: &Path, master: &[u8; 32]) -> bool {
    load_email_password(data_dir, master).is_some()
}

/// Generates a project-scoped read-only Streamer Viewer token (`skn_watch_<32hex>`), prefix, and SHA-256 hash.
pub fn generate_watch_token() -> (String, String, String) {
    let mut raw = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let hex_part = hex::encode(raw);
    let token = format!("skn_watch_{hex_part}");
    let prefix = format!("skn_watch_{}", &hex_part[..8]);
    let hash = sha256_hex(token.as_bytes());
    (token, prefix, hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_master_key_is_never_replaced_by_a_new_one() {
        let root = std::env::temp_dir().join(format!("skein_keys_{}", uuid::Uuid::new_v4()));
        let (data, keys) = (root.join("data"), root.join("keys"));
        std::fs::create_dir_all(&data).unwrap();

        // An older Hub: the key moves out of the data folder and stays the same.
        let old = generate_dek();
        std::fs::write(data.join("master.key"), hex::encode(old)).unwrap();
        assert_eq!(load_or_create_key_file(&data, &keys, None).unwrap(), old);
        assert!(!data.join("master.key").exists());
        assert_eq!(load_or_create_key_file(&data, &keys, None).unwrap(), old);

        // The key is lost: no new one, but the recovery key brings back the old one.
        let recovery = crate::auth::generate_recovery_key();
        crate::auth::write_recovery_wrap(&data, &old, &recovery).unwrap();
        drop(crate::db::SkeinDb::open_encrypted(&data.join("skein.sqlite3"), &old).unwrap());
        std::fs::remove_dir_all(&keys).unwrap();
        assert!(load_or_create_key_file(&data, &keys, None)
            .unwrap_err()
            .to_string()
            .contains("SKEIN_RECOVERY_KEY"));
        assert!(load_or_create_key_file(
            &data,
            &keys,
            Some("SKN-RK-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF")
        )
        .is_err());
        assert!(!keys.join("master.key").exists());
        assert_eq!(load_or_create_key_file(&data, &keys, Some(&recovery)).unwrap(), old);
        assert_eq!(load_or_create_key_file(&data, &keys, None).unwrap(), old);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn envelope_dek_wrap_and_seal_open_roundtrip() {
        let master = generate_dek();
        let dek = generate_dek();
        let wrapped = wrap_dek(&master, &dek).unwrap();
        let unwrapped = unwrap_dek(&master, &wrapped).unwrap();
        assert_eq!(dek, unwrapped);

        // Text sealing + legacy plaintext pass-through
        let sealed = seal_text(&dek, "secret project note").unwrap();
        assert!(sealed.starts_with(ENC_TEXT_PREFIX));
        assert!(!sealed.contains("secret project note"));
        assert_eq!(open_text(&dek, &sealed).unwrap(), "secret project note");
        assert_eq!(open_text(&dek, "plain legacy row").unwrap(), "plain legacy row");

        // Files are sealed where they lie, and a wrong key changes nothing
        let raw = b"hello zstd scratch bytes";
        let mut file = [&[0; ENC_BLOB_HEAD], &raw[..]].concat();
        seal_in_place(&dek, &mut file).unwrap();
        assert!(file.starts_with(ENC_BLOB_MAGIC));
        assert!(!file.windows(raw.len()).any(|w| w == raw));
        let sealed = file.clone();
        assert!(open_in_place(&[9; 32], &mut file).is_err());
        assert_eq!(file, sealed);
        open_in_place(&dek, &mut file).unwrap();
        assert_eq!(&file[ENC_BLOB_HEAD..], raw);
        // What older versions wrote: magic, nonce, ciphertext with the tag at its end
        let cipher = Aes256Gcm::new_from_slice(&dek).unwrap();
        let ct = cipher.encrypt(Nonce::from_slice(&[7; 12]), &raw[..]).unwrap();
        let mut old = [&ENC_BLOB_MAGIC[..], &[7; 12], &ct].concat();
        open_in_place(&dek, &mut old).unwrap();
        assert_eq!(&old[ENC_BLOB_HEAD..], raw);
    }

    #[test]
    fn byom_vault_and_persisted_memory_config_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("skein_crypto_t_{}", uuid::Uuid::new_v4()));
        save_byom_api_key(&tmp, "gemini", "test-gemini-key-123").unwrap();
        let raw_file = std::fs::read_to_string(tmp.join("byom_keys.json")).unwrap();
        assert!(!raw_file.contains("test-gemini-key-123"));
        assert_eq!(
            load_byom_api_key(&tmp, "gemini").as_deref(),
            Some("test-gemini-key-123")
        );

        let mcfg = MemoryConfig {
            provider: "gemini".into(),
            model: "gemini-2.5-flash".into(),
            reasoning_effort: "medium".into(),
            ..Default::default()
        };
        assert!(has_byom_api_key(&tmp, &mcfg));
        save_persisted_memory_config(&tmp, &mcfg).unwrap();
        let loaded = load_persisted_memory_config(&tmp).unwrap();
        assert_eq!(loaded.reasoning_effort, "medium");

        clear_byom_api_key(&tmp, "gemini").unwrap();
        assert!(load_byom_api_key(&tmp, "gemini").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
