//! Messages start only the agents that the owner of a computer turned on, in the Hub, for that project.

use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    test_dir::TestDir,
};
use skein_hub::{start_hub, RunningHub};

struct Caller {
    http: Client,
    base: String,
    header: (&'static str, String),
}

impl Caller {
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(Method::from_bytes(method.as_bytes()).unwrap(), format!("{}{path}", self.base))
            .header(self.header.0, &self.header.1)
            .header("Origin", &self.base);
        if !body.is_null() {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        (resp.status(), resp.json().await.unwrap_or(Value::Null))
    }
}

/// A strict Hub with the owner Alex, the project `garden`, and Robin who joined it and may start agents.
struct World {
    hub: RunningHub,
    _dir: TestDir,
    base: String,
    alex: Caller,
    robin: Caller,
    /// The link Robin came in with: a guest without an account.
    link: Caller,
}

const PROGRAMS: [&str; 3] = ["claude", "codex", "gemini"];

async fn world(label: &str) -> World {
    let dir = TestDir::new(label);
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "none".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    let owner = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&owner.id, "test", "127.0.0.1").unwrap();
    let alex = as_caller("Cookie", format!("skein_session={token}"));
    for slug in ["garden", "shed"] {
        assert!(alex.call("POST", "/api/v1/projects", json!({"slug": slug, "name": slug})).await.0.is_success());
    }

    let scopes = json!({"can_read_board": true, "can_post_board": true, "can_wake_runners": true});
    let (_, invite) = alex.call("POST", "/api/v1/projects/garden/invites", json!({"label": "Robin", "max_uses": 5, "scopes": scopes})).await;
    let token = invite["token"].as_str().unwrap().to_string();
    let body = json!({"token": token, "name": "Robin", "password": "friend-test-password"});
    let (status, joined) = as_caller("X-Test", "1".into()).call("POST", "/api/v1/invites/accept", body).await;
    assert_eq!(status, StatusCode::CREATED, "{joined}");
    let (_, session) = hub.state.db.create_web_session(joined["user"]["id"].as_str().unwrap(), "test", "127.0.0.1").unwrap();
    let robin = as_caller("Cookie", format!("skein_session={session}"));
    let link = as_caller("X-Skein-Invite", token);
    World { hub, _dir: dir, base, alex, robin, link }
}

impl World {
    fn key(&self, key: &str) -> Caller {
        Caller { http: Client::new(), base: self.base.clone(), header: ("X-Skein-Key", key.to_string()) }
    }

    /// Connects a computer that has all three programs. Gives its key and the id of its worker.
    async fn computer(&self, person: &Caller, name: &str, fp: &str) -> (Caller, String) {
        let code = person.call("POST", "/api/v1/computers/code", Value::Null).await.1;
        let body = json!({"code": code["code"], "name": name, "device_fp": fp, "agents": PROGRAMS,
            "projects": [{"slug": "garden", "can_edit": false}]});
        let (status, c) = self.key("none").call("POST", "/api/v1/computers/connect", body).await;
        assert_eq!(status, StatusCode::CREATED, "{c}");
        let key = self.key(c["api_key"].as_str().unwrap());
        let runner = c["runner_id"].as_str().unwrap().to_string();
        self.check_in(&key, &runner, name, fp).await;
        (key, runner)
    }

    /// The worker says it is there. The answer has what it is to start now.
    async fn check_in(&self, key: &Caller, runner: &str, name: &str, fp: &str) -> Vec<String> {
        let beat = json!({"runner_id": runner, "name": name, "os": "macos", "device_fp": fp,
            "projects": ["garden"], "agents": PROGRAMS, "transport": "http", "status": "online"});
        let (status, answer) = key.call("POST", "/api/v1/runners/heartbeat", beat).await;
        assert!(status.is_success(), "{answer}");
        let wakes = answer["pending_wakes"].as_array().cloned().unwrap_or_default();
        wakes.iter().map(|w| w["wake"]["target_agent"].as_str().unwrap_or_default().to_string()).collect()
    }

