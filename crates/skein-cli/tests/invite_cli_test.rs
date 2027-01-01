use serde_json::Value;
use skein_core::config::{SecurityMode, SkeinConfig};
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::path::Path;
use std::process::Stdio;

/// Runs the real binary with its own config folder, and returns (succeeded, output).
async fn skein(home: &Path, args: &[&str]) -> (bool, String) {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(args)
        .env("SKEIN_HOME", home)
        .env("SKEIN_API_KEY", "host-key-that-must-stay-home")
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).into_owned())
}

/// Which folders and tools an agent can be started in is up to the person at the computer.
#[test]
fn a_woken_agent_opens_no_folder_and_a_list_that_cannot_be_read_stays() {
    let dir = TestDir::made("woken_init");
    let (list, garden) = (dir.join("runner.toml"), dir.join("garden"));
    std::fs::create_dir_all(&garden).unwrap();
    // Always with `--config` and a home of its own, so that the worker of whoever runs this is left alone.
    let run = |woken: bool, args: &[&str]| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_skein"));
        cmd.args(args).arg("--config").arg(&list).envs([("SKEIN_HOME", dir.join("home")), ("HOME", dir.join("home"))]);
        cmd.env_remove("SKEIN_WAKE_ID").env_remove("SKEIN_RUNNER_CHILD");
        if woken {
            cmd.env("SKEIN_RUNNER_CHILD", "1");
        }
        cmd.output().unwrap().status.success()
    };
    let open = |project: &'static str| ["runner", "init", "--project", project, "--agents", "claude", "--path", garden.to_str().unwrap()].map(str::to_string);
    let init = |woken: bool, project: &'static str| run(woken, &open(project).iter().map(String::as_str).collect::<Vec<_>>());

    assert!(init(false, "garden"));
    let before = std::fs::read(&list).unwrap();
    assert!(!init(true, "other") && !run(true, &["runner", "install-service", "--dry-run"]));
    assert_eq!(std::fs::read(&list).unwrap(), before);

    std::fs::write(&list, "one line that is [not right").unwrap();
    assert!(!init(false, "other"));
    assert_eq!(std::fs::read_to_string(&list).unwrap(), "one line that is [not right", "the key and the folders are still in there");
}

#[tokio::test(flavor = "multi_thread")]
async fn invite_create_join_list_and_revoke() {
    let dir = TestDir::new("cli");
    let mut cfg = SkeinConfig::default();
    cfg.security.mode = SecurityMode::Open;
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.nats_url = "nats://127.0.0.1:1".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.join("hub").display().to_string();
    cfg.scratch.dir = Some(dir.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let url = format!("http://{}", hub.addr);
    let (host, guest) = (dir.join("host"), dir.join("guest"));

    let (ok, out) = skein(&host, &["connect", &url, "--project", "alpha"]).await;
    assert!(ok, "{out}");
    let (ok, out) = skein(&host, &["invite", "create", "Alex", "--max-uses", "1", "--allow", "wake", "--deny", "git"]).await;
    assert!(ok && out.contains("WARNING") && out.contains("NOTE: this link only works"), "{out}");
    let token = out.split_whitespace().find(|w| w.starts_with("skn_inv_")).unwrap().to_string();

    let (ok, out) = skein(&guest, &["connect", &url, "--invite", "skn_inv_wrong"]).await;
    assert!(!ok && !guest.join("client.toml").exists(), "a bad key must not be saved: {out}");
    // Twice: joining again on the same machine does not use up the single use.
    for _ in 0..2 {
        let (ok, out) = skein(&guest, &["connect", &url, "--invite", &token]).await;
        assert!(ok && out.contains("Joined `alpha` as guest Alex"), "{out}");
    }
    let (ok, out) = skein(&guest, &["post", "hello from a guest", "--from", "Bot"]).await;
    assert!(ok, "{out}");
    let (_, out) = skein(&host, &["sync"]).await;
    assert!(out.contains("Bot (guest:Alex)"), "{out}");
    for denied in [&["git", "status"][..], &["invite", "list"], &["post", "x", "--project", "beta"]] {
        let (ok, out) = skein(&guest, denied).await;
        assert!(!ok && out.contains("403"), "{denied:?}: {out}");
    }
    // A guest's hooks send nothing, and leave nothing behind to send later.
    let (ok, _) = skein(&guest, &["hook", "user-prompt", "--project", "alpha"]).await;
    assert!(ok && !guest.join("spool").exists());
    let prompts = hub.state.db.list_prompts("alpha", None, 10).unwrap();
    assert!(prompts.is_empty());

    let (_, out) = skein(&host, &["invite", "list"]).await;
    assert!(!out.contains(&token));
    let list: Value = serde_json::from_str(&out).unwrap();
    let id = list["invites"][0]["id"].as_str().unwrap();
    let (ok, out) = skein(&host, &["invite", "revoke", id]).await;
    assert!(ok, "{out}");
    let (ok, out) = skein(&guest, &["sync"]).await;
    assert!(!ok && out.contains("401"), "{out}");
}

async fn start(dir: &Path) -> (skein_hub::RunningHub, String) {
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let url = format!("http://{}", hub.addr);
    (hub, url)
}

/// What an agent app does for every prompt: a new process that gets the event as JSON.
async fn prompt(home: &Path, session: &str, folder: &Path, text: &str) {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["hook", "user-prompt", "--runtime", "claude-code"])
        .env("SKEIN_HOME", home)
        .env_remove("SKEIN_API_KEY")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let event = serde_json::json!({"session_id": session, "cwd": folder, "prompt": text});
    child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).await.unwrap();
    assert!(child.wait().await.unwrap().success());
}

