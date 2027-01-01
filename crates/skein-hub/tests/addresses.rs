//! Every place that hands out an address to copy: a prompt, a command, a link. Each has to carry the address the
//! person really uses, in the cloud, behind a proxy, in the home network and over Tailscale, and nobody gets an
//! address into somebody else's prompt with a header they made up.

use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    test_dir::TestDir,
};
use skein_hub::{start_hub, RunningHub};

struct World {
    hub: RunningHub,
    _dir: TestDir,
    http: Client,
    at: String,
    owner: String,
    computer: String,
    guest: String,
}

/// How a call reaches the Hub: the name the proxy (or nobody) put into `Host`, and whether it says the person used HTTPS.
#[derive(Clone, Copy)]
struct Via {
    host: &'static str,
    https: bool,
}

impl World {
    /// One call, as it arrives through `via`. `who`: a header that says who calls.
    async fn call(&self, via: Via, who: (&str, &str), method: &str, path: &str, body: Value) -> (StatusCode, String) {
        let scheme = if via.https { "https" } else { "http" };
        // What a browser adds by itself. It names the address the person typed.
        self.call_from(via, who, method, path, body, ("Origin", &format!("{scheme}://{}", via.host))).await
    }

    /// The same, with one header chosen by the test in place of the browser's `Origin`.
    async fn call_from(&self, via: Via, who: (&str, &str), method: &str, path: &str, body: Value, more: (&str, &str)) -> (StatusCode, String) {
        let mut req = (self.http.request(method.parse().unwrap(), format!("{}{path}", self.at))).header("Host", via.host).header(more.0, more.1).header(who.0, who.1);
        if via.https {
            req = req.header("X-Forwarded-Proto", "https");
        }
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.text().await.unwrap_or_default())
    }

    fn public_url(&self, url: &str) {
        self.hub.state.access_shield.policy.write().unwrap().public_url = url.to_string();
    }

    /// Everything the owner, their own agent and a guest are handed, by the place it comes from.
    async fn handed_out(&self, via: Via) -> Vec<(&'static str, String)> {
        let owner = ("Cookie", self.owner.as_str());
        let agent = ("X-Skein-Key", self.computer.as_str());
        let guest = ("X-Skein-Invite", self.guest.as_str());
        let invite = json!({"label": "Friend", "max_uses": 1, "scopes": {"can_read_board": true}});
        let mut all = Vec::new();
        for (place, who, method, path, body) in [
            ("the command to connect a computer", owner, "POST", "/api/v1/computers/code", json!({})),
            ("the settings for a desktop app", owner, "POST", "/api/v1/computers/code", json!({"project": "garden", "key": true})),
            ("the links for a friend", owner, "POST", "/api/v1/projects/garden/invites", invite),
            ("the link for viewers", owner, "PATCH", "/api/v1/projects/garden/viewer", json!({"enabled": true, "rotate_token": true})),
            ("the connect address in the list of agents", owner, "GET", "/api/v1/projects/garden/handshakes", Value::Null),
            ("the prompt for the owner's agent", agent, "GET", "/connect?project=garden", Value::Null),
            ("the prompt for a friend's agent", guest, "GET", "/connect", Value::Null),
        ] {
            let (status, text) = self.call(via, who, method, path, body).await;
            all.push((place, format!("{} {text}", status.as_u16())));
        }
        all
    }
}

async fn world() -> World {
    let dir = TestDir::new("addresses");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "none".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let at = format!("http://{}", hub.addr);
    let http = Client::new();
    let pw = hash_password("owner-test-password").unwrap();
    let owner = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, session) = hub.state.db.create_web_session(&owner.id, "test", "127.0.0.1").unwrap();
    // A browser keeps the session under one name over HTTPS and under another without. These calls come both ways.
    let owner = format!("skein_session={session}; __Host-skein_session={session}");
    let send = |method: &str, path: &str, who: (&str, String), body: Value| {
        let req = http.request(method.parse().unwrap(), format!("{at}{path}")).header("Origin", &at).header(who.0, who.1).json(&body);
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    send("POST", "/api/v1/projects", ("Cookie", owner.clone()), json!({"slug": "garden", "name": "Garden"})).await;
    let code = send("POST", "/api/v1/computers/code", ("Cookie", owner.clone()), json!({})).await;
    let connect = json!({"code": code["code"], "name": "Studio", "device_fp": "aaaaaaaaaa11", "agents": ["claude"], "projects": [{"slug": "garden", "can_edit": false}]});
    let computer = send("POST", "/api/v1/computers/connect", ("X-Test", "1".into()), connect).await["api_key"].as_str().unwrap().to_string();
    let scopes = json!({"can_read_board": true, "can_post_board": true});
    let guest = send("POST", "/api/v1/projects/garden/invites", ("Cookie", owner.clone()), json!({"label": "Robin", "max_uses": 5, "scopes": scopes})).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    World { hub, _dir: dir, http, at, owner, computer, guest }
}

/// Every place carries `right`, and none carries `wrong`.
fn all_say(handed: &[(&str, String)], right: &str, wrong: &[&str], why: &str) {
    for (place, text) in handed {
        assert!(text.starts_with('2'), "{why}: {place} was refused: {text}");
        assert!(text.contains(right), "{why}: {place} does not carry {right}: {text}");
        for no in wrong {
            assert!(!text.contains(no), "{why}: {place} carries {no}: {text}");
        }
    }
}

