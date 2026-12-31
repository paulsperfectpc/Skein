//! Phase 2 Sign-In, Password Hashing (Argon2id), Envelope Recovery Key KEK Wrapping,
//! Owner-Only File Permissions (`0600`), Pure-Rust IP/CIDR Matching & RS256 JWKS Verification
//! (Cloudflare Access / WARP JWTs and OIDC ID tokens).

use anyhow::{anyhow, bail, Context, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Algorithm, Argon2, Params, Version,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine as _};
use rand::RngCore;
use rsa::{BigUint, Pkcs1v15Sign, RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use crate::crypto::{unwrap_dek, wrap_dek};
use crate::security::sha256_hex;

/// Crockford Base32 alphabet without visually ambiguous characters (0/O, 1/I/L).
const CROCKFORD: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Precomputed dummy Argon2id hash used to equalize response timing when a username does not exist.
const DUMMY_PHC_SALT: &str = "c2tlaW5kdW1teXNhbHQxMjM";

fn fast_safe_argon2() -> Argon2<'static> {
    // OWASP-aligned interactive Argon2id parameters (19 MiB, 2 iterations, 1 lane).
    // Fast enough for low-RAM containers & tests (~25ms), strong against offline GPU cracking.
    let params = Params::new(19 * 1024, 2, 1, Some(32)).expect("valid argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes a password with Argon2id and a fresh random salt (returns a standard PHC string).
pub fn hash_password(password: &str) -> Result<String> {
    if password.is_empty() {
        bail!("password must not be empty");
    }
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    let hash = fast_safe_argon2()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow!("hashing password: {e}"))?;
    Ok(hash.to_string())
}

/// Verifies a password against an Argon2id PHC string.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    fast_safe_argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Performs a constant-time Argon2id check even when the user record is missing.
pub fn verify_password_or_dummy(password: &str, maybe_hash: Option<&str>) -> bool {
    match maybe_hash.filter(|h| !h.trim().is_empty()) {
        Some(h) => verify_password(password, h),
        None => {
            if let Ok(salt) = SaltString::from_b64(DUMMY_PHC_SALT) {
                let _ = fast_safe_argon2().hash_password(password.as_bytes(), &salt);
            }
            false
        }
    }
}

/// Generates a grouped Crockford Base32 code, e.g. `K7QP-2M9X-4R8N` (`groups` x 4 chars).
pub fn generate_crockford_code(groups: usize) -> String {
    let total = groups * 4;
    let mut rand_bytes = vec![0u8; total];
    rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
    let mut out = String::with_capacity(total + groups.saturating_sub(1));
    for (i, b) in rand_bytes.into_iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        let ch = CROCKFORD[(b as usize) % CROCKFORD.len()] as char;
        out.push(ch);
    }
    out
}

/// Normalizes a user-typed Crockford code (strips hyphens/spaces, uppercases).
pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Generates a one-time 12-char setup code (e.g. `K7QP-2M9X-4R8N`).
pub fn generate_setup_code() -> String {
    generate_crockford_code(3)
}

/// Generates a one-time 8-char computer connect code (e.g. `K7QP-2M9X`).
pub fn generate_computer_code() -> String {
    generate_crockford_code(2)
}

/// Generates a high-entropy backup admin password (`24` Crockford chars grouped in 4s).
pub fn generate_backup_password() -> String {
    generate_crockford_code(6)
}

/// Generates a human-writable recovery key (`SKN-RK-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`).
pub fn generate_recovery_key() -> String {
    format!("SKN-RK-{}", generate_crockford_code(6))
}

/// Extracts the last 6 non-hyphen alphanumeric characters of a recovery key (uppercase) for confirmation.
pub fn recovery_key_last6(recovery_key: &str) -> String {
    let norm = normalize_code(recovery_key);
    if norm.len() <= 6 {
        norm
    } else {
        norm[norm.len() - 6..].to_string()
    }
}

