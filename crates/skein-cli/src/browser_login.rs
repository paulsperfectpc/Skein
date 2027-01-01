//! `skein login` without a code: the person signs in with the browser, and the page of the Hub hands
//! a one-time code to this program. The code only ever goes to 127.0.0.1, so nobody can use a link
//! to get a computer of their own connected.

use anyhow::{bail, Context, Result};
use reqwest::Url;
use skein_core::security::constant_time_eq;
use std::net::Ipv4Addr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// Here people pick one of the Hubs of their Skein account.
const PORTAL: &str = "https://app.skein.chat/connect";
/// As long as a one-time code is good.
const PATIENCE: Duration = Duration::from_secs(600);

/// The address of the Hub and a one-time code for `run_computer_login`.
pub async fn sign_in(hub: Option<&str>) -> Result<(String, String)> {
    crate::runner::refuse_for_woken_agents()?;
    let hub = hub.map(with_scheme);
    if let Some(hub) = &hub {
        check(hub).await?;
    }
    if !has_browser() {
        bail!(
            "there is no browser on this computer. Open your Skein on another one, get a one-time code under \
             Settings, Computers, and run: skein login {} <code>",
            hub.as_deref().unwrap_or("<address>")
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let (state, _) = skein_core::auth::generate_session_token();
    let page = hub.as_ref().map_or_else(|| PORTAL.to_string(), |h| format!("{h}/connect-computer"));
    let port = listener.local_addr()?.port().to_string();
    let name = crate::computer_name();
    let url = Url::parse_with_params(&page, [("port", port.as_str()), ("state", &state), ("name", &name)])?;
    println!("Your browser opens now. Press \"Connect this computer\" there.\nNothing opened? Paste this into a browser on this computer:\n\n  {url}\n");
    open_in_browser(&url);

    let answer = tokio::time::timeout(PATIENCE, wait_for_answer(listener, state))
        .await
        .context("nobody pressed \"Connect this computer\" within 10 minutes. Run the command again")??;
    let Answer::Code { hub: from, code } = answer else {
        bail!("you pressed \"Do not connect\" in the browser. Nothing was changed");
    };
    let hub = match (hub, from) {
        (Some(typed), _) => typed,
        (None, Some(from)) => {
            use std::io::IsTerminal;
            let terminal = std::io::stdin().is_terminal();
            confirm(&from, &name, terminal, || {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                line
            })?;
            from
        }
        (None, None) => bail!("the browser did not say which Skein you picked. Run: skein login <address>"),
    };
    Ok((hub, code))
}

/// Nobody typed this address: it came back from the browser. The secret that guards the answer is in the address that
/// the browser was opened with, and on a computer with several accounts another one can read that for a moment and
/// answer first, with a Hub of its own. So the person says yes to the address before the code is used.
fn confirm(hub: &str, name: &str, terminal: bool, read_line: impl FnOnce() -> String) -> Result<()> {
    if !terminal {
        bail!("the browser picked {hub}. Nobody is here to say that this is your Skein, so nothing was changed. Run: skein login {hub}");
    }
    eprint!("Connecting to {hub} as {name}. Is that your Skein? [y/N] ");
    let said = read_line().trim().to_ascii_lowercase();
    if said != "y" && said != "yes" {
        bail!("nothing was changed. If {hub} is your Skein after all, run: skein login {hub}");
    }
    Ok(())
}

/// The addresses of a home or office network, and those of Tailscale.
fn is_private(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || (a == 100 && (64..128).contains(&b))
}

/// People type `skein.example.com`. Only at home a Hub has no certificate.
pub fn with_scheme(typed: &str) -> String {
    let typed = typed.trim().trim_end_matches('/');
    if typed.contains("://") {
        return typed.to_string();
    }
    let host = typed.split([':', '/']).next().unwrap_or_default();
    let at_home = host == "localhost" || host.ends_with(".local") || host.parse().is_ok_and(is_private);
    format!("{}://{typed}", if at_home { "http" } else { "https" })
}

async fn check(hub: &str) -> Result<()> {
    // A Hub that was asleep takes a while to start.
    let http = reqwest::Client::builder().user_agent(crate::client::USER_AGENT).timeout(Duration::from_secs(60)).build()?;
    let info: serde_json::Value = async { http.get(format!("{hub}/api/v1/info")).send().await?.error_for_status()?.json().await }
        .await
        .with_context(|| {
            format!(
                "no Skein answers at {hub}. Is it running, and is that its address? \
                 `localhost` is always the computer you type this on"
            )
        })?;
    match info["auth"]["state"].as_str() {
        Some("setup") => bail!("this Skein is not set up yet. Open {hub} in your browser first"),
        _ if info["auth"]["connect_page"] == true => Ok(()),
        _ => bail!(
            "this Skein is older than this program and cannot do this in the browser yet. Get a one-time code there \
             under Settings, Computers, and run: skein login {hub} <code>"
        ),
    }
}

/// Over SSH, a browser would open on the wrong computer, if at all.
fn has_browser() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    !set("SSH_CONNECTION") && (!cfg!(target_os = "linux") || set("DISPLAY") || set("WAYLAND_DISPLAY"))
}

fn open_in_browser(url: &Url) {
    use std::process::{Command, Stdio};
    let mut cmd = match std::env::consts::OS {
        "macos" => Command::new("open"),
        "windows" => {
            let mut c = Command::new("rundll32");
            c.arg("url.dll,FileProtocolHandler");
            c
        }
        _ => Command::new("xdg-open"),
    };
    // Without a browser the person still has the address in the terminal.
    let _ = cmd.arg(url.as_str()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

#[derive(Debug, PartialEq)]
enum Answer {
    Code { hub: Option<String>, code: String },
    Refused,
}

async fn wait_for_answer(listener: TcpListener, state: String) -> Result<Answer> {
    let (tx, mut rx) = mpsc::channel(1);
    loop {
        tokio::select! {
            Some(answer) = rx.recv() => return Ok(answer),
            // Browsers open connections ahead of time and leave them silent, so none may hold up the others.
            conn = listener.accept() => {
                let (tx, state) = (tx.clone(), state.clone());
                let (stream, _) = conn?;
                tokio::spawn(async move {
                    if let Ok(Ok(Some(answer))) = tokio::time::timeout(Duration::from_secs(10), talk(stream, &state)).await {
                        let _ = tx.send(answer).await;
                    }
                });
            }
        }
    }
}

async fn talk(mut stream: TcpStream, state: &str) -> Result<Option<Answer>> {
    let mut head = Vec::new();
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut part = [0u8; 2048];
        let n = stream.read(&mut part).await?;
        if n == 0 || head.len() > 16 * 1024 {
            return Ok(None);
        }
        head.extend_from_slice(&part[..n]);
    }
    let answer = read_answer(&String::from_utf8_lossy(&head), state);
    let (status, title, text) = match &answer {
        Some(Answer::Code { .. }) => ("200 OK", "Almost done", "Go back to the terminal window, it goes on there. You can close this tab."),
        Some(Answer::Refused) => ("200 OK", "Not connected", "Nothing was changed on this computer. You can close this tab."),
        None => ("400 Bad Request", "This did not work", "Go back to the terminal window and run the command again."),
    };
    let page = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>{title}</title>\
         <style>:root{{color-scheme:light dark}}body{{font:18px/1.5 system-ui;display:grid;place-content:center;min-height:90vh;margin:24px;text-align:center}}</style>\
         <h1>{title}</h1><p>{text}</p></html>"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Connection: close\r\n\r\n{page}",
        page.len()
    );
    stream.write_all(reply.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(answer)
}

/// Only an answer with our own `state` counts. Everything else on this port is somebody else's.
fn read_answer(head: &str, state: &str) -> Option<Answer> {
    let target = head.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
    if url.path() != "/" {
        return None;
    }
    let get = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if !constant_time_eq(get("state")?.as_bytes(), state.as_bytes()) {
        return None;
    }
    if get("refused").is_some() {
        return Some(Answer::Refused);
    }
    let code = get("code").filter(|c| c.len() <= 32 && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
    let hub = get("hub")
        .and_then(|h| Url::parse(&h).ok())
        .filter(|h| h.scheme() == "https")
        .map(|h| h.origin().ascii_serialization());
    (!code.is_empty()).then_some(Answer::Code { hub, code })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_answer_with_our_state_counts() {
        let read = |target: &str| read_answer(&format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"), "secret");
        let code = |hub: Option<&str>| Some(Answer::Code { hub: hub.map(Into::into), code: "K7QP-2M9X".into() });
        assert_eq!(read("/?code=K7QP-2M9X&state=secret"), code(None));
        assert_eq!(read("/?code=K7QP-2M9X&state=secret&hub=https%3A%2F%2Fa.skein.cloud%2Fx"), code(Some("https://a.skein.cloud")));
        assert_eq!(read("/?code=K7QP-2M9X&state=secret&hub=http%3A%2F%2Fevil.example"), code(None), "never without encryption");
        assert_eq!(read("/?refused=1&state=secret"), Some(Answer::Refused));
        for wrong in [
            "/?code=K7QP-2M9X",
            "/?code=K7QP-2M9X&state=other",
            "/?refused=1&state=other",
            "/?state=secret",
            "/?code=&state=secret",
            "/?code=a%20b&state=secret",
            "/favicon.ico?code=K7QP-2M9X&state=secret",
        ] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
        assert_eq!(read_answer("POST /?code=K7QP-2M9X&state=secret HTTP/1.1\r\n\r\n", "secret"), None);
    }

    #[test]
    fn an_address_that_nobody_typed_needs_a_yes() {
        let hub = "https://fox.skein.cloud";
        for yes in ["y\n", " Yes \n", "YES"] {
            assert!(confirm(hub, "Studio", true, || yes.to_string()).is_ok(), "{yes:?}");
        }
        for no in ["", "\n", "n\n", "maybe\n", "yess\n"] {
            let said = confirm(hub, "Studio", true, || no.to_string()).unwrap_err().to_string();
            assert!(said.contains("nothing was changed") && said.contains("skein login https://fox.skein.cloud"), "{no:?}: {said}");
        }
        // A script, or a program that started this one: nobody can answer, so nobody is asked.
        let said = confirm(hub, "Studio", false, || panic!("asked without a terminal")).unwrap_err().to_string();
        assert!(said.contains("skein login https://fox.skein.cloud"), "{said}");
    }

    #[test]
    fn addresses_people_type() {
        assert_eq!(with_scheme(" my-hub.skein.cloud/ "), "https://my-hub.skein.cloud");
        assert_eq!(with_scheme("localhost:8787"), "http://localhost:8787");
        for home in ["192.168.1.20:8787", "10.0.0.7", "100.101.102.103:8787"] {
            assert_eq!(with_scheme(home), format!("http://{home}"));
        }
        assert_eq!(with_scheme("192.0.2.7:8787"), "https://192.0.2.7:8787", "in the internet the key does not go out readable");
        assert_eq!(with_scheme("http://hub.example"), "http://hub.example");
    }

    #[tokio::test]
    async fn a_silent_connection_and_a_wrong_answer_do_not_end_the_wait() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let at = listener.local_addr().unwrap();
        let waiting = tokio::spawn(wait_for_answer(listener, "secret".into()));
        let _silent = TcpStream::connect(at).await.unwrap();
        let get = |q: &'static str| async move { reqwest::get(format!("http://{at}/?{q}")).await.unwrap() };
        assert_eq!(get("code=AAAA-AAAA&state=wrong").await.status(), 400);
        let good = get("code=K7QP-2M9X&state=secret").await;
        assert_eq!(good.headers()["cache-control"], "no-store");
        assert!(good.text().await.unwrap().contains("Go back to the terminal"));
        assert_eq!(waiting.await.unwrap().unwrap(), Answer::Code { hub: None, code: "K7QP-2M9X".into() });
    }
}
