use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use skein_core::{
    auth::hash_password,
    config::{SecurityMode, SkeinConfig},
    db::SkeinDb,
    test_dir::TestDir,
    types::{CreateInviteRequest, InviteAuthResult, InviteScopes},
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
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.call("GET", path, Value::Null).await
    }
}

/// A strict Hub with the owner Alex, the project `garden`, and Robin who joined it with `scopes`.
struct World {
    hub: RunningHub,
    #[allow(dead_code)]
    dir: TestDir,
    base: String,
    owner: Caller,
    robin: Caller,
    robin_id: String,
    link: String,
}

impl World {
    fn caller(&self, header: &'static str, value: &str) -> Caller {
        Caller { http: Client::new(), base: self.base.clone(), header: (header, value.to_string()) }
    }
}

fn all_scopes() -> Value {
    json!({"can_read_board": true, "can_post_board": true, "can_claim_tasks": true, "can_use_scratch": true,
        "can_view_skills": true, "can_view_git": true, "can_read_plans": true, "can_read_memory": true, "can_wake_runners": true})
}

async fn world(label: &str, max_uses: i64) -> World {
    let dir = TestDir::new(label);
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    let alex = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
    let owner = as_caller("Cookie", format!("skein_session={token}"));
    assert!(owner.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());

    let body = json!({"label": "Robin", "max_uses": max_uses, "scopes": all_scopes()});
    let (_, invite) = owner.call("POST", "/api/v1/projects/garden/invites", body).await;
    let link = invite["token"].as_str().unwrap().to_string();
    let nobody = as_caller("X-Test", "1".to_string());
    let body = json!({"token": link, "name": "Robin", "password": "friend-test-password"});
    let (status, joined) = nobody.call("POST", "/api/v1/invites/accept", body).await;
    assert_eq!(status, StatusCode::CREATED, "{joined}");
    let robin_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, token) = hub.state.db.create_web_session(&robin_id, "test", "127.0.0.1").unwrap();
    let robin = as_caller("Cookie", format!("skein_session={token}"));
    World { hub, dir, base, owner, robin, robin_id, link }
}

/// F-011. Promise 6: an invited person has what was ticked. The owner unticks "wake agents" for Robin.
/// The link Robin once joined with still carries the old rights.
#[tokio::test]
async fn a_right_the_owner_took_away_stays_away() {
    let mut seen = Vec::new();
    for max_uses in [1, 0] {
        let w = world("audit_rights", max_uses).await;
        let runners = "/api/v1/projects/garden/runners";
        assert_eq!(w.robin.get(runners).await.0, StatusCode::OK, "before");

        let mut less = all_scopes();
        less["can_wake_runners"] = json!(false);
        less["can_read_memory"] = json!(false);
        let body = json!({"projects": [{"slug": "garden", "scopes": less}]});
        let (status, r) = w.owner.call("PATCH", &format!("/api/v1/people/{}", w.robin_id), body).await;
        assert!(status.is_success(), "{r}");
        assert_eq!(w.robin.get(runners).await.0, StatusCode::FORBIDDEN, "the account lost the right");

        // The old link, used as a key.
        let link = w.caller("X-Skein-Invite", &w.link);
        let as_link = link.get(runners).await.0;
        // The old link, accepted once more by the signed-in account.
        w.robin.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await;
        let again = w.robin.get(runners).await.0;
        seen.push((max_uses, as_link.as_u16(), again.as_u16()));
        w.hub.server_task.abort();
    }
    // (uses of the link, the old link used as a key, the account after joining again)
    assert_eq!(seen, [(1, 401, 403), (0, 401, 403)], "Robin still reaches the workers");
}

/// F-012. "How often it can be used: 1". After the first person, a second person with the same link is refused.
#[tokio::test]
async fn a_link_for_one_use_lets_one_person_in() {
    let w = world("audit_uses", 1).await; // Robin used it up by joining
    let second = w.caller("X-Skein-Invite", &w.link);
    assert_eq!(second.get("/api/v1/guest/session").await.1["code"], "ERR:INVITE_MAX_USES", "the page says no");
    let board = second.get("/api/v1/projects/garden/messages?sprint=s1").await.0;
    let resumed = second.get("/api/v1/guest/session?resume=1").await.0;
    assert_eq!(
        (board, resumed),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED),
        "a second person reads the board (first) and opens the page with ?resume=1 (second) with a used-up link"
    );
    w.hub.server_task.abort();
}