/// One computer, our own Hub and a friend's. Neither may see what belongs to the other.
#[tokio::test(flavor = "multi_thread")]
async fn two_hubs_on_one_computer_stay_apart() {
    let dir = TestDir::new("login");
    let (ours, our_url) = start(&dir.join("ours")).await;
    let (theirs, their_url) = start(&dir.join("theirs")).await;
    let (home, garden, private) = (dir.join("home"), dir.join("garden"), dir.join("private"));
    for d in [&home, &garden, &private] {
        std::fs::create_dir_all(d).unwrap();
    }
    let alex = ours.state.db.create_owner_and_backup_users("Alex", "x", "x").unwrap();
    let kim = theirs.state.db.create_owner_and_backup_users("Kim", "x", "x").unwrap();

    // Alex has an account on Kim's Hub, for one project.
    let http = reqwest::Client::new();
    let post = |path: &str| http.post(format!("{their_url}{path}")).header("Origin", &their_url);
    let (_, kims) = theirs.state.db.create_web_session(&kim.id, "test", "127.0.0.1").unwrap();
    let kims = format!("skein_session={kims}");
    let body = serde_json::json!({"slug": "game", "name": "Game"});
    post("/api/v1/projects").header("Cookie", &kims).json(&body).send().await.unwrap();
    let mut body = serde_json::json!({"label": "Alex", "max_uses": 1, "scopes": skein_core::types::InviteScopes::default()});
    body["scopes"]["can_read_memory"] = true.into();
    let link: Value = post("/api/v1/projects/game/invites").header("Cookie", &kims).json(&body).send().await.unwrap().json().await.unwrap();
    let body = serde_json::json!({"token": link["token"], "name": "Alex", "password": "friend-test-password"});
    let joined: Value = post("/api/v1/invites/accept").json(&body).send().await.unwrap().json().await.unwrap();
    let guest_id = joined["user"]["id"].as_str().unwrap();

    let login = |hub: &skein_hub::RunningHub, url: &str, user: &str| {
        let (code, _) = hub.state.db.create_computer_code(user, 600, "").unwrap();
        let (home, url) = (home.clone(), url.to_string());
        async move {
            let (ok, out) = skein(&home, &["login", &url, &code, "--name", "Laptop"]).await;
            assert!(ok, "{out}");
            out
        }
    };
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let files = |d: &Path| read(&d.join("client.toml")) + &read(&d.join("runner.toml"));

    login(&ours, &our_url, &alex.id).await;
    let (ok, out) = skein(&home, &["runner", "init", "--project", "garden", "--path", garden.to_str().unwrap()]).await;
    assert!(ok, "{out}");
    prompt(&home, "began-on-ours", &private, "first").await;

    // Signing in to the second Hub: it is in use, and starts without anything of the first.
    let out = login(&theirs, &their_url, guest_id).await;
    assert!(out.contains("belongs to someone else"), "{out}");
    let second = std::fs::read_dir(home.join("hubs")).unwrap().next().unwrap().unwrap().path();
    let (first_files, second_files) = (files(&home), files(&second));
    assert!(first_files.contains("projects.garden") && first_files.contains(&our_url));
    assert!(second_files.contains(&their_url) && !second_files.contains("garden") && !second_files.contains(&our_url));

    // A session that began on our Hub stays there. New ones only tell Kim about folders opened to Kim.
    prompt(&home, "began-on-ours", &private, "second").await;
    prompt(&home, "began-on-theirs", &private, "not for Kim").await;
    let (ok, out) = skein(&home, &["runner", "init", "--project", "game", "--path", garden.to_str().unwrap()]).await;
    assert!(ok, "{out}");
    prompt(&home, "began-on-theirs", &garden, "for Kim").await;
    let said = |hub: &skein_hub::RunningHub, project: &str| -> Vec<String> {
        hub.state.db.list_prompts(project, None, 10).unwrap().iter().map(|p| serde_json::to_string(p).unwrap()).collect()
    };
    assert_eq!(said(&ours, "private").len(), 2, "both prompts of the first session");
    assert!(said(&theirs, "private").is_empty() && !second.join("spool").exists());
    let kim_heard = said(&theirs, "game");
    assert!(kim_heard.len() == 1 && kim_heard[0].contains("for Kim"), "{kim_heard:?}");

    // Back again, and the folders are still there. A woken agent may not do any of this.
    let (ok, out) = skein(&home, &["hub", "use", &our_url]).await;
    assert!(ok, "{out}");
    let (_, out) = skein(&home, &["hub", "list", "--json"]).await;
    let seen: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((seen["hubs"][0]["active"].as_bool(), seen["hubs"][1]["active"].as_bool()), (Some(true), Some(false)));
    assert_eq!((&seen["hubs"][0]["folders"][0]["project"], &seen["on"]), (&"garden".into(), &false.into()));
    let woken = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"))
        .args(["hub", "use", &their_url])
        .envs([("SKEIN_HOME", home.as_os_str()), ("SKEIN_RUNNER_CHILD", "1".as_ref())])
        .output()
        .await
        .unwrap();
    assert!(!woken.status.success());

    // The one in use cannot be removed, the other one goes with its key.
    assert!(!skein(&home, &["hub", "remove", &our_url]).await.0);
    let (ok, out) = skein(&home, &["hub", "remove", &their_url]).await;
    assert!(ok && !second.exists(), "{out}");
    // Its sessions have nobody left to talk to.
    prompt(&home, "began-on-theirs", &garden, "too late").await;
    assert!(said(&ours, "garden").is_empty() && said(&theirs, "game").len() == 1);

    // The same Hub again, for instance with a new key: the folders stay.
    login(&ours, &our_url, &alex.id).await;
    assert!(files(&home).contains("projects.garden") && std::fs::read_dir(home.join("hubs")).unwrap().next().is_none());
}

