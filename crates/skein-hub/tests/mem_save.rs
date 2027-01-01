//! `mem_save`: an app that is connected only over MCP writes its own notes into the memory.

use reqwest::StatusCode;
use serde_json::{json, Value};
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::{start_hub, RunningHub};
use std::path::Path;

const P: &str = "/api/v1/projects/demo";

struct Hub {
    hub: RunningHub,
    base: String,
    dir: TestDir,
    http: reqwest::Client,
}

/// A Hub where no memory model is set up.
async fn new_hub() -> Hub {
    let dir = TestDir::new("mem_save");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.nats_url = "nats://127.0.0.1:1".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.memory.provider = "none".to_string();
    cfg.security.mode = SecurityMode::Open;
    let hub = start_hub(cfg).await.unwrap();
    Hub { base: format!("http://{}", hub.addr), hub, dir, http: reqwest::Client::new() }
}

impl Hub {
    async fn send(&self, req: reqwest::RequestBuilder, invite: Option<&str>) -> (StatusCode, Value) {
        let req = match invite {
            Some(token) => req.header("X-Skein-Invite", token),
            None => req.header("X-Skein-Key", &self.hub.state.admin_key),
        };
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn get(&self, path: &str) -> Value {
        self.send(self.http.get(format!("{}{path}", self.base)), None).await.1
    }

    async fn post(&self, path: &str, invite: Option<&str>, body: Value) -> (StatusCode, Value) {
        self.send(self.http.post(format!("{}{path}", self.base)).json(&body), invite).await
    }

    /// One call over MCP. `conversation` is what an app sends back as `Mcp-Session-Id`.
    async fn mcp(&self, invite: Option<&str>, conversation: Option<&str>, method: &str, params: Value) -> (StatusCode, Value) {
        let mut req = self
            .http
            .post(format!("{}/mcp?project=demo&agent=Claude-Desktop", self.base))
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}));
        if let Some(id) = conversation {
            req = req.header("Mcp-Session-Id", id);
        }
        self.send(req, invite).await
    }

    /// The answer of a tool: what it returned, or its error as text.
    async fn tool(&self, invite: Option<&str>, conversation: Option<&str>, name: &str, args: Value) -> Result<Value, String> {
        let (status, answer) = self.mcp(invite, conversation, "tools/call", json!({"name": name, "arguments": args})).await;
        if status != 200 {
            return Err(format!("{status} {}", answer["code"].as_str().unwrap_or_default()));
        }
        let text = answer["result"]["content"][0]["text"].as_str().unwrap().to_string();
        if answer["result"]["isError"] == true {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap())
    }

    async fn invite(&self, can_read_memory: bool) -> String {
        let body = json!({"label": "Alex", "scopes": {"can_read_board": true, "can_post_board": true, "can_read_memory": can_read_memory}});
        let (status, made) = self.post(&format!("{P}/invites"), None, body).await;
        assert_eq!(status, 201, "{made}");
        made["token"].as_str().unwrap().to_string()
    }

    fn notes(&self) -> usize {
        self.hub.state.db.search_memory_index("demo", None, &Default::default(), 100).unwrap().len()
    }
}

fn note(kind: &str, title: &str, text: &str) -> Value {
    json!({"type": kind, "title": title, "text": text})
}

fn disk_contains(dir: &Path, needle: &str) -> bool {
    std::fs::read_dir(dir).unwrap().flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return disk_contains(&path, needle);
        }
        std::fs::read(&path).is_ok_and(|bytes| bytes.windows(needle.len()).any(|part| part == needle.as_bytes()))
    })
}

