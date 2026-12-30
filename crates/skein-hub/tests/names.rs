//! Agents write as agents: not under the name of a person in the project, and not as a human.

use reqwest::Client;
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    types::InviteScopes,
};
use skein_hub::start_hub;

async fn post(base: &str, key: &str, path: &str, body: Value) -> (u16, Value) {
    let resp = Client::new().post(format!("{base}{path}")).header("X-Skein-Key", key).json(&body).send().await.unwrap();
    (resp.status().as_u16(), resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn an_agent_cannot_write_as_a_person() {
    let tmp = std::env::temp_dir().join(format!("skein_names_{}", uuid::Uuid::new_v4()));
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".into();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = tmp.display().to_string();
    cfg.security.mode = SecurityMode::Strict;
    cfg.memory.provider = "deterministic".into();
    let hub = start_hub(cfg).await.unwrap();
    let (db, base, admin) = (&hub.state.db, format!("http://{}", hub.addr), hub.state.admin_key.clone());
    let hash = hash_password("correct horse battery").unwrap();
    let sam = db.create_owner_and_backup_users("Sam", &hash, &hash).unwrap();
    for slug in ["garden", "secret"] {
        assert_eq!(post(&base, &admin, "/api/v1/projects", json!({"slug": slug, "name": slug})).await.0, 201);
    }
    let member = |name: &str, project: &str| {
        let user = db.create_member_user_with_free_name(name).unwrap();
        let scopes = InviteScopes { can_wake_runners: true, ..Default::default() };
        db.upsert_project_member(project, &user.id, &scopes, &sam.id).unwrap();
        user
    };
    let robin = member("Robin", "garden");
    member("Kim", "secret");
    member("Claude", "garden");

    let messages = "/api/v1/projects/garden/messages";
    let say = |sender: &str, kind: &str| json!({"sprint": "s1", "sender": sender, "sender_type": kind, "recipient": "All", "kind": "handoff", "text": "hello"});
    let mcp = |sender: &str| {
        let args = json!({"project": "garden", "sprint": "s1", "sender": sender, "text": "hello"});
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "board_post", "arguments": args}})
    };
    for owner in [&sam.id, &robin.id] {
        let agent = db.connect_agent(owner, "Helper", "claude", "garden").unwrap();
        for name in ["Sam", " sAM ", "S\u{200b}am", "Robin"] {
            for kind in ["human", "agent", "system"] {
                let (status, body) = post(&base, &agent, messages, say(name, kind)).await;
                assert_eq!((status, &body["code"]), (403, &json!("ERR:NAME_OF_PERSON")), "{name:?} as {kind}: {body}");
            }
            let (_, body) = post(&base, &agent, "/mcp?project=garden", mcp(name)).await;
            assert!(body.to_string().contains("ERR:NAME_OF_PERSON"), "{name:?}: {body}");
            for (path, body) in [
                ("/api/v1/projects/garden/send", json!({"sender": name, "text": "hello", "targets": ["claude"]})),
                ("/api/v1/projects/garden/wake", json!({"requested_by": name, "prompt": "hello", "target_agent": "claude", "sprint": "s1", "post_to_board": true})),
            ] {
                let (status, answer) = post(&base, &agent, path, body).await;
                assert_eq!((status, &answer["code"]), (403, &json!("ERR:NAME_OF_PERSON")), "{path} {name:?}: {answer}");
            }
        }
        // Its own name, somebody from another project, and what agents are called anyway.
        for name in ["Helper", "Kim", "claude", "Claude Code"] {
            for kind in ["agent", "human"] {
                let (status, body) = post(&base, &agent, messages, say(name, kind)).await;
                assert_eq!((status, &body["message"]["sender_type"]), (201, &json!("agent")), "{name} as {kind}: {body}");
            }
            let (_, body) = post(&base, &agent, "/mcp?project=garden", mcp(name)).await;
            assert!(!body.to_string().contains("ERR:"), "{name}: {body}");
        }
        let (_, sent) = post(&base, &agent, "/api/v1/projects/garden/send", json!({"sender": "Helper", "text": "hello", "targets": ["claude"]})).await;
        assert_eq!(sent["message"]["sender_type"], "agent", "{sent}");

        let settings = format!("{base}/api/v1/projects/garden/settings");
        let change = |key: &str| Client::new().patch(&settings).header("X-Skein-Key", key).json(&json!({"name": "Mine now"})).send();
        assert_eq!(change(&agent).await.unwrap().status().as_u16(), 403, "settings are for people");
        assert_eq!(change(&admin).await.unwrap().status().as_u16(), 200);
    }

    // `skein post --human` on the owner's computer.
    let (status, body) = post(&base, &admin, messages, say("Sam", "human")).await;
    assert_eq!((status, &body["message"]["sender_type"]), (201, &json!("human")), "{body}");
    assert_eq!(post(&base, &admin, messages, say("Sam", "agent")).await.0, 403);
}