/// A worker that was set up by hand for another address does not bring its folders along.
#[tokio::test(flavor = "multi_thread")]
async fn login_to_another_hub_leaves_nothing_of_the_old_one() {
    let dir = TestDir::new("login");
    let (hub, url) = start(&dir.join("hub")).await;
    let owner = hub.state.db.create_owner_and_backup_users("Alex", "x", "x").unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let file = home.join("runner.toml");
    let old = "[runner]\nhub_url = \"https://old.example\"\nnats_url = \"nats://old.example:4222\"\nnats_token = \"old-token\"\n\
               [runner.projects.garden]\npath = \"/tmp/garden\"\nallowed_agents = [\"claude\"]\ncan_edit = true\n";
    std::fs::write(&file, old).unwrap();
    let login = || async {
        let (code, _) = hub.state.db.create_computer_code(&owner.id, 600, "").unwrap();
        let (ok, out) = skein(&home, &["login", &url, &code, "--name", "Laptop"]).await;
        assert!(ok, "{out}");
        (out, std::fs::read_to_string(&file).unwrap() + &std::fs::read_to_string(home.join("client.toml")).unwrap())
    };
    let (out, saved) = login().await;
    assert!(out.contains("https://old.example") && out.contains("garden"), "{out}");
    for gone in ["old.example", "old-token", "garden"] {
        assert!(!saved.contains(gone), "{gone}: {saved}");
    }

    // The same Hub again, for instance with a new key: the folders stay.
    let (ok, out) = skein(&home, &["runner", "init", "--project", "garden"]).await;
    assert!(ok, "{out}");
    let (out, saved) = login().await;
    assert!(!out.contains("was connected to") && saved.contains("projects.garden"), "{out} {saved}");
}