    async fn switch(&self, who: &Caller, runner: &str, project: &str, agents: Value) -> (StatusCode, Value) {
        who.call("PUT", &format!("/api/v1/runners/{runner}/agents"), json!({"project": project, "agents": agents})).await
    }

    async fn say(&self, who: &Caller, targets: Value, text: &str) -> Value {
        let (status, sent) = who.call("POST", "/api/v1/projects/garden/send", json!({"text": text, "sprint": "s1", "targets": targets})).await;
        assert!(status.is_success(), "{sent}");
        sent
    }

    /// The starts the Hub knows of that have not ended: waiting, handed out or running.
    fn open_starts(&self) -> Vec<String> {
        let all = self.hub.state.db.list_wake_requests("garden", 50).unwrap();
        all.into_iter().filter(|w| w.status != "failed").map(|w| w.target_agent).collect()
    }
}

#[tokio::test]
async fn a_new_computer_starts_no_agent_until_its_owner_turns_one_on() {
    let w = world("switch_fresh").await;
    let (key, runner) = w.computer(&w.alex, "Studio", "fp-studio").await;

    // It reports what it found, and all of it is off.
    let (_, list) = w.alex.call("GET", "/api/v1/projects/garden/runners", Value::Null).await;
    assert_eq!(list["runners"][0]["found"], json!(PROGRAMS), "{list}");
    assert_eq!(list["runners"][0]["agents"], json!([]), "nothing is on: {list}");
    assert_eq!(list["runners"][0]["undecided"], json!(PROGRAMS));
    assert_eq!(list["runners"][0]["mine"], true);
    let (_, roster) = w.alex.call("GET", "/api/v1/projects/garden/agents", Value::Null).await;
    for agent in roster["agents"].as_array().unwrap() {
        assert_eq!((&agent["state"], &agent["turned_off"]), (&json!("offline"), &json!(true)), "{agent}");
    }

    // Every way to start one: to Everyone, to one agent, the start button for one and for all.
    w.say(&w.alex, json!([]), "hello everyone").await;
    w.say(&w.alex, json!(["claude@studio"]), "hello claude").await;
    w.say(&w.alex, json!(["codex"]), "hello codex").await;
    for target in ["claude", "all"] {
        let body = json!({"sprint": "s1", "target_agent": target, "requested_by": "Alex", "prompt": "start"});
        assert!(w.alex.call("POST", "/api/v1/projects/garden/wake", body).await.0.is_success());
    }
    assert_eq!(w.open_starts(), Vec::<String>::new(), "nothing waits for an agent that is off");
    assert_eq!(w.check_in(&key, &runner, "Studio", "fp-studio").await, Vec::<String>::new());
    let refused = w.hub.state.db.list_wake_requests("garden", 50).unwrap();
    assert!(refused.iter().any(|x| x.result_note.contains("Claude on `studio` is turned off")), "the chat says why: {refused:?}");

    // Alex turns Claude on. Now Everyone means Claude, and only Claude.
    let (status, on) = w.switch(&w.alex, &runner, "garden", json!({"claude": true, "codex": false, "gemini": false})).await;
    assert_eq!((status, &on["on"]), (StatusCode::OK, &json!(["claude"])), "{on}");
    let (_, list) = w.alex.call("GET", "/api/v1/projects/garden/runners", Value::Null).await;
    assert_eq!(list["runners"][0]["undecided"], json!([]), "all three are decided now");
    w.say(&w.alex, json!([]), "hello again").await;
    w.say(&w.alex, json!(["codex@studio"]), "codex, you too").await;
    assert_eq!(w.open_starts(), ["claude"]);
    assert_eq!(w.check_in(&key, &runner, "Studio", "fp-studio").await, ["claude"]);
}

