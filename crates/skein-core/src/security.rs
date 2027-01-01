use anyhow::{bail, Result};
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub const WAKE_SIG_VERSION: u8 = 1;
pub const WAKE_MAX_AGE_SECS: u64 = 60;

/// Generates a random 256-bit per-runner wake signing key (`skn_wk_<64hex>`).
pub fn generate_wake_key() -> String {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    format!("skn_wk_{}", hex::encode(raw))
}

/// Generates a random 256-bit NATS authentication token (`skn_nats_<64hex>`).
pub fn generate_nats_token() -> String {
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    format!("skn_nats_{}", hex::encode(raw))
}

/// Generates a random 128-bit hex nonce for signed wake envelopes.
pub fn generate_nonce() -> String {
    let mut raw = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    hex::encode(raw)
}

fn wake_canonical_bytes(
    v: u8,
    runner_id: &str,
    issued_at: i64,
    nonce: &str,
    wake: &crate::types::WakeRequest,
) -> Result<Vec<u8>> {
    // A wake that names a model is signed with it. One that names none is signed as before 3.3, so that an older
    // worker and an older Hub still understand each other.
    if !wake.model.is_empty() || !wake.effort.is_empty() {
        let old = crate::types::WakeRequest { model: String::new(), effort: String::new(), ..wake.clone() };
        let mut bytes = wake_canonical_bytes(v, runner_id, issued_at, nonce, &old)?;
        bytes.extend(serde_json::to_vec(&("start with", &wake.model, &wake.effort))?);
        return Ok(bytes);
    }
    Ok(serde_json::to_vec(&(
        v,
        runner_id,
        issued_at,
        nonce,
        &wake.id,
        &wake.project,
        &wake.sprint,
        &wake.target_agent,
        &wake.target_agent_id,
        &wake.requested_by,
        &wake.prompt,
        &wake.resume_session_id,
        wake.fork_session,
        &wake.conversation_id,
        &wake.owner_key,
        &wake.handoff_context,
    ))?)
}

fn runner_command_canonical_bytes(
    v: u8,
    runner_id: &str,
    issued_at: i64,
    nonce: &str,
    cmd: &crate::types::RunnerCommand,
) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "cmd",
        v,
        runner_id,
        issued_at,
        nonce,
        &cmd.id,
        &cmd.project,
        &cmd.agent_id,
        &cmd.owner_key,
        &cmd.action,
        &cmd.conversation_id,
    ))?)
}

/// Signs a Hub -> Runner control command (`stop` / `close_warm`) with the runner's `wake_key`.
pub fn sign_runner_command(
    wake_key: &str,
    command: &crate::types::RunnerCommand,
    runner_id: &str,
    issued_at: i64,
) -> Result<crate::types::SignedRunnerCommand> {
    if wake_key.trim().is_empty() {
        bail!("wake_key must not be empty");
    }
    if runner_id.trim().is_empty() {
        bail!("runner_id must not be empty when signing a runner command");
    }
    let nonce = generate_nonce();
    let payload = runner_command_canonical_bytes(WAKE_SIG_VERSION, runner_id, issued_at, &nonce, command)?;
    let mut mac = HmacSha256::new_from_slice(wake_key.trim().as_bytes())?;
    mac.update(&payload);
    let sig = hex::encode(mac.finalize().into_bytes());
    Ok(crate::types::SignedRunnerCommand {
        v: WAKE_SIG_VERSION,
        command: command.clone(),
        runner_id: runner_id.to_string(),
        issued_at,
        nonce,
        sig,
    })
}

/// Verifies a signed Hub -> Runner control command against this runner's `wake_key` & freshness window.
pub fn verify_runner_command(
    wake_key: &str,
    expected_runner_id: &str,
    frame: &crate::types::SignedRunnerCommand,
    now_epoch: i64,
    max_age_secs: u64,
) -> Result<()> {
    if frame.v != WAKE_SIG_VERSION {
        bail!("unsupported runner command version {}", frame.v);
    }
    let key = wake_key.trim();
    if key.is_empty() {
        bail!("this computer has no wake key yet");
    }
    if frame.nonce.trim().is_empty() || frame.sig.trim().is_empty() {
        bail!("unsigned runner command");
    }
    if frame.runner_id != expected_runner_id || frame.command.runner_id != expected_runner_id {
        bail!("runner command runner_id mismatch");
    }
    let skew = (now_epoch - frame.issued_at).unsigned_abs();
    if skew > max_age_secs {
        bail!("runner command expired ({skew}s > {max_age_secs}s)");
    }
    let payload = runner_command_canonical_bytes(
        frame.v,
        &frame.runner_id,
        frame.issued_at,
        &frame.nonce,
        &frame.command,
    )?;
    let mut mac = HmacSha256::new_from_slice(key.as_bytes())?;
    mac.update(&payload);
    let expected = hex::encode(mac.finalize().into_bytes());
    if !constant_time_eq(expected.as_bytes(), frame.sig.trim().as_bytes()) {
        bail!("runner command signature mismatch");
    }
    Ok(())
}