/// Most folders are not called like the project in Skein. Nobody should end up with two projects.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_another_name_belongs_to_the_project_it_was_set_up_for() {
    let dir = TestDir::new("other_name");
    let (hub, url) = start(&dir.join("hub")).await;
    let (home, game, other) = (dir.join("home"), dir.join("my-game"), dir.join("night-garden-notes"));
    let inside = game.join("src/plants");
    for d in [&home, &inside, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    let db = &hub.state.db;
    let alex = db.create_owner_and_backup_users("Alex", "x", "x").unwrap();
    db.ensure_project("night-garden", None, skein_core::config::WireTier::T1, "").unwrap();
    let run = |folder: &Path, args: &[&str]| {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_skein"));
        cmd.args(args).current_dir(folder).env("SKEIN_HOME", &home).env_remove("SKEIN_API_KEY").stdin(Stdio::null());
        async move {
            let out = cmd.output().await.unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
        }
    };

    // The computer says which project it could be, and that the AI tools come afterwards.
    let (code, _) = db.create_computer_code(&alex.id, 600, "").unwrap();
    let out = run(&game, &["login", &url, &code, "--name", "Laptop"]).await;
    assert!(out.contains("`skein runner init --project night-garden`") && out.contains("`skein install`"), "{out}");
    run(&game, &["runner", "init", "--project", "night-garden"]).await;

    // From now on every way of the folder leads there, also from a folder inside it.
    run(&inside, &["post", "from the terminal"]).await;
    prompt(&home, "s1", &inside, "from a hook").await;
    let said = |project: &str| db.list_messages(project, None, 0, None, 10).unwrap().len() + db.list_prompts(project, None, 10).unwrap().len();
    assert_eq!(said("night-garden"), 2);
    // Another folder keeps its own name, and a name typed out always counts.
    prompt(&home, "s2", &other, "elsewhere").await;
    run(&game, &["post", "typed out", "--project", "night-garden-notes"]).await;
    assert_eq!((said("night-garden"), said("night-garden-notes")), (2, 2));
    let slugs: Vec<String> = db.list_projects().unwrap().into_iter().map(|p| p.slug).filter(|s| s != "default").collect();
    assert!(!slugs.contains(&"my-game".to_string()) && !slugs.contains(&"plants".to_string()), "{slugs:?}");

    let (ok, out) = skein(&home, &["login", "http://127.0.0.1:1", "ABCD-EFGH"]).await;
    assert!(!ok && out.contains("could not reach a Skein at http://127.0.0.1:1. Is it running"), "{out}");
}