/// A guest without an account keeps working across steady-state calls and page reloads (`?resume=1`)
/// on a 1-use link, while a second fresh guest is refused.
#[tokio::test]
async fn guest_without_account_keeps_working_after_reload_with_one_use_link() {
    let dir = TestDir::new("audit_guest_reload");
    let mut cfg = SkeinConfig::default();
    cfg.hub.http_addr = "127.0.0.1:0".to_string();
    cfg.hub.manage_local_nats = false;
    cfg.hub.data_dir = dir.display().to_string();
    cfg.memory.provider = "deterministic".to_string();
    cfg.security.mode = SecurityMode::Strict;
    let hub = start_hub(cfg).await.unwrap();
    let base = format!("http://{}", hub.addr);
    let as_caller = |header, value: String| Caller { http: Client::new(), base: base.clone(), header: (header, value) };

    let pw = hash_password("owner-test-password").unwrap();
    let alex = hub.state.db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
    let (_, token) = hub.state.db.create_web_session(&alex.id, "test", "127.0.0.1").unwrap();
    let owner = as_caller("Cookie", format!("skein_session={token}"));
    assert!(owner.call("POST", "/api/v1/projects", json!({"slug": "garden", "name": "Garden"})).await.0.is_success());

    let (_, invite) = owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "Guest1", "max_uses": 1, "scopes": all_scopes()}))
        .await;
    let link = invite["token"].as_str().unwrap().to_string();
    let guest = as_caller("X-Skein-Invite", link);

    // First entry consumes the single use.
    assert_eq!(guest.get("/api/v1/guest/session").await.0, StatusCode::OK);
    // Steady-state API calls and browser reloads (`?resume=1`) keep working for this guest.
    assert_eq!(guest.get("/api/v1/projects/garden/messages?sprint=s1").await.0, StatusCode::OK);
    assert_eq!(guest.get("/api/v1/guest/session?resume=1").await.0, StatusCode::OK);
    // A second fresh visitor without `?resume=1` is refused.
    let (st, body) = guest.get("/api/v1/guest/session").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "ERR:INVITE_MAX_USES");

    hub.server_task.abort();
}

/// An unlimited link lets multiple people join with accounts, and re-accepting the same link
/// does not burn another use (verified on both unlimited and 2-use links).
#[tokio::test]
async fn two_people_on_unlimited_link_and_reaccept_does_not_count_twice() {
    let w = world("audit_unlimited", 0).await;
    let inv_id = w.hub.state.db.list_project_invites("garden").unwrap()[0].id.clone();
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 1);

    // Robin accepts the exact same unlimited link again -> succeeds, use_count stays 1!
    let (st, _) = w.robin.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 1);

    // A second person (Sam) joins with the same unlimited link -> succeeds, use_count becomes 2!
    let nobody = w.caller("X-Test", "1");
    let (st, joined) = nobody
        .call("POST", "/api/v1/invites/accept", json!({"token": w.link, "name": "Sam", "password": "sam-test-password"}))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{joined}");
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 2);
    let sam_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, sam_tok) = w.hub.state.db.create_web_session(&sam_id, "test", "127.0.0.1").unwrap();
    let sam = w.caller("Cookie", &format!("skein_session={sam_tok}"));
    assert_eq!(sam.get("/api/v1/projects/garden/messages?sprint=s1").await.0, StatusCode::OK);

    // On a 2-use link: Robin accepting twice only counts once, so Sam can still use slot #2,
    // and once both accounts joined, the link is refused as a key.
    let (_, inv2) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "Pair", "max_uses": 2, "scopes": all_scopes()}))
        .await;
    let tok2 = inv2["token"].as_str().unwrap().to_string();
    let id2 = inv2["invite"]["id"].as_str().unwrap().to_string();
    assert_eq!(w.robin.call("POST", "/api/v1/invites/accept", json!({"token": tok2})).await.0, StatusCode::OK);
    assert_eq!(w.robin.call("POST", "/api/v1/invites/accept", json!({"token": tok2})).await.0, StatusCode::OK);
    assert_eq!(w.hub.state.db.get_project_invite("garden", &id2).unwrap().unwrap().use_count, 1);
    assert_eq!(sam.call("POST", "/api/v1/invites/accept", json!({"token": tok2})).await.0, StatusCode::OK);
    assert_eq!(w.hub.state.db.get_project_invite("garden", &id2).unwrap().unwrap().use_count, 2);
    let third = w.caller("X-Skein-Invite", &tok2);
    assert_eq!(third.get("/api/v1/projects/garden/messages?sprint=s1").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(third.get("/api/v1/guest/session?resume=1").await.0, StatusCode::UNAUTHORIZED);

    w.hub.server_task.abort();
}

