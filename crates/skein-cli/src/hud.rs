use anyhow::Result;
use crossterm::{
    event::{self, Event, KeyCode},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Gauge, List, ListItem, Paragraph},
    Terminal,
};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use skein_core::config::{format_bytes_human, hub_home_dir};

use crate::client::SkeinClient;

fn metrics_cache_path() -> PathBuf {
    hub_home_dir().join("metrics_cache.json")
}

/// Fast (<5ms cached / 250ms live) Claude Code `statusLine` command (`skein statusline`).
/// Reads Claude Code's JSON stdin payload and appends Skein's live token-savings & BYOM counters.
pub async fn run_statusline(client: &SkeinClient) -> Result<()> {
    if crate::check::is_check_mode() {
        let _ = &client.cfg;
        println!("{}", crate::check::CHECK_OK_LINE);
        return Ok(());
    }
    let mut stdin_buf = String::new();
    {
        use crossterm::tty::IsTty;
        if !io::stdin().is_tty() {
            let _ = io::stdin().read_to_string(&mut stdin_buf);
        }
    }
    let claude_json: Value = serde_json::from_str(stdin_buf.trim()).unwrap_or_else(|_| json!({}));

    let fast_http = reqwest::Client::builder()
        .user_agent(crate::client::USER_AGENT)
        .timeout(Duration::from_millis(250))
        .build()
        .unwrap_or_default();
    let fast_client = SkeinClient {
        cfg: client.cfg.clone(),
        http: fast_http,
    };

    let metrics_path = match client.invite() {
        Some(_) => format!("/api/v1/projects/{}/metrics", client.resolve_project(None)),
        None => "/api/v1/metrics".to_string(),
    };
    let metrics = match fast_client.get_json(&metrics_path).await {
        Ok(val) => {
            if let Some(p) = metrics_cache_path().parent() {
                let _ = std::fs::create_dir_all(p);
            }
            let _ = std::fs::write(metrics_cache_path(), serde_json::to_vec(&val).unwrap_or_default());
            val
        }
        Err(_) => std::fs::read_to_string(metrics_cache_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"connected": false})),
    };

    let connected = metrics["connected"].as_bool().unwrap_or(false);
    let saved = metrics["tokens_saved"].as_u64().unwrap_or(0);
    let saved_pct = metrics["saved_pct"].as_f64().unwrap_or(0.0);
    let prov = metrics["byom_provider"].as_str().unwrap_or("ollama");
    let model = metrics["byom_model"].as_str().unwrap_or("qwen3:4b");
    let primary_mem = metrics["primary_quota_mem_tokens"].as_u64().unwrap_or(0);
    let scratch_used = metrics["scratch_used_bytes"].as_u64().unwrap_or(0);
    let scratch_max = metrics["scratch_max_bytes"]
        .as_u64()
        .unwrap_or(skein_core::DEFAULT_SCRATCH_MAX_BYTES);
    let tasks_done = metrics["tasks_done"].as_u64().unwrap_or(0);
    let tasks_total = metrics["tasks_total"].as_u64().unwrap_or(0);

    let saved_fmt = format_tokens_short(saved);
    let nats_lbl = if connected { "NATS:OK" } else { "HTTP" };

    let mut line = format!(
        "⚡ Skein · {nats_lbl} | Saved: {saved_fmt} ({saved_pct:.0}%) | Mem: {prov}/{model} ({primary_mem} primary tok) | Scratch: {}/{}",
        format_bytes_human(scratch_used),
        format_bytes_human(scratch_max),
    );
    if tasks_total > 0 {
        line.push_str(&format!(" | Tasks: {tasks_done}/{tasks_total}"));
    }
    if let Some(used_pct) = claude_json["context_window"]["used_percentage"].as_f64() {
        line.push_str(&format!(" | Ctx: {used_pct:.0}%"));
    }
    println!("{line}");
    Ok(())
}