#[tokio::test]
async fn every_prompt_and_link_carries_the_address_the_person_really_uses() {
    let w = world().await;
    let public = "https://quiet-otter.example.com";

    // Skein Cloud: the Hub has its own name, and every call comes in under it.
    w.public_url(public);
    let handed = w.handed_out(Via { host: "quiet-otter.example.com", https: true }).await;
    all_say(&handed, public, &["http://quiet-otter", "127.0.0.1"], "in the cloud");

    // Behind a proxy that calls the Hub by a name of its own. That name is in nobody's browser.
    for inner in ["hub.internal", "skein-hub:8787"] {
        let handed = w.handed_out(Via { host: inner, https: false }).await;
        all_say(&handed, public, &[inner], "behind a proxy with another name");
    }
    // A proxy that keeps the name but does not say that the person used HTTPS.
    let handed = w.handed_out(Via { host: "quiet-otter.example.com", https: false }).await;
    all_say(&handed, public, &["http://quiet-otter"], "behind a proxy that does not pass on https");

    // A proxy that calls the Hub by a number (`proxy_pass http://127.0.0.1:8787`). Two signs say that a proxy was in
    // between, and either is enough: a header only a proxy adds, or a browser that is at the public address.
    let inner = Via { host: "127.0.0.1:8787", https: false };
    let agent = ("X-Skein-Key", w.computer.as_str());
    let owner = ("Cookie", w.owner.as_str());
    let app = json!({"project": "garden", "key": true});
    let (_, prompt) = w.call_from(inner, agent, "GET", "/connect?project=garden", Value::Null, ("X-Forwarded-For", "203.0.113.9")).await;
    assert!(prompt.contains(public) && !prompt.contains("127.0.0.1"), "a proxy's header: {prompt}");
    let (status, settings) = w.call_from(inner, owner, "POST", "/api/v1/computers/code", app, ("Origin", public)).await;
    assert!(status.is_success() && settings.contains(public) && !settings.contains("127.0.0.1"), "a browser at the public address: {settings}");
    // A program on the Hub's own computer, with neither sign, keeps the address it used.
    let (_, local) = w.call_from(inner, agent, "GET", "/connect?project=garden", Value::Null, ("Accept", "text/plain")).await;
    assert!(local.contains("http://127.0.0.1:8787") && !local.contains(public), "{local}");

    // The owner at home, while the Hub also has its address for the outside. Their own programs keep the address
    // they came in on, because they run where the owner sits. What is for other people carries the public one.
    for home in ["192.168.1.20:8787", "100.101.102.103:8787", "studio.local:8787", "studio.tail1234.ts.net"] {
        let handed = w.handed_out(Via { host: home, https: false }).await;
        let (own, outside): (Vec<_>, Vec<_>) = handed.into_iter().partition(|(place, _)| {
            ["the settings for a desktop app", "the prompt for the owner's agent", "the connect address in the list of agents"].contains(place)
        });
        all_say(&own, &format!("http://{home}"), &[public], "the owner's own programs at home");
        all_say(&outside, public, &[home], "what leaves the home network");
    }

    // A Hub that only lives in the home network or on Tailscale: no address for the outside is set.
    w.public_url("");
    let tailscale = w.handed_out(Via { host: "100.101.102.103:8787", https: false }).await;
    all_say(&tailscale, "http://100.101.102.103:8787", &["127.0.0.1"], "over Tailscale");
    let at_home = w.handed_out(Via { host: "192.168.1.20:8787", https: false }).await;
    let (friends, rest): (Vec<_>, Vec<_>) = at_home.into_iter().partition(|(place, _)| *place == "the links for a friend");
    all_say(&rest, "http://192.168.1.20:8787", &["127.0.0.1"], "in the home network");
    assert!(friends[0].1.starts_with("400") && friends[0].1.contains("ERR:HTTPS_REQUIRED"), "a key for a friend does not travel without HTTPS: {}", friends[0].1);

    // A stranger with a made-up name in the call. Where the Hub knows its address, that is what everybody gets.
    w.public_url(public);
    let guest = ("X-Skein-Invite", w.guest.as_str());
    let (status, prompt) = w.call(Via { host: "evil.example", https: true }, guest, "GET", "/connect", Value::Null).await;
    assert!(status.is_success() && prompt.contains(public) && !prompt.contains("evil.example"), "{prompt}");
    // And nobody but the owner makes the Hub write a link, whatever the call says about where it came from.
    let invite = json!({"label": "Victim", "max_uses": 1, "email": "victim@example.com", "scopes": {"can_read_board": true}});
    for who in [guest, ("X-Skein-Key", w.computer.as_str())] {
        let (status, text) = w.call(Via { host: "evil.example", https: true }, who, "POST", "/api/v1/projects/garden/invites", invite.clone()).await;
        assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{} {status} {text}", who.0);
    }
    w.public_url("");
    let (_, theirs) = w.call(Via { host: "evil.example", https: true }, guest, "GET", "/connect", Value::Null).await;
    let (_, mine) = w.call(Via { host: "192.168.1.20:8787", https: false }, ("X-Skein-Key", w.computer.as_str()), "GET", "/connect?project=garden", Value::Null).await;
    assert!(theirs.contains("evil.example") && !mine.contains("evil.example"), "a made-up name only comes back to whoever made it up");
}