/// An older unused link created before the owner reduced rights cannot restore them,
/// whereas a newer link created after the owner's edit can grant more rights.
#[tokio::test]
async fn newer_link_grants_more_rights_while_older_link_cannot() {
    let w = world("audit_newer_link", 0).await;
    let runners = "/api/v1/projects/garden/runners";

    // Create a second unused invite with full scopes BEFORE the owner reduces Robin's rights.
    let (_, older_inv) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "OlderFull", "max_uses": 0, "scopes": all_scopes()}))
        .await;
    let older_link = older_inv["token"].as_str().unwrap().to_string();

    // Owner reduces Robin's rights (removes can_wake_runners).
    let mut less = all_scopes();
    less["can_wake_runners"] = json!(false);
    let (st, r) = w
        .owner
        .call("PATCH", &format!("/api/v1/people/{}", w.robin_id), json!({"projects": [{"slug": "garden", "scopes": less}]}))
        .await;
    assert!(st.is_success(), "{r}");
    assert_eq!(w.robin.get(runners).await.0, StatusCode::FORBIDDEN);

    // Accepting the older link (created before the owner's edit) must NOT restore can_wake_runners.
    assert_eq!(w.robin.call("POST", "/api/v1/invites/accept", json!({"token": older_link})).await.0, StatusCode::OK);
    assert_eq!(w.robin.get(runners).await.0, StatusCode::FORBIDDEN, "older link must not restore rights");

    // Owner now creates a NEWER link with full scopes -> accepting it DOES grant can_wake_runners!
    let (_, newer_inv) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "NewerFull", "max_uses": 0, "scopes": all_scopes()}))
        .await;
    let newer_link = newer_inv["token"].as_str().unwrap().to_string();
    assert_eq!(w.robin.call("POST", "/api/v1/invites/accept", json!({"token": newer_link})).await.0, StatusCode::OK);
    assert_eq!(w.robin.get(runners).await.0, StatusCode::OK, "newer link from owner should update rights");

    w.hub.server_task.abort();
}

/// Rights reduced before updating to 3.0.2: opening the existing database revokes lingering
/// over-privileged invite links while keeping narrower links intact.
#[test]
fn rights_reduced_before_update_are_revoked_when_database_opens() {
    let dir = TestDir::new("audit_pre_update");
    let db_path = dir.join("skein.db");

    let full_scopes = InviteScopes {
        can_read_board: true,
        can_post_board: true,
        can_claim_tasks: true,
        can_use_scratch: true,
        can_view_skills: true,
        can_view_git: true,
        can_read_plans: true,
        can_read_memory: true,
        can_wake_runners: true,
    };
    let reduced_scopes = InviteScopes {
        can_wake_runners: false,
        can_read_memory: false,
        ..full_scopes.clone()
    };

    let (broad_tok, narrow_tok) = {
        let db = SkeinDb::open(&db_path).unwrap();
        let pw = hash_password("owner-test-password").unwrap();
        let owner = db.create_owner_and_backup_users("Alex", &pw, &pw).unwrap();
        let robin = db.create_member_user("Robin", &pw).unwrap();
        let (broad_inv, broad_tok) = db
            .create_project_invite(
                "garden",
                &CreateInviteRequest {
                    label: "Broad".into(),
                    scopes: full_scopes.clone(),
                    wire_tier: None,
                    max_uses: 0,
                    expires_in_secs: None,
                    created_by: owner.name.clone(),
                    email: None,
                },
            )
            .unwrap();
        let (narrow_inv, narrow_tok) = db
            .create_project_invite(
                "garden",
                &CreateInviteRequest {
                    label: "Narrow".into(),
                    scopes: reduced_scopes.clone(),
                    wire_tier: None,
                    max_uses: 0,
                    expires_in_secs: None,
                    created_by: owner.name,
                    email: None,
                },
            )
            .unwrap();
        db.upsert_project_member("garden", &robin.id, &full_scopes, "Alex").unwrap();
        db.record_invite_use(&broad_inv.id, &robin.id).unwrap();
        db.record_invite_use(&narrow_inv.id, &robin.id).unwrap();

        // Simulate pre-3.0.2 downgrade: project_members has reduced scopes while both invites remain unrevoked.
        db.upsert_project_member("garden", &robin.id, &reduced_scopes, "Alex").unwrap();
        assert!(matches!(db.authenticate_invite_token(&broad_tok, false).unwrap(), InviteAuthResult::Valid(_)));
        assert!(matches!(db.authenticate_invite_token(&narrow_tok, false).unwrap(), InviteAuthResult::Valid(_)));
        (broad_tok, narrow_tok)
    };

    // Reopen DB (simulates starting the upgraded Hub): broad link is revoked, narrow link remains valid!
    let db2 = SkeinDb::open(&db_path).unwrap();
    assert!(matches!(db2.authenticate_invite_token(&broad_tok, false).unwrap(), InviteAuthResult::Revoked));
    assert!(matches!(db2.authenticate_invite_token(&narrow_tok, false).unwrap(), InviteAuthResult::Valid(_)));
}