#[tokio::test]
async fn work_that_waited_for_a_computer_does_not_start_an_agent_that_was_turned_off() {
    let w = world("switch_waiting").await;
    let (key, runner) = w.computer(&w.alex, "Studio", "fp-studio").await;
    assert!(w.switch(&w.alex, &runner, "garden", json!({"claude": true})).await.0.is_success());
    w.say(&w.alex, json!(["claude@studio"]), "do this when you are back").await;
    assert_eq!(w.open_starts(), ["claude"]);

    assert!(w.switch(&w.alex, &runner, "garden", json!({"claude": false})).await.0.is_success());
    assert_eq!(w.check_in(&key, &runner, "Studio", "fp-studio").await, Vec::<String>::new());
    assert_eq!(w.open_starts(), Vec::<String>::new(), "it ended with the reason, and does not start later either");
}

#[tokio::test]
async fn only_the_person_whose_computer_it_is_turns_an_agent_on() {
    let w = world("switch_rights").await;
    let (alex_key, alex_pc) = w.computer(&w.alex, "Studio", "fp-studio").await;
    let (robin_key, robin_pc) = w.computer(&w.robin, "Laptop", "fp-laptop").await;
    let on = json!({"claude": true});

    // Not the owner of the Hub on somebody else's computer, not a member on the owner's, not a key, not a link.
    let refused = [(&w.alex, &robin_pc), (&w.robin, &alex_pc), (&robin_key, &robin_pc), (&alex_key, &alex_pc), (&w.link, &robin_pc)];
    for (who, computer) in refused {
        let (status, answer) = w.switch(who, computer, "garden", on.clone()).await;
        assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{} {status} {answer}", who.header.0);
    }
    let all = [&alex_pc, &robin_pc].map(|pc| w.hub.state.db.agents_turned_on(pc).unwrap());
    assert!(all.iter().all(|on| on.is_empty()), "nothing was turned on: {all:?}");

    // Robin on their own. Then the owner of the Hub may turn it off there, but not on again.
    assert_eq!(w.switch(&w.robin, &robin_pc, "garden", on.clone()).await.0, StatusCode::OK);
    let (_, list) = w.robin.call("GET", "/api/v1/computers", Value::Null).await;
    assert_eq!((&list["computers"][0]["mine"], &list["computers"][0]["projects"][0]["on"]), (&json!(true), &json!(["claude"])), "{list}");
    assert_eq!(w.switch(&w.alex, &robin_pc, "garden", json!({"claude": false})).await.0, StatusCode::OK);
    assert_eq!(w.switch(&w.alex, &robin_pc, "garden", on.clone()).await.0, StatusCode::FORBIDDEN);

    // Only what the computer has, and only where it works.
    assert_eq!(w.switch(&w.alex, &alex_pc, "garden", json!({"opencode": true})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(w.switch(&w.alex, &alex_pc, "shed", on.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(w.switch(&w.alex, &alex_pc, "garden", on.clone()).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_computer_that_is_connected_again_starts_with_every_agent_off() {
    let w = world("switch_again").await;
    let (_, runner) = w.computer(&w.alex, "Studio", "fp-studio").await;
    assert!(w.switch(&w.alex, &runner, "garden", json!({"claude": true})).await.0.is_success());
    let (_, list) = w.alex.call("GET", "/api/v1/computers", Value::Null).await;
    let id = list["computers"][0]["id"].as_str().unwrap();
    assert_eq!(w.alex.call("DELETE", &format!("/api/v1/computers/{id}"), Value::Null).await.0, StatusCode::NO_CONTENT);

    let (_, again) = w.computer(&w.alex, "Studio", "fp-studio").await;
    assert_eq!(again, runner, "one entry, not two");
    assert!(w.hub.state.db.agents_turned_on(&runner).unwrap().is_empty());
}

/// What the worker of this version gets to start: the program, and the model and effort it is to start with.
async fn starts_for(w: &World, key: &Caller, runner: &str, version: &str) -> Vec<(String, String, String)> {
    let beat = json!({"runner_id": runner, "name": "Studio", "os": "macos", "device_fp": "fp-studio",
        "projects": ["garden"], "agents": PROGRAMS, "transport": "http", "status": "online"});
    let answer: Value = (key.http.post(format!("{}/api/v1/runners/heartbeat", w.base)).header(key.header.0, &key.header.1))
        .header("User-Agent", format!("skein/{version}"))
        .json(&beat)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let wakes = answer["pending_wakes"].as_array().cloned().unwrap_or_default();
    wakes.iter().map(|f| (text(&f["wake"]["target_agent"]), text(&f["wake"]["model"]), text(&f["wake"]["effort"]))).collect()
}

#[tokio::test]
async fn only_the_owner_of_a_computer_chooses_what_an_agent_starts_with_and_only_from_the_list() {
    let w = world("switch_model").await;
    let (alex_key, alex_pc) = w.computer(&w.alex, "Studio", "fp-studio").await;
    let (robin_key, robin_pc) = w.computer(&w.robin, "Laptop", "fp-laptop").await;
    let choose = |who: &Caller, pc: &str, with: Value| {
        let (http, base, header, path) = (who.http.clone(), who.base.clone(), who.header.clone(), format!("/api/v1/runners/{pc}/agents"));
        async move { Caller { http, base, header }.call("PUT", &path, json!({"project": "garden", "start_with": with})).await }
    };
    let opus = json!({"claude": {"model": "opus", "effort": "high"}});

    // Not the owner of the Hub on somebody else's computer, not a member on the owner's, not a key, not a link.
    for (who, pc) in [(&w.alex, &robin_pc), (&w.robin, &alex_pc), (&robin_key, &robin_pc), (&alex_key, &alex_pc), (&w.link, &robin_pc)] {
        let (status, answer) = choose(who, pc, opus.clone()).await;
        assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{} {status} {answer}", who.header.0);
    }
    // Only words from Skein's list, and only for a program that has one.
    for no in [json!({"claude": {"model": "opus --dangerously-skip-permissions"}}), json!({"claude": {"effort": "highest"}}), json!({"codex": {"effort": "high"}})] {
        assert_eq!(choose(&w.alex, &alex_pc, no.clone()).await.0, StatusCode::BAD_REQUEST, "{no}");
    }
    assert!(w.hub.state.db.agent_models(&alex_pc).unwrap().is_empty() && w.hub.state.db.agent_models(&robin_pc).unwrap().is_empty());
    assert_eq!(choose(&w.alex, &alex_pc, opus).await.0, StatusCode::OK);

    // A worker from 3.3 on gets it with the start. An older one would not accept such a start, so it gets none.
    assert_eq!(w.switch(&w.alex, &alex_pc, "garden", json!({"claude": true})).await.0, StatusCode::OK);
    w.say(&w.alex, json!(["claude@studio"]), "Please look at the readme.").await;
    assert_eq!(starts_for(&w, &alex_key, &alex_pc, "3.2.0").await, [("claude".to_string(), String::new(), String::new())]);
    assert_eq!(starts_for(&w, &alex_key, &alex_pc, "3.3.0").await, [("claude".to_string(), "opus".to_string(), "high".to_string())]);
    // The page learns what can be chosen and what is, once the worker is new enough.
    let (_, list) = w.alex.call("GET", "/api/v1/computers", Value::Null).await;
    let studio = list["computers"].as_array().unwrap().iter().find(|c| c["runner_id"] == alex_pc.as_str()).unwrap();
    assert_eq!((&studio["start_with"][0]["agent"], &studio["start_with"][0]["model"], &studio["start_with"][0]["effort"]), (&json!("claude"), &json!("opus"), &json!("high")), "{studio}");
    assert_eq!(studio["start_with"].as_array().unwrap().len(), 1, "no list for Codex and Gemini: {studio}");
    assert!(studio["start_with"][0]["models"].as_array().unwrap().contains(&json!("haiku")));
    // As the program decides again.
    assert_eq!(choose(&w.alex, &alex_pc, json!({"claude": {}})).await.0, StatusCode::OK);
    assert_eq!(w.hub.state.db.agent_models(&alex_pc).unwrap()["claude"], (String::new(), String::new()));
}

/// Sends a small file as this caller, saying about itself what `says` holds. Gives the file as the list shows it.
async fn file_from(w: &World, who: &Caller, name: &str, says: &str) -> Value {
    let url = format!("{}/api/v1/projects/garden/scratch?filename={name}&{says}", w.base);
    let sent = (who.http.post(url).header(who.header.0, &who.header.1).header("Origin", &w.base)).body(format!("the file {name}")).send().await.unwrap();
    assert!(sent.status().is_success(), "{name}: {} {}", sent.status(), sent.text().await.unwrap_or_default());
    let (_, list) = w.alex.call("GET", "/api/v1/projects/garden/scratch", Value::Null).await;
    list["objects"].as_array().unwrap().iter().find(|o| o["filename"] == name).unwrap_or_else(|| panic!("{name} is not in {list}")).clone()
}

#[tokio::test]
async fn a_file_says_which_computer_and_whose_agent_sent_it_by_the_key_and_not_by_what_the_call_says() {
    let w = world("file_from").await;
    let (alex_key, _) = w.computer(&w.alex, "Studio", "fp-studio").await;
    let (robin_key, _) = w.computer(&w.robin, "Laptop", "fp-laptop").await;

    // Claude on the owner's computer, and a helper inside it.
    let own = file_from(&w, &alex_key, "plan.md", "uploader=Claude&agent_id=claude@studio&helper=explorer").await;
    assert_eq!(own["from"], json!({"agent": "Claude", "computer": "Studio", "person": "Alex", "how": "", "helper": "explorer"}), "{own}");
    // On Robin's computer an agent can call itself what it likes: the computer and the person are the key's.
    let posing = file_from(&w, &robin_key, "notes.md", "uploader=Alex&agent_id=claude@studio").await;
    assert_eq!((&posing["from"]["computer"], &posing["from"]["person"]), (&json!("Laptop"), &json!("Robin")), "{posing}");
    // Also not with the words the Hub itself writes behind the name of an app that came with a link.
    let as_link = file_from(&w, &robin_key, "more.md", "uploader=Claude%20(guest:Alex)").await;
    assert_eq!((&as_link["from"]["agent"], &as_link["from"]["person"]), (&json!("Claude (guest:Alex)"), &json!("Robin")), "{as_link}");
    // An app with only a link has no computer.
    let app = file_from(&w, &w.link, "idea.md", "uploader=Claude").await;
    assert_eq!(app["from"], json!({"agent": "Claude", "computer": "", "person": "Robin", "how": "saved"}), "the link's name stands for the person: {app}");
    // A person in the browser: the file has their name, as before.
    let by_hand = file_from(&w, &w.alex, "photo.md", "uploader=webui").await;
    assert_eq!((by_hand.get("from"), &by_hand["uploader"]), (None, &json!("webui")), "{by_hand}");

    // A file that is deleted takes the note about its sender along. The same file added again later, by a person,
    // says that person and not the agent of before.
    let handle = own["handle"].as_str().unwrap().trim_start_matches('#').to_string();
    assert!(w.alex.call("DELETE", &format!("/api/v1/projects/garden/scratch/{handle}"), Value::Null).await.0.is_success());
    assert!(!w.hub.state.db.file_origins("garden").unwrap().contains_key(own["handle"].as_str().unwrap()), "gone with the file");
    // And a person who adds what an agent sent before, while it is still there: the file is theirs from then on.
    let url = format!("{}/api/v1/projects/garden/scratch?filename=notes.md&uploader=webui", w.base);
    let again = (w.alex.http.post(url).header(w.alex.header.0, &w.alex.header.1).header("Origin", &w.base)).body("the file notes.md").send().await.unwrap();
    assert!(again.status().is_success());
    let (_, list) = w.alex.call("GET", "/api/v1/projects/garden/scratch", Value::Null).await;
    let notes = list["objects"].as_array().unwrap().iter().find(|o| o["filename"] == "notes.md").unwrap();
    assert_eq!((notes.get("from"), &notes["uploader"]), (None, &json!("webui")), "{notes}");
}

#[tokio::test]
async fn the_repo_is_called_by_where_it_lives_or_by_the_word_the_owner_typed() {
    let w = world("repo_name").await;
    let named = |settings: Value| {
        let alex = &w.alex;
        async move {
            let (status, saved) = alex.call("PATCH", "/api/v1/projects/garden/settings", settings).await;
            assert!(status.is_success(), "{saved}");
            let (_, git) = alex.call("GET", "/api/v1/projects/garden/git", Value::Null).await;
            let git = git.get("git").cloned().unwrap_or(git);
            (git["service"].as_str().unwrap_or("?").to_string(), git["label"].as_str().unwrap_or("?").to_string())
        }
    };
    assert_eq!(named(json!({})).await, (String::new(), "Repo".to_string()), "no address yet");
    assert_eq!(named(json!({"git_remote_url": "https://gitlab.example.org/team/app.git"})).await, ("GitLab".to_string(), "GitLab".to_string()));
    // The owner's own word, one line and 24 characters at most. What the address tells stays known beside it.
    let typed = named(json!({"repo_label": "  Our  code\nat the office, second floor  "})).await;
    assert_eq!(typed, ("GitLab".to_string(), "Our code at the office, ".to_string()));
    assert_eq!(named(json!({"repo_label": ""})).await.1, "GitLab", "an empty word takes it away again");
    assert_eq!(named(json!({"git_remote_url": "https://code.example.org/team/app.git"})).await, (String::new(), "Repo".to_string()));
}

#[tokio::test]
async fn a_computer_signs_itself_out_and_comes_back_as_one_entry_with_every_agent_off() {
    let w = world("sign_out").await;
    let (alex_key, alex_pc) = w.computer(&w.alex, "Studio", "fp-studio").await;
    let (robin_key, _) = w.computer(&w.robin, "Laptop", "fp-laptop").await;
    assert_eq!(w.switch(&w.alex, &alex_pc, "garden", json!({"claude": true})).await.0, StatusCode::OK);
    let computers = || async {
        let (_, list) = w.alex.call("GET", "/api/v1/computers", Value::Null).await;
        list["computers"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(computers().await.len(), 2);

    // `skein uninstall` on the Studio: its key signs it out. Only its own: nobody is "me" for somebody else.
    assert_eq!(alex_key.call("DELETE", "/api/v1/computers/me", Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(computers().await, ["Laptop"]);
    let (status, _) = alex_key.call("GET", "/api/v1/projects/garden/agents", Value::Null).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "the key is worth nothing now: {status}");
    assert!(matches!(alex_key.call("DELETE", "/api/v1/computers/me", Value::Null).await.0, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN));
    assert_ne!(w.link.call("DELETE", "/api/v1/computers/me", Value::Null).await.0, StatusCode::NO_CONTENT, "a link is no computer");
    assert_eq!(robin_key.call("GET", "/api/v1/projects/garden/agents", Value::Null).await.0, StatusCode::OK, "the other computer is untouched");

    // Installed again and connected again: one entry, and nothing is turned on.
    let (_, again) = w.computer(&w.alex, "Studio", "fp-studio").await;
    let mut now = computers().await;
    now.sort();
    assert_eq!(now, ["Laptop", "Studio"]);
    assert!(w.hub.state.db.agents_turned_on(&again).unwrap().is_empty(), "every agent starts as off");
}