/// Signs a wake request for one specific enrolled runner using its per-runner `wake_key`.
pub fn sign_wake_frame(
    wake_key: &str,
    wake: &crate::types::WakeRequest,
    runner_id: &str,
    issued_at: i64,
) -> Result<crate::types::SignedWakeFrame> {
    if wake_key.trim().is_empty() {
        bail!("wake_key must not be empty");
    }
    if runner_id.trim().is_empty() {
        bail!("runner_id must not be empty when signing a wake frame");
    }
    let nonce = generate_nonce();
    let payload = wake_canonical_bytes(WAKE_SIG_VERSION, runner_id, issued_at, &nonce, wake)?;
    let mut mac = HmacSha256::new_from_slice(wake_key.trim().as_bytes())?;
    mac.update(&payload);
    let sig = hex::encode(mac.finalize().into_bytes());
    Ok(crate::types::SignedWakeFrame {
        v: WAKE_SIG_VERSION,
        wake: wake.clone(),
        runner_id: runner_id.to_string(),
        issued_at,
        nonce,
        sig,
    })
}

/// The id of an agent's own session. It ends up on that agent's command line, and other computers report it,
/// so everything that does not look like an id counts as no session.
pub fn session_id_for_command(raw: &str) -> &str {
    let id = raw.trim();
    let is_id = id.len() <= 200
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c));
    if is_id { id } else { "" }
}

/// Verifies a signed wake frame against this runner's enrolled `wake_key`, `runner_id`, and freshness window.
pub fn verify_wake_frame(
    wake_key: &str,
    expected_runner_id: &str,
    frame: &crate::types::SignedWakeFrame,
    now_epoch: i64,
    max_age_secs: u64,
) -> Result<()> {
    if frame.v != WAKE_SIG_VERSION {
        bail!("unsupported wake frame version {}", frame.v);
    }
    let key = wake_key.trim();
    if key.is_empty() {
        bail!("this computer has no wake key yet");
    }
    if frame.nonce.trim().is_empty() || frame.sig.trim().is_empty() {
        bail!("unsigned wake frame (missing nonce or signature)");
    }
    if frame.runner_id != expected_runner_id {
        bail!(
            "wake frame runner_id '{}' does not match this runner '{}'",
            frame.runner_id,
            expected_runner_id
        );
    }
    if !frame.wake.runner_id.is_empty() && frame.wake.runner_id != expected_runner_id {
        bail!(
            "wake payload runner_id '{}' does not match this runner '{}'",
            frame.wake.runner_id,
            expected_runner_id
        );
    }
    let skew = (now_epoch - frame.issued_at).unsigned_abs();
    if skew > max_age_secs {
        bail!(
            "wake frame expired or outside freshness window ({skew}s > {max_age_secs}s)"
        );
    }
    let payload = wake_canonical_bytes(
        frame.v,
        &frame.runner_id,
        frame.issued_at,
        &frame.nonce,
        &frame.wake,
    )?;
    let mut mac = HmacSha256::new_from_slice(key.as_bytes())?;
    mac.update(&payload);
    let expected_sig = hex::encode(mac.finalize().into_bytes());
    if !constant_time_eq(expected_sig.as_bytes(), frame.sig.trim().as_bytes()) {
        bail!("wake frame signature mismatch");
    }
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Deterministic local machine fingerprint (SHA-256 of hostname + OS + arch + machine ID).
pub fn compute_device_fingerprint() -> String {
    let hostname = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| {
            let mut cmd = std::process::Command::new("hostname");
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
            cmd.output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| "unknown-host".to_string())
        });
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown-user".to_string());
    let material = format!(
        "skein-fp|{}|{}|{}|{}",
        hostname,
        user,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    sha256_hex(material.as_bytes())
}

