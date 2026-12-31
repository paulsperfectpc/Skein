//! Integration tests for `skein runner find`, `skein runner add`, and `skein setup` (T81).
//! Uses only throwaway `TestDir` folders for `SKEIN_HOME`, `SKEIN_DATA_DIR`, and projects.

use serde_json::{json, Value};
use skein_core::config::SkeinConfig;
use skein_core::test_dir::TestDir;
use skein_hub::start_hub;
use std::process::{Command, Stdio};

fn skein_cmd(home: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_skein"));
    cmd.env("SKEIN_HOME", home)
        .env("SKEIN_DATA_DIR", home.join("data"))
        .env("HOME", home)
        .env_remove("SKEIN_WAKE_ID")
        .env_remove("SKEIN_RUNNER_CHILD")
        .env_remove("SKEIN_HUB_DIR")
        .env_remove("SKEIN_PROJECT");
    cmd
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_find_add_respects_privacy_read_only_and_safe_rerun() {
    let tmp = TestDir::new("t81_setup_cli");
    let hub_data = tmp.join("hub_data");
    let skein_home = tmp.join("skein_home");
    let workspace = tmp.join("Projects");
    std::fs::create_dir_all(&hub_data).unwrap();
    std::fs::create_dir_all(&skein_home).unwrap();

    // Create 3 local projects + 1 nested child + 1 junk dir
    let p_garden = workspace.join("garden");
    let p_api = workspace.join("backend/api");
    let p_secret = workspace.join("private-unticked");
    std::fs::create_dir_all(p_garden.join(".git")).unwrap();
    std::fs::create_dir_all(p_garden.join("nested-sub")).unwrap();
    std::fs::write(p_garden.join("nested-sub/package.json"), b"{}").unwrap();
    std::fs::create_dir_all(&p_api).unwrap();
    std::fs::write(p_api.join("Cargo.toml"), b"[package]\nname=\"api\"\n").unwrap();
    std::fs::create_dir_all(&p_secret).unwrap();
    std::fs::write(p_secret.join("go.mod"), b"module private\n").unwrap();
    std::fs::create_dir_all(workspace.join("node_modules/ignored-dep")).unwrap();
    std::fs::write(workspace.join("node_modules/ignored-dep/package.json"), b"{}").unwrap();

    // Start local Hub in strict mode, create `garden` project beforehand, leave `api` missing!
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = hub_data.display().to_string();
    cfg.scratch.dir = Some(tmp.join("scratch").display().to_string());
    cfg.memory.provider = "deterministic".into();

    let hub = start_hub(cfg).await.expect("start local hub");
    let base = format!("http://{}", hub.addr);
    let admin_key = hub.state.admin_key.clone();
    let http = reqwest::Client::new();

    // Create `garden` on Hub (so discovery matches it)
    let r = http
        .post(format!("{base}/api/v1/projects"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({ "slug": "garden", "name": "Garden" }))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());

    // Generate one-time computer login code and connect this throwaway SKEIN_HOME
    let code_resp: Value = http
        .post(format!("{base}/api/v1/computers/code"))
        .header("X-Skein-Key", &admin_key)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let login_code = code_resp["code"].as_str().unwrap();

    let out_login = skein_cmd(&skein_home)
        .args(["login", &base, login_code])
        .output()
        .unwrap();
    assert!(
        out_login.status.success(),
        "login failed: {}",
        String::from_utf8_lossy(&out_login.stderr)
    );

    // 1. `skein runner find <workspace> --json` finds garden, api, private-unticked (NOT nested-sub or node_modules)
    let out_find = skein_cmd(&skein_home)
        .args(["runner", "find", &workspace.display().to_string(), "--json"])
        .output()
        .unwrap();
    assert!(
        out_find.status.success(),
        "find failed: {}",
        String::from_utf8_lossy(&out_find.stderr)
    );
    let report: Value = serde_json::from_slice(&out_find.stdout).unwrap();
    let found = report["projects"].as_array().unwrap();
    let slugs: Vec<&str> = found.iter().map(|p| p["slug"].as_str().unwrap()).collect();
    assert_eq!(slugs, vec!["api", "garden", "private-unticked"]);
    let garden_row = found.iter().find(|p| p["slug"] == "garden").unwrap();
    assert_eq!(garden_row["hub_match"].as_str(), Some("garden"));
    assert_eq!(garden_row["already_open"], false);
    let api_row = found.iter().find(|p| p["slug"] == "api").unwrap();
    assert!(api_row["hub_match"].is_null());

    // 2. Run `skein setup` ticking only `garden` and `api` (NOT `private-unticked`!)
    //    `--no-worker --no-install` keeps test isolated from OS Scheduled Tasks and real tool configs!
    let out_setup = skein_cmd(&skein_home)
        .args([
            "setup",
            "--folder",
            &workspace.display().to_string(),
            "--projects",
            "garden,api",
            "--create-missing",
            "--no-worker",
            "--no-install",
        ])
        .output()
        .unwrap();
    assert!(
        out_setup.status.success(),
        "setup failed: {}\n{}",
        String::from_utf8_lossy(&out_setup.stdout),
        String::from_utf8_lossy(&out_setup.stderr)
    );

    // Verify Hub now has `garden` and `api`, and NEVER learned about `private-unticked` or any local path!
    let hub_projs: Value = http
        .get(format!("{base}/api/v1/projects"))
        .header("X-Skein-Key", &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hub_slugs: Vec<&str> = hub_projs["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slug"].as_str().unwrap())
        .collect();
    assert!(hub_slugs.contains(&"garden"));
    assert!(hub_slugs.contains(&"api"));
    assert!(!hub_slugs.contains(&"private-unticked"), "unticked project must never be sent to Hub");
    let raw_hub_json = hub_projs.to_string();
    assert!(
        !raw_hub_json.contains(&workspace.display().to_string()),
        "local paths must never appear on Hub"
    );

    // Verify local runner.toml has `garden` and `api`, both read-only (`can_edit = false`)!
    let rcfg_text = std::fs::read_to_string(skein_home.join("runner.toml")).unwrap();
    let rcfg: toml::Value = toml::from_str(&rcfg_text).unwrap();
    let projects_tbl = rcfg["runner"]["projects"].as_table().unwrap();
    assert!(projects_tbl.contains_key("garden"));
    assert!(projects_tbl.contains_key("api"));
    assert!(!projects_tbl.contains_key("private-unticked"));
    assert_eq!(projects_tbl["garden"]["can_edit"].as_bool(), Some(false));
    assert_eq!(projects_tbl["api"]["can_edit"].as_bool(), Some(false));

    // 3. Re-running `skein runner find --json` shows garden & api as `already_open: true`
    let out_find2 = skein_cmd(&skein_home)
        .args(["runner", "find", &workspace.display().to_string(), "--json"])
        .output()
        .unwrap();
    assert!(out_find2.status.success());
    let report2: Value = serde_json::from_slice(&out_find2.stdout).unwrap();
    let found2 = report2["projects"].as_array().unwrap();
    assert_eq!(found2.iter().find(|p| p["slug"] == "garden").unwrap()["already_open"], true);
    assert_eq!(found2.iter().find(|p| p["slug"] == "api").unwrap()["already_open"], true);
    assert_eq!(found2.iter().find(|p| p["slug"] == "private-unticked").unwrap()["already_open"], false);

    // 4. Enable edits on `garden`, then re-run `skein setup` (with no new projects) -> safe, removes nothing, keeps can_edit!
    let out_ae = skein_cmd(&skein_home)
        .args(["runner", "allow-edits", "garden"])
        .output()
        .unwrap();
    assert!(out_ae.status.success());

    let out_rerun = skein_cmd(&skein_home)
        .args([
            "setup",
            "--folder",
            &workspace.display().to_string(),
            "--projects",
            "garden",
            "--no-worker",
            "--no-install",
        ])
        .output()
        .unwrap();
    assert!(out_rerun.status.success());
    let stdout_rerun = String::from_utf8_lossy(&out_rerun.stdout);
    assert!(stdout_rerun.contains("Already open"), "{stdout_rerun}");

    let rcfg2: toml::Value =
        toml::from_str(&std::fs::read_to_string(skein_home.join("runner.toml")).unwrap()).unwrap();
    let projects_tbl2 = rcfg2["runner"]["projects"].as_table().unwrap();
    assert_eq!(projects_tbl2.len(), 2, "re-running setup must never remove existing projects");
    assert_eq!(projects_tbl2["garden"]["can_edit"].as_bool(), Some(true));
    assert_eq!(projects_tbl2["api"]["can_edit"].as_bool(), Some(false));

    // 5. `skein runner add --entry` adds `private-unticked` non-interactively (reading only!)
    let out_add = skein_cmd(&skein_home)
        .args([
            "runner",
            "add",
            "--entry",
            &format!("private-unticked={}", p_secret.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out_add.status.success(),
        "runner add failed: {}",
        String::from_utf8_lossy(&out_add.stderr)
    );
    let rcfg3: toml::Value =
        toml::from_str(&std::fs::read_to_string(skein_home.join("runner.toml")).unwrap()).unwrap();
    assert_eq!(rcfg3["runner"]["projects"]["private-unticked"]["can_edit"].as_bool(), Some(false));

    // 6. `skein runner init` in the folder of a new project is enough, also on the Hub. The home folder is no project.
    let shop = workspace.join("shop");
    std::fs::create_dir_all(&shop).unwrap();
    let init = skein_cmd(&skein_home).args(["runner", "init"]).current_dir(&shop).output().unwrap();
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    let slugs = async || -> Vec<String> {
        let all: Value =
            http.get(format!("{base}/api/v1/projects")).header("X-Skein-Key", &admin_key).send().await.unwrap().json().await.unwrap();
        all["projects"].as_array().unwrap().iter().map(|p| p["slug"].as_str().unwrap().to_string()).collect()
    };
    assert!(slugs().await.contains(&"shop".to_string()), "{}", String::from_utf8_lossy(&init.stderr));
    // On Windows `dirs::home_dir()` reads the OS user profile rather than `HOME`; refusing before any write is read-only.
    let home_dir = if cfg!(windows) {
        dirs::home_dir().unwrap()
    } else {
        skein_home.clone()
    };
    let init_home = skein_cmd(&skein_home).args(["runner", "init"]).current_dir(&home_dir).output().unwrap();
    assert!(!init_home.status.success());
    #[cfg(windows)]
    {
        let init_root = skein_cmd(&skein_home).args(["runner", "init"]).current_dir(r"C:\").output().unwrap();
        assert!(!init_root.status.success());
    }

    // 7. New project folders open by themselves, but not what was there and left out.
    let config = skein_home.join("runner.toml");
    let read = || toml::from_str::<toml::Value>(&std::fs::read_to_string(&config).unwrap()).unwrap()["runner"].clone();
    let left_out = workspace.join("left-out");
    std::fs::create_dir_all(left_out.join(".git")).unwrap();
    let root = workspace.display().to_string();
    let auto = skein_cmd(&skein_home).args(["runner", "auto-add", &root]).output().unwrap();
    assert!(auto.status.success(), "{}", String::from_utf8_lossy(&auto.stderr));
    std::fs::create_dir_all(workspace.join("New Idea/.git")).unwrap();
    std::fs::create_dir_all(workspace.join("other/garden/.git")).unwrap();
    let garden = read()["projects"]["garden"].clone();
    let mut worker = skein_cmd(&skein_home).args(["runner", "start"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    for _ in 0..100 {
        if read()["projects"].get("other-garden").is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    // The Hub hears about a new folder with the next check-in, without a restart.
    let mut heard = false;
    for _ in 0..150 {
        let agents: Value = http
            .get(format!("{base}/api/v1/projects/new-idea/agents"))
            .header("X-Skein-Key", &admin_key)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        // Its agents are found and off: nobody turned them on for a folder that opened by itself.
        heard = agents["agents"].as_array().is_some_and(|a| a.iter().any(|a| a["turned_off"] == true && a["state"] == "offline"));
        if heard {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    worker.kill().unwrap();
    worker.wait().unwrap();
    let now = read();
    assert_eq!(now["projects"]["new-idea"]["can_edit"].as_bool(), Some(false), "{now}");
    assert!(now["projects"].get("left-out").is_none(), "{now}");
    assert_eq!(now["projects"]["garden"], garden, "a folder of the same name must not take its place");
    let on_hub = slugs().await;
    assert!(on_hub.contains(&"new-idea".to_string()) && on_hub.contains(&"other-garden".to_string()), "{on_hub:?}");
    assert!(!on_hub.contains(&"left-out".to_string()), "{on_hub:?}");
    assert!(heard || now["projects"]["new-idea"]["allowed_agents"].as_array().unwrap().is_empty(), "the Hub was not told");
    let off = skein_cmd(&skein_home).args(["runner", "auto-add", &root, "--off"]).output().unwrap();
    assert!(off.status.success() && read().get("auto_add").is_none());

    // 8. Woken agent MUST be refused for setup, runner find, and runner add!
    for args in [
        vec!["setup", "--no-worker", "--no-install"],
        vec!["runner", "find", "--json"],
        vec!["runner", "add", "--path", &p_secret.display().to_string()],
        vec!["runner", "auto-add", &root],
    ] {
        let out_woken = skein_cmd(&skein_home)
            .env("SKEIN_RUNNER_CHILD", "1")
            .args(&args)
            .output()
            .unwrap();
        assert!(
            !out_woken.status.success(),
            "woken agent must be refused for {args:?}"
        );
    }

    hub.server_task.abort();
}
