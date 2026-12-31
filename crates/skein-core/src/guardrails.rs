use regex::Regex;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use crate::config::{WireConfig, WireTier};
use crate::types::PlanSection;

/// Counts BPE tokens accurately using cl100k_base (with fast fallback).
pub fn count_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    static BPE: OnceLock<Option<tiktoken_rs::CoreBPE>> = OnceLock::new();
    let bpe = BPE.get_or_init(|| tiktoken_rs::cl100k_base().ok());
    if let Some(enc) = bpe {
        enc.encode_ordinary(text).len() as u64
    } else {
        ((text.len() as f64) / 3.8).ceil() as u64
    }
}

/// Strips `<private>...</private>` blocks and redacts common secret patterns before persistence or NATS publish.
/// Takes out every <private> block together with the blocks inside it. One that is never closed goes on to the end.
fn strip_private(input: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"(?i)<\s*(/?)\s*private\s*>").unwrap());
    let (mut out, mut kept, mut depth) = (String::new(), 0, 0);
    for m in tag.captures_iter(input) {
        let whole = m.get(0).unwrap();
        if m[1].is_empty() {
            if depth == 0 {
                out.push_str(&input[kept..whole.start()]);
                out.push_str(PRIVATE);
            }
            depth += 1;
        } else if depth > 0 {
            depth -= 1;
            kept = whole.end();
        }
    }
    if depth > 0 {
        return out;
    }
    out + &input[kept..]
}

/// Stands where a <private> block was.
pub const PRIVATE: &str = "[REDACTED:PRIVATE]";

/// Removes secrets and private blocks from every text in an event, and cuts long texts.
pub fn tidy_event(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(s) => *s = redact_sensitive(s).chars().take(4000).collect(),
        Value::Array(items) => items.iter_mut().for_each(tidy_event),
        Value::Object(map) => map.values_mut().for_each(tidy_event),
        _ => {}
    }
}

pub fn redact_sensitive(input: &str) -> String {
    static SECRET_PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();

    let mut out = strip_private(input);

    let patterns = SECRET_PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
                "[REDACTED:PRIVATE_KEY]",
            ),
            (
                Regex::new(r"\bsk-(?:proj-|ant-api\d+-)?[A-Za-z0-9_\-]{20,}\b").unwrap(),
                "[REDACTED:API_KEY]",
            ),
            // Skein's own: the key of a computer is `skn_` and hex, with no word in between.
            (
                Regex::new(r"\bskn_[A-Za-z0-9_]{16,}\b").unwrap(),
                "[REDACTED:SKEIN_KEY]",
            ),
            (
                Regex::new(r"(?i)\bSKN-RK(?:-[A-Z0-9]{4}){6}\b").unwrap(),
                "[REDACTED:SKEIN_KEY]",
            ),
            (
                Regex::new(r"\b(?:(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{24,}|github_pat_[A-Za-z0-9_]{22,})\b").unwrap(),
                "[REDACTED:GH_TOKEN]",
            ),
            (
                Regex::new(r"\b(?:(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{10,}|whsec_[A-Za-z0-9]{16,}|xox[abeprs]-[A-Za-z0-9\-]{10,})").unwrap(),
                "[REDACTED:API_KEY]",
            ),
            (
                Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
                "[REDACTED:AWS_KEY]",
            ),
            (
                Regex::new(r"\bAIza[0-9A-Za-z\-_]{35}\b").unwrap(),
                "[REDACTED:GCP_KEY]",
            ),
            (
                Regex::new(r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\b").unwrap(),
                "[REDACTED:JWT]",
            ),
            (
                Regex::new(r"\b([Bb]earer)\s+[A-Za-z0-9._~+/=\-]{16,}").unwrap(),
                "$1 [REDACTED]",
            ),
            // The password in an address: `postgres://name:password@host`.
            (
                Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://[^\s:/@]+):[^\s@/]+@").unwrap(),
                "$1:[REDACTED]@",
            ),
            // A name that ends in one of these words (`DB_PASSWORD`, `access_token`, `"password"`), or goes on to a key
            // (`SECRET_ACCESS_KEY`), then a value. `tokenizer`, `api_key_env` and `secret_name` hold no secret and stay.
            (
                Regex::new(
                    r"(?i)\b([A-Za-z0-9_\-]*(?:api[_-]?key|secret|password|passwd|token|authorization)(?:[_-](?:[A-Za-z0-9]+[_-])*key(?:[_-]base)?)?)['\x22]?\s*[:=]\s*['\x22]?([A-Za-z0-9_\-\.\/+=]{12,})['\x22]?",
                )
                .unwrap(),
                "$1=[REDACTED]",
            ),
        ]
    });

    for (re, replacement) in patterns {
        out = re.replace_all(&out, *replacement).into_owned();
    }
    out
}