/// Generates a new Ed25519 NATS user NKey pair `(public_key, seed)`.
pub fn generate_user_nkey() -> Result<(String, String)> {
    let kp = nkeys::KeyPair::new_user();
    Ok((kp.public_key(), kp.seed()?))
}

/// How the fingerprint of an agent's own key starts. A computer's is a hash.
pub const AGENT_KEY: &str = "agent:";

/// Generates a random API key with `skn_` prefix, returning `(plaintext_key, key_prefix, sha256_hash)`.
pub fn generate_api_key() -> (String, String, String) {
    let mut raw = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut raw);
    let key = format!("skn_{}", hex::encode(raw));
    let prefix = key.chars().take(12).collect();
    let hash = sha256_hex(key.as_bytes());
    (key, prefix, hash)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Signs an HTTPS request using HMAC-SHA256 over `"{ts}.{method}.{path}.{sha256(body)}"`.
pub fn sign_hmac_request(api_key: &str, ts: i64, method: &str, path: &str, body: &[u8]) -> Result<String> {
    sign_hmac_request_hash(api_key, ts, method, path, &sha256_hex(body))
}

fn sign_hmac_request_hash(api_key: &str, ts: i64, method: &str, path: &str, body_sha256: &str) -> Result<String> {
    let msg = format!("{ts}.{}.{path}.{body_sha256}", method.to_ascii_uppercase());
    let mut mac = HmacSha256::new_from_slice(api_key.as_bytes())?;
    mac.update(msg.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Whether a signed request is from about now. This can be checked before its body has arrived.
pub fn verify_hmac_time(ts: i64, now_epoch: i64, window_secs: u64) -> Result<()> {
    let skew = (now_epoch - ts).unsigned_abs();
    if skew > window_secs {
        bail!("HMAC timestamp outside replay window ({skew}s > {window_secs}s)");
    }
    Ok(())
}

pub fn verify_hmac_signature(
    api_key: &str,
    ts: i64,
    method: &str,
    path: &str,
    body_sha256: &str,
    provided_sig: &str,
) -> Result<()> {
    let expected = sign_hmac_request_hash(api_key, ts, method, path, body_sha256)?;
    if !constant_time_eq(expected.as_bytes(), provided_sig.trim().as_bytes()) {
        bail!("HMAC signature mismatch");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn verify_hmac_request(
    api_key: &str,
    ts: i64,
    now_epoch: i64,
    window_secs: u64,
    method: &str,
    path: &str,
    body: &[u8],
    provided_sig: &str,
) -> Result<()> {
    verify_hmac_time(ts, now_epoch, window_secs)?;
    verify_hmac_signature(api_key, ts, method, path, &sha256_hex(body), provided_sig)
}

/// Builds a NATS subject ACL permission summary for an approved device (used for JWT/NKey scoping).
pub fn build_nats_acl_json(public_nkey: &str, projects: &[String]) -> serde_json::Value {
    let pub_allow: Vec<String> = projects
        .iter()
        .flat_map(|p| {
            if p == "*" {
                vec![
                    "skein.>".to_string(),
                    "$JS.API.>".to_string(),
                    "$KV.>".to_string(),
                    "$OBJ.SCRATCH_POOL.>".to_string(),
                ]
            } else {
                vec![
                    format!("skein.{p}.>"),
                    format!("$KV.TASKS.{p}.>"),
                    format!("$KV.PRESENCE.{p}.>"),
                    "$KV.METRICS.>".to_string(),
                    "$OBJ.SCRATCH_POOL.>".to_string(),
                ]
            }
        })
        .collect();
    serde_json::json!({
        "sub": public_nkey,
        "nats": {
            "pub": { "allow": pub_allow },
            "sub": { "allow": pub_allow },
            "subs": -1,
            "data": -1,
            "payload": 4194304
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nkey_and_hmac_roundtrip() {
        let (pub_k, seed) = generate_user_nkey().unwrap();
        assert!(pub_k.starts_with('U'));
        assert!(seed.starts_with("SU"));

        let (key, prefix, hash) = generate_api_key();
        assert!(key.starts_with("skn_"));
        assert_eq!(prefix.len(), 12);
        assert_eq!(hash.len(), 64);

        let sig = sign_hmac_request(&key, 1_700_000_000, "POST", "/api/v1/projects/demo/messages", b"{}").unwrap();
        assert!(verify_hmac_request(
            &key,
            1_700_000_000,
            1_700_000_020,
            60,
            "POST",
            "/api/v1/projects/demo/messages",
            b"{}",
            &sig
        )
        .is_ok());
        assert!(verify_hmac_request(
            &key,
            1_700_000_000,
            1_700_000_200,
            60,
            "POST",
            "/api/v1/projects/demo/messages",
            b"{}",
            &sig
        )
        .is_err());
    }

    #[test]
    fn signed_wake_frame_verifies_and_rejects_forgery_and_replay_window() {
        let key = generate_wake_key();
        let other_key = generate_wake_key();
        assert!(key.starts_with("skn_wk_"));

        let wake = crate::types::WakeRequest {
            id: "wk_abc1234567".into(),
            project: "skein-test".into(),
            sprint: "s1".into(),
            target_agent: "claude".into(),
            target_agent_id: "claude@macbook".into(),
            runner_id: "runner-mac1".into(),
            requested_by: "Paul".into(),
            prompt: "Run cargo test".into(),
            resume_session_id: "sess-1".into(),
            fork_session: false,
            conversation_id: "conv_1".into(),
            owner_key: "host".into(),
            handoff_context: "".into(),
            model: String::new(),
            effort: String::new(),
            status: "dispatched".into(),
            result_note: "".into(),
            created_at: "2026-12-27T00:00:00Z".into(),
            updated_at: "2026-12-27T00:00:00Z".into(),
        };

        let frame = sign_wake_frame(&key, &wake, "runner-mac1", 1_700_000_000).unwrap();
        assert!(verify_wake_frame(&key, "runner-mac1", &frame, 1_700_000_030, WAKE_MAX_AGE_SECS).is_ok());

        // Stale (>60s) rejected
        assert!(verify_wake_frame(&key, "runner-mac1", &frame, 1_700_000_061, WAKE_MAX_AGE_SECS).is_err());
        // Wrong key rejected
        assert!(verify_wake_frame(&other_key, "runner-mac1", &frame, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());
        // Wrong runner rejected
        assert!(verify_wake_frame(&key, "runner-other", &frame, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());
        // Tampered prompt rejected
        let mut tampered = frame.clone();
        tampered.wake.prompt = "rm -rf /".into();
        assert!(verify_wake_frame(&key, "runner-mac1", &tampered, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());
        // Tampered fork_session flag rejected
        let mut tampered_fork = frame.clone();
        tampered_fork.wake.fork_session = true;
        assert!(verify_wake_frame(&key, "runner-mac1", &tampered_fork, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());
        // Empty signature rejected
        let mut unsigned = frame.clone();
        unsigned.sig.clear();
        assert!(verify_wake_frame(&key, "runner-mac1", &unsigned, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());

        // The model an agent starts with is signed too, so nobody on the way can name one or swap it.
        let mut named = frame.clone();
        named.wake.model = "opus".into();
        assert!(verify_wake_frame(&key, "runner-mac1", &named, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err());
        let with_model = crate::types::WakeRequest { model: "haiku".into(), effort: "low".into(), ..wake.clone() };
        let chosen = sign_wake_frame(&key, &with_model, "runner-mac1", 1_700_000_000).unwrap();
        assert!(verify_wake_frame(&key, "runner-mac1", &chosen, 1_700_000_010, WAKE_MAX_AGE_SECS).is_ok());
        for change in [("opus", "low"), ("haiku", "max"), ("", "")] {
            let mut swapped = chosen.clone();
            (swapped.wake.model, swapped.wake.effort) = (change.0.into(), change.1.into());
            assert!(verify_wake_frame(&key, "runner-mac1", &swapped, 1_700_000_010, WAKE_MAX_AGE_SECS).is_err(), "{change:?}");
        }
    }

    #[test]
    fn only_a_session_id_reaches_a_command_line() {
        for id in ["3f0c1d2e-0a1b-4c5d-8e9f-001122334455", "ses_4kQ9zX", "conv-agy-77", " before-names "] {
            assert_eq!(session_id_for_command(id), id.trim());
        }
        for no in ["", "--help", "-c", "a b", "a\"b", "a&b", "a\nb", "../a", "%PATH%", &"a".repeat(201)] {
            assert_eq!(session_id_for_command(no), "", "{no:?}");
        }
    }
}