/// Opening a used-up 1-use link that is neither revoked nor expired succeeds without counting
/// another use or recording a failed sign-in for both the member who already joined with it and
/// the Hub owner, while another person is still refused.
#[tokio::test]
async fn your_own_used_up_link_and_owner_opening_friends_link_succeed() {
    let w = world("audit_own_spent", 1).await;
    let inv_id = w.hub.state.db.list_project_invites("garden").unwrap()[0].id.clone();
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 1);

    // 1-use link, same person accepts twice -> second time 200, use_count still 1.
    let (st, body) = w.robin.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 1);

    // The owner opens the 1-use link Robin used up -> 200, use_count still 1, not recorded as a use.
    let (st, body) = w.owner.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(w.hub.state.db.get_project_invite("garden", &inv_id).unwrap().unwrap().use_count, 1);

    // Starting OAuth with the spent link is allowed so the callback can still recognize Robin or the owner.
    let nobody = w.caller("X-Test", "1");
    let (st, body) = nobody
        .call("POST", "/api/v1/invites/accept/oauth", json!({"token": w.link, "provider": "github"}))
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        w.hub.state.access_shield.auth_failures.read().unwrap().is_empty(),
        "own spent link and owner opening a friend's spent link must not record failed sign-ins"
    );

    // Another existing member (Sam) who did NOT join with this 1-use link is still refused.
    let (_, other_inv) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "Sam", "max_uses": 1, "scopes": all_scopes()}))
        .await;
    let sam_link = other_inv["token"].as_str().unwrap().to_string();
    let (st, joined) = nobody
        .call("POST", "/api/v1/invites/accept", json!({"token": sam_link, "name": "Sam", "password": "sam-test-password"}))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{joined}");
    let sam_id = joined["user"]["id"].as_str().unwrap().to_string();
    let (_, sam_tok) = w.hub.state.db.create_web_session(&sam_id, "test", "127.0.0.1").unwrap();
    let sam = w.caller("Cookie", &format!("skein_session={sam_tok}"));
    let (st, body) = sam.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "ERR:INVITE_MAX_USES");

    // A brand-new account trying to register with the spent 1-use link is still refused.
    let (st, body) = nobody
        .call("POST", "/api/v1/invites/accept", json!({"token": w.link, "name": "Pat", "password": "pat-test-password"}))
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "ERR:INVITE_MAX_USES");

    // Once revoked, neither Robin nor the owner nor OAuth start can open it.
    w.hub.state.db.revoke_project_invite("garden", &inv_id).unwrap();
    assert_eq!(w.robin.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(w.owner.call("POST", "/api/v1/invites/accept", json!({"token": w.link})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        nobody
            .call("POST", "/api/v1/invites/accept/oauth", json!({"token": w.link, "provider": "github"}))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    w.hub.server_task.abort();
}

/// Editing another project of Robin's under People must not bump `garden`'s `updated_at`,
/// so a newer link created for `garden` still updates Robin's rights in `garden`.
#[tokio::test]
async fn editing_another_project_does_not_block_a_newer_link_for_this_project() {
    let w = world("audit_other_project", 0).await;
    assert!(w.owner.call("POST", "/api/v1/projects", json!({"slug": "secret", "name": "Secret"})).await.0.is_success());

    // Lower Robin's rights in `garden` and add Robin to `secret` with full rights.
    let mut less_garden = all_scopes();
    less_garden["can_wake_runners"] = json!(false);
    let (st, r) = w
        .owner
        .call(
            "PATCH",
            &format!("/api/v1/people/{}", w.robin_id),
            json!({"projects": [
                {"slug": "garden", "scopes": less_garden},
                {"slug": "secret", "scopes": all_scopes()}
            ]}),
        )
        .await;
    assert!(st.is_success(), "{r}");
    assert_eq!(w.robin.get("/api/v1/projects/garden/runners").await.0, StatusCode::FORBIDDEN);

    // Owner creates a NEWER link for `garden` with more rights (`can_wake_runners = true`).
    let (_, newer_garden) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "GardenUpgrade", "max_uses": 0, "scopes": all_scopes()}))
        .await;
    let newer_garden_link = newer_garden["token"].as_str().unwrap().to_string();

    // Before Robin accepts it, the owner edits Robin's OTHER project (`secret`) under People,
    // leaving `garden`'s scopes untouched.
    let mut less_secret = all_scopes();
    less_secret["can_read_memory"] = json!(false);
    let (st, r) = w
        .owner
        .call(
            "PATCH",
            &format!("/api/v1/people/{}", w.robin_id),
            json!({"projects": [
                {"slug": "garden", "scopes": less_garden},
                {"slug": "secret", "scopes": less_secret}
            ]}),
        )
        .await;
    assert!(st.is_success(), "{r}");

    // Robin now accepts the newer `garden` link -> `garden` rights ARE updated, while `secret` stays reduced!
    let (st, body) = w.robin.call("POST", "/api/v1/invites/accept", json!({"token": newer_garden_link})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        w.robin.get("/api/v1/projects/garden/runners").await.0,
        StatusCode::OK,
        "editing another project must not make the newer garden link count as older"
    );
    assert_eq!(
        w.robin.get("/api/v1/projects/secret/memory/sessions").await.0,
        StatusCode::FORBIDDEN,
        "secret rights must remain reduced"
    );

    w.hub.server_task.abort();
}