/// Checks if a file path matches any ignored secret glob (e.g. `.env*`, `*.pem`, `*.key`, `id_rsa*`).
pub fn is_ignored_path(path: &str, ignore_globs: &[String]) -> bool {
    let fname = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    for glob in ignore_globs {
        if simple_glob_match(glob, fname) || simple_glob_match(glob, path) {
            return true;
        }
    }
    false
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p = pattern.to_ascii_lowercase();
    let t = text.to_ascii_lowercase();
    if p == "*" {
        return true;
    }
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return t == p;
    }
    let mut idx = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            if !t.starts_with(part) {
                return false;
            }
            idx = part.len();
        } else if i == parts.len() - 1 {
            if !t[idx..].ends_with(part) {
                return false;
            }
            return true;
        } else if let Some(pos) = t[idx..].find(part) {
            idx += pos + part.len();
        } else {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardrailOutcome {
    Allow {
        text: String,
        tokens_actual: u64,
        baseline_tokens: u64,
    },
    SpillToScratch {
        stub_prefix: String,
        full_body: String,
        raw_tokens: u64,
    },
    Reject {
        code: &'static str,
        message: String,
        limit: usize,
    },
}

/// Enforces Wire Tier length/permission boundaries before a message hits NATS.
pub fn evaluate_wire_guardrail(
    raw_text: &str,
    tier: WireTier,
    sender_type: &str,
    allow_t3: bool,
    auto_spill: bool,
    tag: &str,
    task_id: Option<&str>,
) -> GuardrailOutcome {
    let cleaned = redact_sensitive(raw_text).trim().to_string();
    if tier == WireTier::T3 && sender_type != "human" && !allow_t3 {
        return GuardrailOutcome::Reject {
            code: "ERR:TIER_FORBIDDEN",
            message: "T3 FULL mode requires human sender or allow_t3 capability".to_string(),
            limit: WireTier::T2.max_chars(),
        };
    }

    let limit = tier.max_chars();
    let char_count = cleaned.chars().count();
    let raw_tokens = count_tokens(&cleaned);

    if char_count <= limit {
        // v1 empirical baseline average is ~200 tokens per verbose prose handoff.
        // We only credit wire compression when the message is meaningfully tighter than baseline
        // (or actual pre-spill vs stub when spilled).
        let baseline_tokens = match tier {
            WireTier::T0 | WireTier::T1 => raw_tokens.max(157), // v1 median=157 tok
            WireTier::T2 => raw_tokens.max(200),
            WireTier::T3 => raw_tokens,
        };
        return GuardrailOutcome::Allow {
            text: cleaned,
            tokens_actual: raw_tokens,
            baseline_tokens,
        };
    }

    if auto_spill && sender_type != "human" {
        let mut prefix = String::new();
        if !tag.is_empty() {
            prefix.push('[');
            prefix.push_str(&tag.to_ascii_uppercase());
            prefix.push_str("] ");
        }
        if let Some(tid) = task_id {
            if !tid.is_empty() {
                prefix.push_str(tid);
                prefix.push(' ');
            }
        }
        return GuardrailOutcome::SpillToScratch {
            stub_prefix: prefix,
            full_body: cleaned,
            raw_tokens,
        };
    }

    GuardrailOutcome::Reject {
        code: "ERR:MAX_CHARS",
        message: format!(
            "payload length {} exceeds {} ({}) limit of {} chars; offload to scratch pool",
            char_count,
            tier.as_str(),
            tier.label(),
            limit
        ),
        limit,
    }
}

/// Builds a concise wire stub when an oversized body spills into SCRATCH_POOL.
pub fn build_spill_stub(prefix: &str, handle: &str, bytes: usize, tier: WireTier) -> String {
    let stub = format!("{prefix}body:{handle} ({bytes}B spilled)");
    let max = tier.max_chars();
    if stub.chars().count() <= max {
        stub
    } else {
        stub.chars().take(max).collect()
    }
}

/// Per-agent sliding-window rate & token circuit breaker to halt runaway agent chatter loops.
#[derive(Debug)]
pub struct CircuitBreaker {
    limits: RwLock<Limits>,
    state: Mutex<HashMap<String, AgentWindow>>,
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    max_msgs_5min: u32,
    max_tokens_hour: u64,
    cooldown: Duration,
}

impl From<&WireConfig> for Limits {
    fn from(cfg: &WireConfig) -> Self {
        Self {
            max_msgs_5min: cfg.max_msgs_per_5min.max(1),
            max_tokens_hour: cfg.max_tokens_per_hour.max(50),
            cooldown: Duration::from_secs(cfg.cooldown_secs.max(5)),
        }
    }
}

#[derive(Debug, Default)]
struct AgentWindow {
    msg_times: VecDeque<Instant>,
    token_events: VecDeque<(Instant, u64)>,
    open_until: Option<Instant>,
}

impl CircuitBreaker {
    pub fn from_config(cfg: &WireConfig) -> Self {
        Self { limits: RwLock::new(cfg.into()), state: Mutex::new(HashMap::new()) }
    }

    /// New limits count from the next message on.
    pub fn set_limits(&self, cfg: &WireConfig) {
        *self.limits.write().unwrap() = cfg.into();
    }

    /// Checks and records an agent message; returns `Err(cooldown_secs_remaining)` if tripped.
    pub fn check_and_record(&self, agent_id: &str, tokens: u64) -> Result<(), u64> {
        let now = Instant::now();
        let limits = *self.limits.read().unwrap();
        let mut map = self.state.lock().unwrap();
        let entry = map.entry(agent_id.to_ascii_lowercase()).or_default();

        if let Some(until) = entry.open_until {
            if now < until {
                return Err(until.saturating_duration_since(now).as_secs().max(1));
            }
            entry.open_until = None;
        }

        let five_min = Duration::from_secs(300);
        while let Some(&front) = entry.msg_times.front() {
            if now.saturating_duration_since(front) > five_min {
                entry.msg_times.pop_front();
            } else {
                break;
            }
        }

        let one_hour = Duration::from_secs(3600);
        while let Some(&(ts, _)) = entry.token_events.front() {
            if now.saturating_duration_since(ts) > one_hour {
                entry.token_events.pop_front();
            } else {
                break;
            }
        }

        let hourly_tokens: u64 = entry.token_events.iter().map(|(_, t)| *t).sum();
        if entry.msg_times.len() as u32 >= limits.max_msgs_5min
            || hourly_tokens.saturating_add(tokens) > limits.max_tokens_hour
        {
            entry.open_until = Some(now + limits.cooldown);
            return Err(limits.cooldown.as_secs());
        }

        entry.msg_times.push_back(now);
        entry.token_events.push_back((now, tokens));
        Ok(())
    }
}

/// Parses Markdown into TOC sections with clean slugs & token estimates for progressive plan reading.
pub fn parse_markdown_sections(md: &str) -> Vec<PlanSection> {
    let mut sections: Vec<PlanSection> = Vec::new();
    let mut current_heading = "Overview".to_string();
    let mut current_level: u8 = 1;
    let mut current_slug = "overview".to_string();
    let mut buf = String::new();
    let mut slug_counts: HashMap<String, usize> = HashMap::new();
    let mut in_fence = false;

    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence && line.starts_with('#') {
            let hashes = line.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && line.as_bytes().get(hashes) == Some(&b' ') {
                if !buf.trim().is_empty() || !sections.is_empty() {
                    let body = buf.trim().to_string();
                    let est = count_tokens(&body);
                    sections.push(PlanSection {
                        slug: current_slug.clone(),
                        level: current_level,
                        heading: current_heading.clone(),
                        est_tokens: est,
                        content: Some(body),
                    });
                    buf.clear();
                }
                let heading = line[hashes + 1..].trim().to_string();
                let base_slug = slugify(&heading);
                let count = slug_counts.entry(base_slug.clone()).or_insert(0);
                *count += 1;
                current_slug = if *count == 1 {
                    base_slug
                } else {
                    format!("{base_slug}-{count}")
                };
                current_level = hashes as u8;
                current_heading = heading;
                continue;
            }
        }
        buf.push_str(line);
        buf.push('\n');
    }

    let tail = buf.trim().to_string();
    if !tail.is_empty() || sections.is_empty() {
        let est = count_tokens(&tail);
        sections.push(PlanSection {
            slug: current_slug,
            level: current_level,
            heading: current_heading,
            est_tokens: est,
            content: Some(tail),
        });
    }
    sections
}

pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "section".to_string()
    } else {
        trimmed
    }
}

pub fn preview_words(text: &str, max_words: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() <= max_words {
        words.join(" ")
    } else {
        format!("{}…", words[..max_words].join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_block_goes_with_everything_inside() {
        for (input, want) in [
            ("a <private>b</private> c", "a [REDACTED:PRIVATE] c"),
            ("a <Private>b <private>c</private> d</PRIVATE> e", "a [REDACTED:PRIVATE] e"),
            ("a <private>b <private>c</private> d", "a [REDACTED:PRIVATE]"),
            ("a <private>b, and the end is missing", "a [REDACTED:PRIVATE]"),
            ("a < private >b</ Private\n> c", "a [REDACTED:PRIVATE] c"),
            ("a <private>b</private> c <private>d", "a [REDACTED:PRIVATE] c [REDACTED:PRIVATE]"),
            ("Vec<PrivateKey> and <private-key> stay", "Vec<PrivateKey> and <private-key> stay"),
            ("<private>x</private><private>\n</private>", "[REDACTED:PRIVATE][REDACTED:PRIVATE]"),
            ("the <private> tag, and </private> closes it", "the [REDACTED:PRIVATE] closes it"),
            ("only </private> alone", "only </private> alone"),
        ] {
            assert_eq!(redact_sensitive(input), want);
        }
    }

    #[test]
    fn private_and_secret_redaction_works() {
        let raw = "hello <private>my secret password</private> key sk-proj-abcdefghijklmnopqrstuvwxyz123456 end";
        let scrubbed = redact_sensitive(raw);
        assert!(!scrubbed.contains("my secret password"));
        assert!(!scrubbed.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(scrubbed.contains("[REDACTED:PRIVATE]"));
        assert!(scrubbed.contains("[REDACTED:API_KEY]"));
    }

    #[test]
    fn keys_of_skein_and_of_other_services_go() {
        for (input, gone) in [
            ("claude mcp add skein --header 'X-Skein-Key: skn_0123456789abcdef0123456789abcdef0123456789abcdef'", "skn_0123"),
            ("wake key skn_wk_0123456789abcdef0123456789abcdef", "skn_wk_0123"),
            ("https://hub.example/watch#skn_watch_0123456789abcdef0123456789abcdef", "skn_watch_0123"),
            ("My recovery key is SKN-RK-AB12-CD34-EF56-GH78-JK90-MN12", "AB12-CD34"),
            ("typed small: skn-rk-ab12-cd34-ef56-gh78-jk90-mn12", "ab12-cd34"),
            ("curl -H 'Authorization: Bearer 9f8e7d6c5b4a39281706f5e4d3c2b1a0ffeeddcc' https://api.example", "9f8e7d6c5b4a"),
            ("export STRIPE_SECRET_KEY=sk_live_AUDITFAKE00000000000000", "AUDITFAKE0000"),
            ("DB_PASSWORD=hunter2hunter2hunter2 ./start", "hunter2hunter2"),
            (r#"{"password": "correct-horse-battery"}"#, "correct-horse"),
            (r#"{"access_token":"0123456789abcdefghij"}"#, "0123456789abc"),
            ("psql postgres://app:Sup3rS3cretPw@db.internal:5432/prod", "Sup3rS3cretPw"),
            ("git push with github_pat_11AUDITFAKE00000000000000_abcdefghijklmnop", "11AUDITFAKE"),
            ("SLACK=xoxb-000000000000-AUDITFAKEAUDITFAKE", "AUDITFAKEAUDIT"),
            ("whsec_AUDITFAKEAUDITFAKE0000", "AUDITFAKEAUDIT"),
            ("AWS_SECRET_ACCESS_KEY=wJalrAUDITFAKE/bPxRfiCY", "wJalrAUDIT"),
            ("SECRET_KEY_BASE: 0a1b2c3d4e5f0a1b2c3d", "0a1b2c3d"),
        ] {
            let out = redact_sensitive(input);
            assert!(!out.contains(gone), "{input} became {out}");
        }
        // What people write every day stays as it is.
        for same in [
            "max_tokens: 100000000000000 and the tokenizer = cl100k_base_long_name",
            "the skill sk_ab12cd34 and the short skn_abc",
            "open https://example.com:8080/a@b and http://localhost:3000/@you",
            "The bearer of the message, Bearer in mind, token by token: secret santa",
            "git@github.com:paulsperfectpc/Skein.git",
            "password: string; token?: string",
            "api_key_env = ANTHROPIC_API_KEY, secret_name: production-database, token_file=/run/skein/token",
        ] {
            assert_eq!(redact_sensitive(same), same);
        }
    }

    #[test]
    fn wire_guardrail_spills_oversized_agent_posts() {
        let long_msg = "x ".repeat(400);
        let outcome = evaluate_wire_guardrail(
            &long_msg,
            WireTier::T1,
            "agent",
            false,
            true,
            "HANDOFF",
            Some("S02"),
        );
        match outcome {
            GuardrailOutcome::SpillToScratch { stub_prefix, .. } => {
                assert!(stub_prefix.contains("[HANDOFF]"));
                assert!(stub_prefix.contains("S02"));
            }
            other => panic!("expected spill, got {other:?}"),
        }
    }

    #[test]
    fn circuit_breaker_trips_on_chatter_loop() {
        let cfg = WireConfig {
            max_msgs_per_5min: 2,
            max_tokens_per_hour: 1000,
            cooldown_secs: 30,
            ..Default::default()
        };
        let cb = CircuitBreaker::from_config(&cfg);
        assert!(cb.check_and_record("agent-a", 10).is_ok());
        assert!(cb.check_and_record("agent-a", 10).is_ok());
        assert!(cb.check_and_record("agent-a", 10).is_err());
    }

    #[test]
    fn markdown_toc_extracts_sections() {
        let md = "# Title\nIntro text.\n## Architecture\nNATS details.\n## Security\nNKeys.\n";
        let secs = parse_markdown_sections(md);
        assert_eq!(secs.len(), 3);
        assert_eq!(secs[1].slug, "architecture");
        assert_eq!(secs[2].slug, "security");
    }
}