/// Live terminal HUD (`skein top [--compact]`) for Codex / Antigravity / tmux split panes.
pub async fn run_top_hud(client: &SkeinClient, project: &str, compact: bool) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut last_fetch = Instant::now() - Duration::from_secs(10);
    let mut metrics = json!({});
    let mut tasks = Vec::<Value>::new();

    let res = loop {
        if last_fetch.elapsed() >= Duration::from_secs(2) {
            if let Ok(m) = client.get_json("/api/v1/metrics").await {
                metrics = m;
            }
            if let Ok(t) = client
                .get_json(&format!("/api/v1/projects/{project}/tasks"))
                .await
            {
                tasks = t["tasks"].as_array().cloned().unwrap_or_default();
            }
            last_fetch = Instant::now();
        }

        terminal.draw(|f| {
            let size = f.area();
            let saved = metrics["tokens_saved"].as_u64().unwrap_or(0);
            let pct = metrics["saved_pct"].as_f64().unwrap_or(0.0);
            let usd = metrics["estimated_usd_saved"].as_f64().unwrap_or(0.0);
            let prov = metrics["byom_provider"].as_str().unwrap_or("ollama");
            let model = metrics["byom_model"].as_str().unwrap_or("qwen3:4b");
            let prim = metrics["primary_quota_mem_tokens"].as_u64().unwrap_or(0);
            let s_used = metrics["scratch_used_bytes"].as_u64().unwrap_or(0);
            let s_max = metrics["scratch_max_bytes"]
                .as_u64()
                .unwrap_or(skein_core::DEFAULT_SCRATCH_MAX_BYTES);
            let done = metrics["tasks_done"].as_u64().unwrap_or(0);
            let total = metrics["tasks_total"].as_u64().unwrap_or(0);

            if compact {
                let text = Line::from(vec![
                    Span::styled(
                        " ⚡ Skein ",
                        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(
                        "| Saved: {} ({pct:.0}%, ~${usd:.2}) | Mem: {prov}/{model} ({prim} primary tok) | Scratch: {}/{} | Tasks: {done}/{total} | q=quit",
                        format_tokens_short(saved),
                        format_bytes_human(s_used),
                        format_bytes_human(s_max)
                    )),
                ]);
                let p = Paragraph::new(text).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Skein Compact HUD (Interwoven agent context)"),
                );
                f.render_widget(p, size);
                return;
            }

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(5),
                    Constraint::Length(3),
                    Constraint::Min(5),
                ])
                .split(size);

            let b_wire = metrics["buckets"]["wire_compression"].as_u64().unwrap_or(0);
            let b_snap = metrics["buckets"]["snapshot_sync"].as_u64().unwrap_or(0);
            let b_mem = metrics["buckets"]["byom_memory_offload"].as_u64().unwrap_or(0);
            let b_scr = metrics["buckets"]["scratch_offload"].as_u64().unwrap_or(0);

            let header = Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(
                        "Skein — Interwoven agent context. ",
                        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("Saved {} ({pct:.1}%, ~${usd:.2})", format_tokens_short(saved)),
                        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(format!(
                    "Buckets → Wire: {} · Snapshot: {} · BYOM Mem ({prov}/{model}): {} ({prim} primary tok) · Scratch: {}",
                    format_tokens_short(b_wire),
                    format_tokens_short(b_snap),
                    format_tokens_short(b_mem),
                    format_tokens_short(b_scr)
                )),
                Line::from(format!(
                    "Project: {project} · Skein: {} · Press 'q' to exit",
                    client.cfg.hub_url
                )),
            ])
            .block(Block::default().borders(Borders::ALL).title("Token Savings Odometer"));
            f.render_widget(header, chunks[0]);

            let ratio = if s_max > 0 {
                ((s_used as f64) / (s_max as f64)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let gauge = Gauge::default()
                .block(Block::default().borders(Borders::ALL).title("Flexible Scratch Pool"))
                .gauge_style(Style::default().fg(Color::Yellow))
                .ratio(ratio)
                .label(format!(
                    "{} / {}",
                    format_bytes_human(s_used),
                    format_bytes_human(s_max)
                ));
            f.render_widget(gauge, chunks[1]);

            let items: Vec<ListItem> = tasks
                .iter()
                .map(|t| {
                    let id = t["id"].as_str().unwrap_or("?");
                    let st = t["status"].as_str().unwrap_or("pending");
                    let owner = t["owner"].as_str().unwrap_or("-");
                    let title = t["title"].as_str().unwrap_or("");
                    let color = match st {
                        "done" => Color::Green,
                        "in_progress" => Color::Cyan,
                        "blocked" => Color::Red,
                        _ => Color::Gray,
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("[{st:11}] "), Style::default().fg(color)),
                        Span::styled(
                            format!("{id:4} "),
                            Style::default().add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(format!("({owner}) {title}")),
                    ]))
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!("Live Tasks ({done}/{total} done)")),
            );
            f.render_widget(list, chunks[2]);
        })?;

        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(k) = event::read()? {
                if matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) {
                    break Ok(());
                }
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}

pub fn format_tokens_short(tok: u64) -> String {
    if tok >= 1_000_000 {
        format!("{:.1}M tok", tok as f64 / 1_000_000.0)
    } else if tok >= 1_000 {
        format!("{:.1}k tok", tok as f64 / 1_000.0)
    } else {
        format!("{tok} tok")
    }
}