#[tokio::test]
async fn an_app_saves_its_notes_and_the_next_session_starts_with_them() {
    let h = new_hub().await;

    // The app learns about the memory when it connects, and again from the tool itself.
    let (_, hello) = h.mcp(None, None, "initialize", json!({})).await;
    let told = hello["result"]["instructions"].as_str().unwrap();
    assert!(told.contains("mem_save") && told.contains("without being asked"), "{told}");
    let (_, list) = h.mcp(None, None, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let save = tools.iter().find(|t| t["name"] == "mem_save").expect("mem_save is in the list");
    assert!(tools.len() == 12 && save["description"].as_str().unwrap().contains("without being asked"), "{save}");

    let secret = "sk-proj-abcdefghijklmnopqrstuvwxyz123456";
    let call = json!({
        "notes": [
            note("decision", "The cart keeps its data in SQLite", &format!("Postgres is too much for one shop. <private>my salary</private> Key: {secret}")),
            {"type": "bugfix", "title": "A missing quantity no longer breaks the cart", "text": "dict.get with a default of 1.", "files": ["src/cart.py"]},
        ],
        "summary": {"request": "Choose a database", "learned": "SQLite is enough for one shop", "completed": "Cart fixed", "next_steps": "Write the migration"}
    });
    let saved = h.tool(None, Some("conv-1"), "mem_save", call.clone()).await.unwrap();
    assert_eq!(saved["saved"].as_array().unwrap().len(), 2, "{saved}");
    let session = saved["session"].as_str().unwrap().to_string();

    // Found by its words, by its file, and read in full: without the private part and without the key.
    let found = h.tool(None, None, "mem_query", json!({"action": "search", "query": "Postgres shop", "type": "decision"})).await.unwrap();
    assert_eq!(found["results"][0]["title"], "The cart keeps its data in SQLite", "{found}");
    assert_eq!(found["results"][0]["agent_name"], "Claude-Desktop");
    let by_file = h.get(&format!("{P}/memory/search?file=cart.py")).await;
    assert_eq!(by_file["results"][0]["title"], "A missing quantity no longer breaks the cart", "{by_file}");
    let id = found["results"][0]["id"].clone();
    let whole = h.tool(None, None, "mem_query", json!({"action": "fetch", "observation_ids": [id]})).await.unwrap();
    let text = whole["observations"][0]["narrative"].as_str().unwrap();
    assert!(text.contains("Postgres is too much") && !text.contains("salary") && !text.contains(secret), "{text}");
    assert!(!disk_contains(&h.dir, secret) && !disk_contains(&h.dir, "my salary"));

    // The app got no answer in time and sends the same call again.
    let again = h.tool(None, Some("conv-1"), "mem_save", call).await.unwrap();
    assert_eq!((again["saved"].as_array().unwrap().len(), &again["already_saved"]), (0, &json!(2)), "{again}");
    assert_eq!(h.notes(), 2);
    let sessions = h.get(&format!("{P}/memory/sessions")).await;
    let sessions = sessions["sessions"].as_array().unwrap();
    assert_eq!((sessions.len(), &sessions[0]["agent_name"], &sessions[0]["content_session_id"]), (1, &json!("Claude-Desktop"), &json!(session)));
    assert_eq!(sessions[0]["initial_prompt"], "Choose a database", "the list of sessions says what the person asked for");

    // The next agent, on any computer, starts with it.
    let start = json!({"session_id": "next-session", "agent_name": "Codex", "agent_runtime": "codex"});
    let (_, started) = h.post(&format!("{P}/memory/hooks/session-start"), None, start).await;
    let context = started["context"].as_str().unwrap();
    for part in ["SQLite is enough for one shop", "Write the migration", "The cart keeps its data in SQLite", "Claude-Desktop"] {
        assert!(context.contains(part), "{part} is missing in {context}");
    }

    // Every limit is named, and a call over a limit stores nothing.
    let long = |n: usize| "x".repeat(n);
    let twenty_one: Vec<Value> = (0..21).map(|i| note("change", &format!("Note {i}"), "text")).collect();
    for (args, limit) in [
        (json!({"notes": twenty_one}), "the limit is 20"),
        (json!({"notes": [note("change", &long(201), "text")]}), "`title` has 201 characters, the limit is 200"),
        (json!({"notes": [note("change", "ok", "text"), note("change", "title", &long(4001))]}), "note 2: `text` has 4001 characters, the limit is 4000"),
        (json!({"notes": [note("idea", "title", "text")]}), "the type `idea` is not known"),
        (json!({"notes": [note("change", "title", "")]}), "`title` and `text` are both needed"),
        (json!({"summary": {"learned": long(2001)}}), "the limit is 2000"),
        (json!({}), "nothing to save"),
    ] {
        let refused = h.tool(None, Some("conv-1"), "mem_save", args).await.unwrap_err();
        assert!(refused.contains("ERR:BAD_NOTE") && refused.contains(limit), "{limit}: {refused}");
    }
    let only_private = json!({"notes": [note("decision", "Pay", "<private>the whole note</private>")]});
    assert_eq!(h.tool(None, Some("conv-1"), "mem_save", only_private).await.unwrap()["left_out_as_private"], 1);
    assert_eq!(h.notes(), 2);

    // Nobody writes into the session of somebody else: not by naming it, and not with the same id under another key.
    let theirs = json!({"session_id": "next-session", "session": "next-session", "notes": [note("change", "Mine now", "text")]});
    let own = h.tool(None, Some("next-session"), "mem_save", theirs).await.unwrap();
    assert_eq!(own["session"], json!(session), "the app connected again, and goes on with its own last session");
    assert!(h.hub.state.db.list_observations_for_session("next-session").unwrap().is_empty());
    // With a summary it could be another conversation, and the summary of the first one stays.
    let second = json!({"notes": [note("change", "Another topic", "text")], "summary": {"request": "Another topic"}});
    let second = h.tool(None, Some("conv-2"), "mem_save", second).await.unwrap();
    assert!(second["session"].as_str().unwrap().starts_with("mcp-") && second["session"] != json!(session), "{second}");
    let one = h.get(&format!("{P}/memory/session?id={session}")).await;
    assert_eq!((&one["summary"]["request"], &one["session"]["title"]), (&json!("Choose a database"), &json!("Choose a database")), "{one}");
    // No program goes on with a session that only holds notes, and none of them is an agent on a computer.
    assert_eq!(h.hub.state.db.latest_session_id_for_agent("demo", "claude@studio", "claude").unwrap(), None);
    let agents = h.get(&format!("{P}/agents")).await;
    assert!(!agents.to_string().contains("claude@workstation"), "{agents}");

    let guest = h.invite(true).await;
    let as_guest = h.tool(Some(&guest), Some("conv-1"), "mem_save", json!({"agent": "Codex", "notes": [note("discovery", "From a guest", "text")]})).await.unwrap();
    assert_ne!(as_guest["session"], json!(session));
    let from_guest = h.tool(None, None, "mem_query", json!({"action": "search", "query": "From a guest", "type": "discovery"})).await.unwrap();
    assert_eq!(from_guest["results"][0]["agent_name"], "Codex (guest:Alex)", "the name says whose key it was");
    assert_eq!(from_guest["results"][0]["from"], json!({"agent": "Codex", "computer": "", "person": "Alex", "how": "saved"}));
    assert_eq!(h.post(&format!("{P}/memory/delete"), Some(&guest), json!({"session_ids": [session]})).await.0, 403);

    // Without the right to the memory there is no tool and no route, and no key reaches another project.
    let bare = h.invite(false).await;
    let one = json!({"notes": [note("change", "No", "text")]});
    assert_eq!(h.tool(Some(&bare), None, "mem_save", one.clone()).await.unwrap_err(), "403 Forbidden ERR:SCOPE_DENIED");
    let (_, list) = h.mcp(Some(&bare), None, "tools/list", json!({})).await;
    assert!(!list["result"]["tools"].to_string().contains("mem_save"));
    assert_eq!(h.post(&format!("{P}/memory/notes"), Some(&bare), one.clone()).await.0, 403);
    let mut elsewhere = one.clone();
    elsewhere["project"] = json!("other");
    assert_eq!(h.tool(Some(&guest), None, "mem_save", elsewhere).await.unwrap_err(), "403 Forbidden ERR:PROJECT_FORBIDDEN");
    assert_eq!(h.post("/api/v1/projects/other/memory/notes", Some(&guest), one).await.0, 403);
    assert!(h.hub.state.db.search_memory_index("other", None, &Default::default(), 10).unwrap().is_empty());

    // The route that the local server uses stores the same way.
    let local = json!({"agent": "Claude", "conversation": "run-1", "notes": [note("feature", "The cart has a coupon field", "One coupon for each order.")]});
    let (status, stored) = h.post(&format!("{P}/memory/notes"), None, local.clone()).await;
    assert_eq!((status.as_u16(), stored["saved"][0]["title"].as_str()), (200, Some("The cart has a coupon field")), "{stored}");
    assert_eq!(h.post(&format!("{P}/memory/notes"), None, local).await.1["already_saved"], 1);
    assert_eq!(h.post(&format!("{P}/memory/notes"), Some(&guest), json!({"notes": [note("change", "Guest over the route", "text")]})).await.0, 200);
    let (status, refused) = h.post(&format!("{P}/memory/notes"), None, json!({"notes": [note("change", &long(201), "text")]})).await;
    assert_eq!((status.as_u16(), &refused["code"]), (400, &json!("ERR:BAD_NOTE")), "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("the limit is 200"), "{refused}");
}

#[tokio::test]
async fn an_agent_that_saves_nothing_is_reminded_once_and_reads_the_whole_chat() {
    let h = new_hub().await;
    let post = |conversation: &'static str, text: &'static str| {
        let h = &h;
        async move { h.tool(None, Some(conversation), "board_post", json!({"recipient": "Codex", "text": text})).await.unwrap() }
    };
    assert!(post("quiet", "one").await["memory"].is_null() && post("quiet", "two").await["memory"].is_null());
    assert!(post("quiet", "three").await["memory"].as_str().unwrap().contains("mem_save"));
    assert!(post("quiet", "four").await["memory"].is_null(), "one line, not in every answer");
    // A finished task is the moment to save.
    let done = h.tool(None, Some("worker"), "task_claim_or_update", json!({"task_id": "t1", "status": "done"})).await.unwrap();
    assert!(done["memory"].as_str().unwrap().contains("mem_save"), "{done}");
    // Whoever has saved is left alone.
    h.tool(None, Some("careful"), "mem_save", json!({"notes": [note("change", "Saved", "text")]})).await.unwrap();
    for text in ["one", "two", "three"] {
        assert!(post("careful", text).await["memory"].is_null());
    }

    // The whole chat from the first message, in full text, also what was written to another agent.
    let long = format!("{} the end", "A long message to somebody else. ".repeat(20));
    for i in 0..31 {
        let text = if i == 0 { long.clone() } else { format!("message {i}") };
        h.post(&format!("{P}/messages"), None, json!({"sender": "Robin", "sender_type": "human", "recipient": "Codex", "text": text})).await;
    }
    let first = h.tool(None, None, "board_sync", json!({"history": true})).await.unwrap();
    let texts = |page: &Value| page["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((texts(&first).len(), &first["more"], texts(&first)[0].as_str()), (30, &json!(true), "one"));
    let rest = h.tool(None, None, "board_sync", json!({"history": true, "after": first["cursor"]})).await.unwrap();
    assert_eq!((&rest["more"], texts(&rest).last().map(String::as_str)), (&json!(false), Some("message 30")), "{rest}");
    assert!([texts(&first), texts(&rest)].concat().contains(&long));
}

#[tokio::test]
async fn a_saved_note_is_sealed_in_an_encrypted_project() {
    let h = new_hub().await;
    let (_, on) = h.post(&format!("{P}/encryption"), None, json!({"enabled": true})).await;
    assert_eq!(on["enabled"], true, "{on}");
    let call = json!({
        "notes": [note("decision", "Where the backups go", "They go to the zebra-quartz bucket.")],
        "summary": {"request": "Plan the backups", "learned": "Backups go to walrus-topaz", "next_steps": "Test a restore"}
    });
    let saved = h.tool(None, Some("conv-1"), "mem_save", call).await.unwrap();
    assert!(!disk_contains(&h.dir, "zebra-quartz") && !disk_contains(&h.dir, "walrus-topaz") && !disk_contains(&h.dir, "Plan the backups"), "readable text on disk");
    assert!(h.get(&format!("{P}/memory/sessions")).await.to_string().contains("Plan the backups"));
    let whole = h.tool(None, None, "mem_query", json!({"action": "fetch", "observation_ids": [saved["saved"][0]["id"]]})).await.unwrap();
    assert_eq!(whole["observations"][0]["narrative"], "They go to the zebra-quartz bucket.");
    let summaries = h.tool(None, None, "mem_query", json!({"action": "summaries"})).await.unwrap();
    assert_eq!(summaries["summaries"][0]["learned"], "Backups go to walrus-topaz", "{summaries}");
}

/// An app with only a link is woken by nothing, so it waits itself. It hears what is for it and for everyone, not its own
/// words, and an empty answer tells it to wait again.
#[tokio::test]
async fn an_app_that_waits_hears_what_is_for_it_and_is_told_to_wait_again() {
    let hub = new_hub().await;
    let (_, hello) = hub.mcp(None, Some("c1"), "initialize", json!({"clientInfo": {"name": "claude-ai"}})).await;
    let said = hello["result"]["instructions"].as_str().unwrap();
    assert!(said.contains("open a watch on the board") && said.contains("board_wait"), "{said}");

    let empty = hub.tool(None, Some("c1"), "board_wait", json!({"timeout_secs": 1})).await.unwrap();
    assert_eq!((&empty["timed_out"], empty["next"].as_str().unwrap().contains("Call board_wait again")), (&json!(true), true), "{empty}");
    let roster = hub.get(&format!("{P}/agents")).await;
    let app = roster["agents"].as_array().unwrap().iter().find(|a| a["agent_id"] == "claude@http-mcp").unwrap_or_else(|| panic!("{roster}"));
    assert_eq!(app["listening"], true, "the chat can say that it listens: {app}");
    assert_eq!(app.get("model"), None, "nobody knows its model: {app}");
    assert!(said.contains("pass `model`"), "an app is asked to say its model: {said}");

    // Its own post is no news for it. It names its model with it: the list and the message show that, as plain words.
    hub.tool(None, Some("c1"), "board_post", json!({"text": "I am watching the board now.", "model": "claude-opus-5-6 <b>"})).await.unwrap();
    let roster = hub.get(&format!("{P}/agents")).await;
    let app = roster["agents"].as_array().unwrap().iter().find(|a| a["agent_id"] == "claude@http-mcp").unwrap().clone();
    assert_eq!((&app["activity"], &app["model"]), (&json!("working"), &json!("claude-opus-5-6 b")), "{app}");
    let posted = hub.get(&format!("{P}/messages?limit=200")).await["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(posted["made"], json!({"model": "claude-opus-5-6 b"}), "{posted}");
    let own = hub.tool(None, Some("c1"), "board_wait", json!({"timeout_secs": 1})).await.unwrap();
    assert_eq!(own["messages"], json!([]), "{own}");

    // A person writes to everyone, then to the app as the chat lists it. Both end the wait at once.
    for (targets, text) in [(json!([]), "hello everyone"), (json!(["claude@http-mcp"]), "hello app")] {
        let last = hub.get(&format!("{P}/messages?limit=200")).await["messages"].as_array().map_or(0, |m| m.last().map_or(0, |m| m["id"].as_i64().unwrap()));
        let waiting = hub.tool(None, Some("c1"), "board_wait", json!({"timeout_secs": 20, "after": last}));
        let asked = std::time::Instant::now();
        let (heard, sent) = tokio::join!(waiting, async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            hub.post(&format!("{P}/send"), None, json!({"text": text, "sprint": "s1", "targets": targets, "sender": "Robin"})).await
        });
        assert!(sent.0.is_success(), "{sent:?}");
        let heard = heard.unwrap();
        assert_eq!(heard["messages"][0]["text"], text, "{heard}");
        assert!(asked.elapsed() < std::time::Duration::from_secs(5), "it waited {:?}", asked.elapsed());
    }
}