/// Generates a random 256-bit opaque web session token and returns `(raw_token, sha256_hash)`.
pub fn generate_session_token() -> (String, String) {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let token = B64URL.encode(raw);
    let hash = sha256_hex(token.as_bytes());
    (token, hash)
}

/// Generates a PKCE `(code_verifier, code_challenge_s256)` pair for OAuth2 Authorization Code flow.
pub fn generate_pkce_pair() -> (String, String) {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let verifier = B64URL.encode(raw);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = B64URL.encode(digest);
    (verifier, challenge)
}

// =========================================================================
// Master Key Outside Data Dir, Envelope Recovery Key KEK & 0600 Permissions
// =========================================================================

#[cfg(unix)]
pub fn enforce_owner_only_perms(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

#[cfg(not(unix))]
pub fn enforce_owner_only_perms(_path: &Path) {}

/// A folder that no other account of this computer can look into. On Windows the place of the folder decides that.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Not ours, such as a mounted disk: then its owner decides.
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Where a file with a key belongs: beside `master.key`, not beside the data it opens. An older Hub kept it with the
/// data. Then it moves. When it cannot, it stays where it is, and the Hub goes on with it there.
pub fn key_file(data_dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    Ok(move_key_file(data_dir, &resolve_key_location(data_dir).0, name))
}

fn move_key_file(data_dir: &Path, key_dir: &Path, name: &str) -> PathBuf {
    let (old, path) = (data_dir.join(name), key_dir.join(name));
    let beside = |what: &str| key_dir.join(format!("{name}.{what}-{}", uuid::Uuid::new_v4().simple()));
    let read = |p: &Path| std::fs::read(p).ok().filter(|key| !key.trim_ascii().is_empty());
    if old == path {
        enforce_owner_only_perms(&path);
        return path;
    }
    let Some(key) = read(&old) else {
        // Nothing to move. A folder that can only be read takes no new key either.
        let probe = beside("probe");
        let writable = std::fs::File::create(&probe).is_ok();
        let _ = std::fs::remove_file(&probe);
        let unreadable = old.is_file() && std::fs::read(&old).is_err();
        if unreadable || (!writable && read(&path).is_none()) {
            return old;
        }
        enforce_owner_only_perms(&path);
        return path;
    };
    let there = read(&path);
    if there.as_ref() != Some(&key) {
        let new = beside("new");
        let moved = || -> std::io::Result<()> {
            use std::io::Write;
            let mut file = std::fs::File::create(&new)?;
            enforce_owner_only_perms(&new);
            file.write_all(&key)?;
            file.sync_all()?;
            // The one in the data folder counts: a move that was cut off left half of it here, or an older Hub ran in
            // between and made its own. What was here is kept.
            if there.is_some() {
                std::fs::rename(&path, beside("before"))?;
            }
            std::fs::rename(&new, &path)
        };
        if moved().is_err() || read(&path).as_ref() != Some(&key) {
            let _ = std::fs::remove_file(&new);
            return old;
        }
    }
    // Only now, when both hold the same key. A file that is mounted there cannot go, and need not.
    let _ = std::fs::remove_file(&old);
    enforce_owner_only_perms(&path);
    path
}

/// The directory for `master.key`, and whether it is outside the data it protects: `SKEIN_KEY_DIR`, or
/// `.<name>-keys` next to the data directory. Falls back to the data directory where the key would
/// otherwise be lost.
pub fn resolve_key_location(data_dir: &Path) -> (PathBuf, bool) {
    let name = data_dir.file_name().and_then(|n| n.to_str()).unwrap_or("hub");
    let wanted = match std::env::var("SKEIN_KEY_DIR").ok().filter(|d| !d.trim().is_empty()) {
        Some(dir) => PathBuf::from(dir.trim()),
        None => data_dir.with_file_name(format!(".{name}-keys")),
    };
    if private_dir(&wanted).is_err() || is_lost_with_container(&wanted) {
        return (data_dir.to_path_buf(), false);
    }
    let outside = !wanted.starts_with(data_dir);
    (wanted, outside)
}

/// Docker leaves the first file, Podman the second.
pub fn in_container() -> bool {
    Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists()
}

/// In a container, a directory without its own volume is gone with the next update, and the key with it.
#[cfg(unix)]
fn is_lost_with_container(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    in_container()
        && !dir.join("master.key").exists()
        && device(dir) == device(Path::new("/"))
}

#[cfg(not(unix))]
fn is_lost_with_container(_dir: &Path) -> bool {
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WrappedMasterKeyFile {
    pub version: u8,
    pub salt_b64: String,
    pub wrapped_master_b64: String,
    pub created_at: String,
}

fn derive_kek_from_recovery(recovery_key: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let norm = normalize_code(recovery_key);
    let mut out = [0u8; 32];
    fast_safe_argon2()
        .hash_password_into(norm.as_bytes(), salt, &mut out)
        .map_err(|e| anyhow!("deriving recovery KEK: {e}"))?;
    Ok(out)
}

/// Wraps the Hub's 32-byte `master_key` using a KEK derived from `recovery_key` (never replacing `master_key`!).
/// Rotating the recovery key simply overwrites `recovery.wrap` without re-encrypting the DB or files.
/// It lives with the data, not with the key: it is needed exactly when the key directory is lost.
pub fn write_recovery_wrap(
    data_dir: &Path,
    master_key: &[u8; 32],
    recovery_key: &str,
) -> Result<WrappedMasterKeyFile> {
    std::fs::create_dir_all(data_dir)?;
    let mut salt = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    let kek = derive_kek_from_recovery(recovery_key, &salt)?;
    let wrapped = wrap_dek(&kek, master_key)?;
    let file = WrappedMasterKeyFile {
        version: 1,
        salt_b64: B64URL.encode(salt),
        wrapped_master_b64: wrapped,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let path = data_dir.join("recovery.wrap");
    std::fs::write(&path, serde_json::to_string_pretty(&file)?)?;
    enforce_owner_only_perms(&path);
    Ok(file)
}

/// Recovers the 32-byte `master_key` from `recovery.wrap` given the owner's `recovery_key`.
pub fn unwrap_master_with_recovery(data_dir: &Path, recovery_key: &str) -> Result<[u8; 32]> {
    let path = data_dir.join("recovery.wrap");
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    let file: WrappedMasterKeyFile = serde_json::from_str(&raw)?;
    let salt = B64URL.decode(file.salt_b64.trim())?;
    let kek = derive_kek_from_recovery(recovery_key, &salt)?;
    unwrap_dek(&kek, &file.wrapped_master_b64)
}

pub fn read_recovery_wrap_meta(data_dir: &Path) -> Option<WrappedMasterKeyFile> {
    let raw = std::fs::read_to_string(data_dir.join("recovery.wrap")).ok()?;
    serde_json::from_str(&raw).ok()
}

// =========================================================================
// Pure-Rust IP & CIDR Matching (IPv4 + IPv6)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CidrBlock {
    V4 { net: u32, mask: u32 },
    V6 { net: u128, mask: u128 },
}

impl CidrBlock {
    pub fn parse(spec: &str) -> Result<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            bail!("empty IP or CIDR");
        }
        let (addr_str, prefix_opt) = match trimmed.split_once('/') {
            Some((a, p)) => (a.trim(), Some(p.trim())),
            None => (trimmed, None),
        };
        let ip: IpAddr = addr_str
            .parse()
            .with_context(|| format!("invalid IP address '{addr_str}'"))?;
        match ip {
            IpAddr::V4(v4) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p.parse().with_context(|| format!("invalid prefix '{p}'"))?,
                    None => 32,
                };
                if prefix > 32 {
                    bail!("IPv4 prefix {prefix} > 32");
                }
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                Ok(Self::V4 {
                    net: u32::from(v4) & mask,
                    mask,
                })
            }
            IpAddr::V6(v6) => {
                let prefix: u32 = match prefix_opt {
                    Some(p) => p.parse().with_context(|| format!("invalid prefix '{p}'"))?,
                    None => 128,
                };
                if prefix > 128 {
                    bail!("IPv6 prefix {prefix} > 128");
                }
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                Ok(Self::V6 {
                    net: u128::from(v6) & mask,
                    mask,
                })
            }
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        // Unwrap IPv4-mapped IPv6 addresses (::ffff:1.2.3.4) seamlessly
        let norm = normalize_ip(ip);
        match (*self, norm) {
            (Self::V4 { net, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == net,
            (Self::V6 { net, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == net,
            _ => false,
        }
    }
}

pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

pub fn ip_matches_any(ip: IpAddr, cidrs: &[String]) -> bool {
    cidrs
        .iter()
        .filter_map(|s| CidrBlock::parse(s).ok())
        .any(|block| block.contains(ip))
}

/// Returns `true` if `ip` is loopback, RFC1918 private LAN, IPv6 ULA/link-local, or Tailscale CGNAT (`100.64.0.0/10`).
pub fn is_local_or_tailscale_ip(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || is_tailscale_cgnat(v4)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback() || is_ipv6_ula_or_link_local(v6)
        }
    }
}

fn is_tailscale_cgnat(v4: Ipv4Addr) -> bool {
    let oct = v4.octets();
    oct[0] == 100 && (oct[1] & 0b1100_0000) == 64
}

fn is_ipv6_ula_or_link_local(v6: Ipv6Addr) -> bool {
    let seg0 = v6.segments()[0];
    (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
}

// =========================================================================
// Pure-Rust RS256 JWT / JWKS Verification (Cloudflare Access / WARP & OIDC)
// =========================================================================

#[derive(Debug, Clone, Deserialize)]
pub struct JwksDocument {
    #[serde(default)]
    pub keys: Vec<JwkKey>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwkKey {
    #[serde(default)]
    pub kty: String,
    #[serde(default)]
    pub kid: Option<String>,
    #[serde(default)]
    pub alg: Option<String>,
    #[serde(default)]
    pub n: Option<String>,
    #[serde(default)]
    pub e: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct JwtHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

/// Verifies an RS256-signed JWT against a JWKS document and returns the verified JSON claims.
/// Checks: signature (RS256), `exp` (not expired), `nbf` (if present), optional `aud`, optional `iss` prefix.
pub fn verify_rs256_jwt(
    token: &str,
    jwks: &JwksDocument,
    expected_aud: Option<&str>,
    expected_iss_prefix: Option<&str>,
    now_epoch: i64,
) -> Result<serde_json::Value> {
    let parts: Vec<&str> = token.trim().split('.').collect();
    if parts.len() != 3 {
        bail!("malformed JWT (expected 3 dot-separated segments)");
    }
    let header_bytes = B64URL
        .decode(parts[0])
        .context("decoding JWT header")?;
    let header: JwtHeader =
        serde_json::from_slice(&header_bytes).context("parsing JWT header JSON")?;
    if header.alg != "RS256" {
        bail!("unsupported JWT algorithm '{}' (expected RS256)", header.alg);
    }
    let sig_bytes = B64URL
        .decode(parts[2])
        .context("decoding JWT signature")?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let digest = Sha256::digest(signing_input.as_bytes());

    // Match by `kid` if present, otherwise try every RSA key in the JWKS
    let candidates: Vec<&JwkKey> = jwks
        .keys
        .iter()
        .filter(|k| k.kty == "RSA")
        .filter(|k| {
            header
                .kid
                .as_deref()
                .map(|hk| k.kid.as_deref() == Some(hk))
                .unwrap_or(true)
        })
        .collect();

    if candidates.is_empty() {
        bail!("no matching RSA key found in JWKS");
    }

    let mut verified = false;
    for key in candidates {
        let (Some(n_b64), Some(e_b64)) = (key.n.as_deref(), key.e.as_deref()) else {
            continue;
        };
        let Ok(n_bytes) = B64URL.decode(n_b64) else {
            continue;
        };
        let Ok(e_bytes) = B64URL.decode(e_b64) else {
            continue;
        };
        let n = BigUint::from_bytes_be(&n_bytes);
        let e = BigUint::from_bytes_be(&e_bytes);
        let Ok(pubkey) = RsaPublicKey::new(n, e) else {
            continue;
        };
        if pubkey
            .verify(Pkcs1v15Sign::new::<Sha256>(), &digest, &sig_bytes)
            .is_ok()
        {
            verified = true;
            break;
        }
    }
    if !verified {
        bail!("JWT RS256 signature verification failed");
    }

    let claims_bytes = B64URL
        .decode(parts[1])
        .context("decoding JWT payload")?;
    let claims: serde_json::Value =
        serde_json::from_slice(&claims_bytes).context("parsing JWT claims JSON")?;

    // Check `exp` (required, allow 30s clock skew)
    let exp = claims
        .get("exp")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| anyhow!("JWT missing exp claim"))?;
    if now_epoch > exp + 30 {
        bail!("JWT expired");
    }
    if let Some(nbf) = claims.get("nbf").and_then(|v| v.as_i64()) {
        if now_epoch + 30 < nbf {
            bail!("JWT not valid yet");
        }
    }

    if let Some(req_aud) = expected_aud.filter(|a| !a.trim().is_empty()) {
        let aud_ok = match claims.get("aud") {
            Some(serde_json::Value::String(s)) => s == req_aud,
            Some(serde_json::Value::Array(arr)) => {
                arr.iter().any(|v| v.as_str() == Some(req_aud))
            }
            _ => false,
        };
        if !aud_ok {
            bail!("JWT audience mismatch");
        }
    }

    if let Some(req_iss) = expected_iss_prefix.filter(|s| !s.trim().is_empty()) {
        let iss = claims.get("iss").and_then(|v| v.as_str()).unwrap_or("");
        if !iss.starts_with(req_iss) {
            bail!("JWT issuer mismatch ('{iss}')");
        }
    }

    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use rsa::traits::PublicKeyParts;
    use rsa::RsaPrivateKey;

    #[test]
    fn a_key_is_never_lost_when_it_moves() {
        let tmp = TestDir::made("key_file");
        let (data, keys) = (tmp.join("data"), tmp.join("keys"));
        for dir in [&data, &keys] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let (old, new) = (data.join("admin.key"), keys.join("admin.key"));
        let text = |p: &Path| std::fs::read_to_string(p).unwrap();
        let go = || move_key_file(&data, &keys, "admin.key");
        assert_eq!(go(), new, "a new Hub writes it there");

        std::fs::write(&old, "first").unwrap();
        assert_eq!((go(), text(&new).as_str(), old.exists()), (new.clone(), "first", false));
        assert_eq!((go(), text(&new).as_str()), (new.clone(), "first"), "and it stays there");
        // The last move was cut off, or the disk was full.
        for half in ["", "fi"] {
            std::fs::write(&old, "first").unwrap();
            std::fs::write(&new, half).unwrap();
            assert_eq!((go(), text(&new).as_str(), old.exists()), (new.clone(), "first", false), "{half:?}");
        }
        // An older Hub ran in between and made its own.
        std::fs::write(&old, "second").unwrap();
        assert_eq!((go(), text(&new).as_str()), (new.clone(), "second"));
        let kept = std::fs::read_dir(&keys).unwrap().flatten().any(|f| text(&f.path()) == "first");
        assert!(kept, "the first one is still in the folder");

        // Keys that are mounted to be read only. For root every folder can be written to.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let set = |mode| std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(mode)).unwrap();
            set(0o500);
            if std::fs::File::create(keys.join("probe")).is_err() {
                std::fs::write(&old, "third").unwrap();
                assert_eq!((go(), text(&old).as_str()), (old.clone(), "third"), "it stays and goes on being used");
                assert_eq!(move_key_file(&data, &keys, "nats.token"), data.join("nats.token"));
            }
            set(0o700);
        }
    }

    #[test]
    fn argon2_password_and_recovery_envelope_roundtrip() {
        let hash = hash_password("correct-horse-battery-staple").unwrap();
        assert!(verify_password("correct-horse-battery-staple", &hash));
        assert!(!verify_password("wrong-password", &hash));
        assert!(!verify_password_or_dummy("anything", None));

        let rk = generate_recovery_key();
        assert!(rk.starts_with("SKN-RK-"));
        assert_eq!(recovery_key_last6(&rk).len(), 6);

        let tmp = TestDir::new("rk");
        let master = crate::crypto::generate_dek();
        write_recovery_wrap(&tmp, &master, &rk).unwrap();
        let recovered = unwrap_master_with_recovery(&tmp, &rk).unwrap();
        assert_eq!(master, recovered);
        assert!(unwrap_master_with_recovery(&tmp, "SKN-RK-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF").is_err());

        // Rotating recovery key re-wraps same master_key cleanly!
        let rk2 = generate_recovery_key();
        write_recovery_wrap(&tmp, &master, &rk2).unwrap();
        assert_eq!(unwrap_master_with_recovery(&tmp, &rk2).unwrap(), master);
        assert!(unwrap_master_with_recovery(&tmp, &rk).is_err());
    }

    #[test]
    fn cidr_and_local_tailscale_matching_works() {
        let v4 = CidrBlock::parse("203.0.113.0/24").unwrap();
        assert!(v4.contains("203.0.113.42".parse().unwrap()));
        assert!(!v4.contains("203.0.114.1".parse().unwrap()));
        // IPv4-mapped IPv6
        assert!(v4.contains("::ffff:203.0.113.9".parse().unwrap()));

        assert!(is_local_or_tailscale_ip("127.0.0.1".parse().unwrap()));
        assert!(is_local_or_tailscale_ip("::1".parse().unwrap()));
        assert!(is_local_or_tailscale_ip("192.168.1.50".parse().unwrap()));
        assert!(is_local_or_tailscale_ip("100.101.202.3".parse().unwrap())); // Tailscale CGNAT
        assert!(!is_local_or_tailscale_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_local_or_tailscale_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn rs256_jwt_verification_validates_cloudflare_access_token() {
        let mut rng = rand::rngs::OsRng;
        let priv_key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
        let pub_key = RsaPublicKey::from(&priv_key);
        let jwks = JwksDocument {
            keys: vec![JwkKey {
                kty: "RSA".into(),
                kid: Some("cf-k1".into()),
                alg: Some("RS256".into()),
                n: Some(B64URL.encode(pub_key.n().to_bytes_be())),
                e: Some(B64URL.encode(pub_key.e().to_bytes_be())),
            }],
        };

        let now = 1_750_000_000i64;
        let hdr = B64URL.encode(r#"{"alg":"RS256","kid":"cf-k1"}"#);
        let pay = B64URL.encode(
            serde_json::json!({
                "aud": ["aud-tag-123"],
                "iss": "https://myteam.cloudflareaccess.com",
                "sub": "user-uuid-1",
                "email": "paul@example.com",
                "exp": now + 300
            })
            .to_string(),
        );
        let signing_input = format!("{hdr}.{pay}");
        let digest = Sha256::digest(signing_input.as_bytes());
        let sig = priv_key
            .sign(Pkcs1v15Sign::new::<Sha256>(), &digest)
            .unwrap();
        let jwt = format!("{signing_input}.{}", B64URL.encode(sig));

        let claims = verify_rs256_jwt(
            &jwt,
            &jwks,
            Some("aud-tag-123"),
            Some("https://myteam.cloudflareaccess.com"),
            now,
        )
        .unwrap();
        assert_eq!(claims["email"], "paul@example.com");

        // Wrong audience or expired must fail
        assert!(verify_rs256_jwt(&jwt, &jwks, Some("wrong-aud"), None, now).is_err());
        assert!(verify_rs256_jwt(&jwt, &jwks, Some("aud-tag-123"), None, now + 600).is_err());
    }
}