/// Accepting a newer link with fewer rights immediately revokes the older, wider link
/// without waiting for a restart or database reopen.
#[tokio::test]
async fn accepting_a_newer_link_with_fewer_rights_revokes_older_wider_link_immediately() {
    let w = world("audit_narrower_link", 0).await;
    let runners = "/api/v1/projects/garden/runners";
    let old_link_caller = w.caller("X-Skein-Invite", &w.link);
    assert_eq!(old_link_caller.get(runners).await.0, StatusCode::OK);

    // Owner creates a newer link for `garden` with fewer rights (no can_wake_runners).
    let mut less = all_scopes();
    less["can_wake_runners"] = json!(false);
    let (_, narrow_inv) = w
        .owner
        .call("POST", "/api/v1/projects/garden/invites", json!({"label": "Narrow", "max_uses": 0, "scopes": less}))
        .await;
    let narrow_link = narrow_inv["token"].as_str().unwrap().to_string();
    let narrow_id = narrow_inv["invite"]["id"].as_str().unwrap().to_string();

    // Robin accepts the newer, narrower link -> rights narrow AND the older wider link is revoked at once.
    let (st, body) = w.robin.call("POST", "/api/v1/invites/accept", json!({"token": narrow_link})).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(w.robin.get(runners).await.0, StatusCode::FORBIDDEN);

    let (st, body) = old_link_caller.get(runners).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "ERR:INVITE_INVALID");

    // The newer narrower link itself remains active.
    assert_eq!(w.hub.state.db.get_project_invite("garden", &narrow_id).unwrap().unwrap().status, "active");

    w.hub.server_task.abort();
}
