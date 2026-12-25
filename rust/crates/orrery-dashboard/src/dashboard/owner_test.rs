//! packages/daemon/test/dashboard-session-management-2017.test.ts and
//! packages/daemon/test/dashboard-signin-2018.test.ts: the owner's view of the browsers signed in, and
//! signing a browser in by approving it in the app. `sessions_test.rs` and `signin_test.rs` have the
//! tables alone.

use std::ops::Deref;
use std::time::Duration;

use orrery_auth::audit::{AuditEvent, AuditRecord};
use orrery_auth::errors::code_of;
use orrery_auth::principal::{Grant, Principal, PrincipalKind, ResourceScope, RunScope, unrestricted};
use orrery_base::{Json, Promise, json};
use orrery_js::json as js;
use orrery_testkit::{TempWorkspace, local, local_paused, settle, until};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use super::super::methods::is_dashboard_method;
use super::super::site_testing::*;
use super::super::testing::Reply;
use super::*;

const HOUR: u64 = 3_600_000;
const NOBODY: &str = "ds_AAAAAAAAAAAAAAAA";
const OWNER_METHODS: [&str; 3] = [
    DASHBOARD_STATUS_METHOD,
    DASHBOARD_SESSIONS_LIST_METHOD,
    DASHBOARD_SESSIONS_REVOKE_METHOD,
];
const SIGNIN_METHODS: [&str; 3] = [
    DASHBOARD_SIGNIN_PENDING_METHOD,
    DASHBOARD_SIGNIN_APPROVE_METHOD,
    DASHBOARD_SIGNIN_DENY_METHOD,
];

/// Params each method takes.
fn params_for(method: &str) -> Json {
    match method {
        DASHBOARD_SESSIONS_REVOKE_METHOD => json!({ "id": NOBODY }),
        DASHBOARD_SIGNIN_APPROVE_METHOD | DASHBOARD_SIGNIN_DENY_METHOD => json!({ "code": "ABCD-EFGH" }),
        _ => json!({}),
    }
}

/// A daemon, and its owner's and a viewer's credentials.
struct Owned {
    site: Rc<Site>,
    owner: String,
    viewer: String,
    viewer_id: String,
}

impl Deref for Owned {
    type Target = Site;
    fn deref(&self) -> &Site {
        &self.site
    }
}

impl Owned {
    async fn new(options: SiteOptions) -> Self {
        let site = Site::new(options);
        let owner = site.issue("owner", PresetName::Owner).await.token;
        let viewer = site.issue("viewer", PresetName::Viewer).await;
        Owned {
            site,
            owner,
            viewer: viewer.token,
            viewer_id: viewer.credential.id,
        }
    }

    #[track_caller]
    fn unwrap<T: DeserializeOwned>(answered: std::result::Result<Json, String>) -> T {
        js::from_value(answered.unwrap()).unwrap()
    }
    async fn call<T: DeserializeOwned>(&self, method: &str, params: Json) -> T {
        Self::unwrap(self.rpc(&self.owner, method, params).await)
    }
    async fn status(&self) -> DashboardStatusResult {
        self.call(DASHBOARD_STATUS_METHOD, json!({})).await
    }
    async fn listed(&self) -> Vec<DashboardSessionRow> {
        let listed: DashboardSessionsListResult = self.call(DASHBOARD_SESSIONS_LIST_METHOD, json!({})).await;
        listed.sessions
    }
    async fn pending(&self) -> Vec<DashboardSignInRequest> {
        let pending: DashboardSignInPendingResult = self.call(DASHBOARD_SIGNIN_PENDING_METHOD, json!({})).await;
        pending.requests
    }
    async fn waiting_codes(&self) -> Vec<String> {
        self.pending().await.into_iter().map(|request| request.code).collect()
    }
    async fn approve_as(&self, token: &str, params: Json) -> DashboardSignInApproveResult {
        Self::unwrap(self.rpc(token, DASHBOARD_SIGNIN_APPROVE_METHOD, params).await)
    }
    async fn approve(&self, code: &str) -> DashboardSignInApproveResult {
        self.approve_as(&self.owner, json!({ "code": code })).await
    }
    async fn approved(&self, code: &str) -> DashboardSignInApproveResultApproved {
        approved(self.approve(code).await)
    }
    async fn deny(&self, code: &str) -> bool {
        let answered: DashboardSignInDenyResult =
            self.call(DASHBOARD_SIGNIN_DENY_METHOD, json!({ "code": code })).await;
        answered.denied
    }

    async fn asked(&self, listener: DashboardListener) -> Asked {
        self.asked_from(ask(listener)).await
    }
    async fn asked_from(&self, ask: Ask) -> Asked {
        Asked::read(self.send(ask).await)
    }
    async fn wait(&self, listener: DashboardListener, cookie: &str) -> Reply {
        self.send(wait(listener, cookie)).await
    }
    async fn waits(&self, asked: &Asked) -> bool {
        let answer = self.wait(Main, &asked.cookie).await;
        answer.status == 200 && answer.json()["state"] == "waiting"
    }
    async fn live(&self, listener: DashboardListener, cookie: &str) -> bool {
        self.send(who_is(listener, cookie)).await.status == 200
    }
    /// Every request so far has ended, and every limiter's window has passed.
    async fn later(&self) {
        sleep(Duration::from_millis(DASHBOARD_SIGNIN_LIMITS.ttl_ms as u64 + 60_000)).await;
    }
}

#[track_caller]
fn approved(answered: DashboardSignInApproveResult) -> DashboardSignInApproveResultApproved {
    match answered {
        DashboardSignInApproveResult::Approved(approved) => approved,
        other => panic!("not approved: {other:?}"),
    }
}
fn is_approved(answered: &DashboardSignInApproveResult) -> bool {
    matches!(answered, DashboardSignInApproveResult::Approved(_))
}

fn ask(listener: DashboardListener) -> Ask {
    Ask::new(listener, "POST", DASHBOARD_SIGNIN_PATH).body("{}")
}
fn wait(listener: DashboardListener, cookie: &str) -> Ask {
    Ask::new(listener, "POST", DASHBOARD_SIGNIN_WAIT_PATH)
        .cookie(cookie)
        .body("{}")
}

/// A browser that asked: its pre-session cookie and the code it shows.
struct Asked {
    cookie: String,
    code: String,
    reply: Reply,
}

impl Asked {
    #[track_caller]
    fn read(reply: Reply) -> Self {
        assert_eq!(reply.status, 200, "{}", reply.body);
        let start: DashboardSignInStart = js::from_value(reply.json()).unwrap();
        let cookie = named(&reply, "orrery-dash-pending").expect("a pre-session cookie");
        Asked {
            cookie,
            code: start.code,
            reply,
        }
    }
}

/// The cookie of `name` that `reply` sets, under either listener kind's name.
fn named(reply: &Reply, name: &str) -> Option<String> {
    let set = reply.cookies();
    let pairs = set.iter().filter_map(|set| set.split(';').next());
    let mut held = pairs.filter(|pair| {
        let held = pair.split('=').next().unwrap();
        held.strip_prefix("__Host-").unwrap_or(held) == name
    });
    held.next().map(ToOwned::to_owned)
}
fn session_of(reply: &Reply) -> String {
    named(reply, "orrery-dash").expect("a session cookie")
}
fn value_of(cookie: &str) -> &str {
    cookie.split_once('=').unwrap().1
}
fn clears_pending(reply: &Reply) -> bool {
    let cleared = |set: &&str| set.contains("pending=; ") && set.contains("Max-Age=0");
    reply.cookies().iter().any(cleared)
}

/// The records of `event` for `reason`.
fn records(site: &Site, event: AuditEvent, reason: &str) -> Vec<AuditRecord> {
    let mut held = site.records();
    held.retain(|record| record.event == event && record.reason.as_deref() == Some(reason));
    held
}

// ---------------------------------------------------------------- #2017: the browsers signed in

#[test]
fn answers_the_owners_methods_and_no_browser_session_may_call_them() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        for method in OWNER_METHODS.into_iter().chain(SIGNIN_METHODS) {
            assert!(daemon.answers(method) && !is_dashboard_method(method), "{method}");
        }
        let panel = daemon.issue("panel", PresetName::Dashboard).await.token;
        for token in [&daemon.viewer, &panel] {
            for method in OWNER_METHODS.into_iter().chain(SIGNIN_METHODS) {
                let answered = daemon.rpc(token, method, params_for(method)).await;
                assert_eq!(answered, Err("AUTH_FORBIDDEN".to_owned()), "{method}");
            }
        }
        for listener in DASHBOARD_LISTENERS {
            let cookie = daemon.sign_in(listener, &daemon.owner).await;
            for method in OWNER_METHODS.into_iter().chain(SIGNIN_METHODS) {
                let reply = daemon
                    .send(rpc_with(listener, &cookie, method, params_for(method)))
                    .await;
                assert_eq!(reply.code().as_deref(), Some("AUTH_FORBIDDEN"), "{listener} {method}");
            }
            assert_eq!(daemon.last().event, AuditEvent::AuthzDenied);
            assert_eq!(daemon.last().reason.as_deref(), Some("not-a-dashboard-method"));
        }
    });
}

#[test]
fn says_where_the_dashboard_is_served_its_role_and_how_many_sessions_are_open() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let status = daemon.status().await;
        assert!(status.served && status.members.is_empty());
        assert_eq!(status.role, DashboardStatusResultRole::Standalone);
        assert_eq!((status.sessions.open, status.sessions.max), (0, 32));
        let lan = format!("https://{}/dashboard/", lan_host());
        let shown: Vec<_> = status
            .listeners
            .iter()
            .map(|one| (one.name, one.url.as_str()))
            .collect();
        let main = format!("{MAIN_ORIGIN}/dashboard/");
        let ingress = format!("{INGRESS_ORIGIN}/dashboard/");
        let wanted: [(DashboardListener, &str); 3] = [(Main, &main), (TailnetIngress, &ingress), (Lan, &lan)];
        assert_eq!(shown, wanted);
        // Only the listener with a certificate of its own names one.
        let printed: Vec<bool> = status.listeners.iter().map(|one| one.fingerprint.is_some()).collect();
        assert_eq!(printed, [false, false, true]);
    });
}

#[test]
fn lists_a_session_by_a_public_id_with_its_client_address_and_never_its_cookie_or_a_token() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let reply = daemon.send(sign_in(Lan, &daemon.viewer).peer("192.168.1.77")).await;
        let cookie = session_of(&reply);
        let rows = daemon.listed().await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!((row.principal.as_str(), row.listener), ("viewer", Lan));
        assert_eq!(row.credential_id, daemon.viewer_id);
        assert_eq!((row.remote.as_deref(), row.streams), (Some("192.168.1.77"), 0));
        assert!(row.id.starts_with("ds_") && row.id.len() == 19);
        assert!(date::parse(&row.idle_expires_at) <= date::parse(&row.expires_at));
        // Nothing in the answer is the cookie, its hash, or any part of a token.
        let shown = js::stringify(&js::to_value(&rows));
        let value = value_of(&cookie);
        assert!(!shown.contains(value) && !shown.contains(&crypto::sha256_hex(value)));
        for token in [&daemon.owner, &daemon.viewer] {
            assert!(!shown.contains(token.split('.').nth(2).unwrap()));
        }
        // The audit record of the sign-in names the same public id, and the client.
        let opened = daemon.last_of(AuditEvent::SessionOpened);
        assert_eq!(opened.remote.as_deref(), Some("192.168.1.77"));
        assert_eq!(
            js::to_value(&opened.target),
            json!({ "listener": "lan", "session": row.id })
        );
        assert_eq!(daemon.status().await.sessions.open, 1);
        daemon.send(sign_out(Lan, &cookie)).await;
        assert_eq!(daemon.listed().await, []);
    });
}

#[test]
fn revokes_one_session_its_next_request_is_refused_its_streams_end_and_the_credential_still_signs_in() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = daemon.sign_in(listener, &daemon.viewer).await;
            let other = daemon.sign_in(listener, &daemon.viewer).await;
            let stream = daemon.stream(listener, &cookie).await;
            let rows = daemon.listed().await;
            let row = rows
                .iter()
                .find(|row| row.listener == listener && row.streams == 1)
                .unwrap();
            let before = daemon.records().len();
            let revoke = json!({ "id": row.id });
            let revoked: Json = daemon.call(DASHBOARD_SESSIONS_REVOKE_METHOD, revoke.clone()).await;
            assert_eq!(revoked, json!({ "id": row.id, "revoked": true }));
            // The stream ends now, not at the next revalidation.
            settle().await;
            assert!(stream.ended());
            let refused = daemon.send(who_is(listener, &cookie)).await;
            assert_eq!(refused.refusal(), (401, "AUTH_INVALID".to_owned()));
            assert_eq!(
                daemon.send(rpc(listener, &cookie, "dashboard.session")).await.status,
                401
            );
            // Only that session: the other one made from the same credential still answers, and the
            // credential is untouched.
            assert!(daemon.live(listener, &other).await);
            daemon.sign_in(listener, &daemon.viewer).await;

            let since = js::to_value(&daemon.records()[before..]);
            let since = since.as_array().unwrap();
            let operation = since
                .iter()
                .find(|one| one["operation"] == DASHBOARD_SESSIONS_REVOKE_METHOD);
            let operation = operation.unwrap();
            assert_eq!(
                (&operation["event"], &operation["outcome"]),
                (&json!("operation"), &json!("succeeded"))
            );
            assert_eq!(operation["target"], json!({ "id": row.id }));
            assert_eq!(operation["actor"]["principal"], "owner");
            let closed = since.iter().find(|one| one["event"] == "session.closed").unwrap();
            assert_eq!(closed["reason"], "revoked");
            assert_eq!(closed["target"], json!({ "listener": listener, "session": row.id }));
            assert_eq!(closed["actor"]["principal"], "viewer");
            assert_eq!(closed["actor"]["credential"], json!(daemon.viewer_id));
            // Asking twice is safe, and an id nobody holds is no session.
            let again: Json = daemon.call(DASHBOARD_SESSIONS_REVOKE_METHOD, revoke).await;
            assert_eq!(again, json!({ "id": row.id, "revoked": false }));
        }
        daemon.sweep();
    });
}

#[test]
fn refuses_an_id_that_is_not_a_public_id_and_never_takes_a_cookie_value_for_one() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let cookie = daemon.sign_in(Main, &daemon.viewer).await;
        for id in [value_of(&cookie), "ds_short", "AAAAAAAAAAAAAAAAAAA", ""] {
            let answered = daemon
                .rpc(&daemon.owner, DASHBOARD_SESSIONS_REVOKE_METHOD, json!({ "id": id }))
                .await;
            assert_eq!(answered, Err("PROTOCOL_MESSAGE".to_owned()), "{id}");
        }
        assert!(daemon.live(Main, &cookie).await);
    });
}

#[test]
fn ends_a_session_whose_credential_was_revoked_as_it_lists_and_says_so_in_the_audit_log() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let issued = daemon.issue("short", PresetName::Viewer).await;
        let cookie = daemon.sign_in(Main, &issued.token).await;
        let rows = daemon.listed().await;
        assert_eq!(rows.len(), 1);
        daemon.credentials.revoke(&issued.credential.id).await.unwrap();
        assert_eq!(daemon.listed().await, []);
        let closed = daemon.last_of(AuditEvent::SessionClosed);
        assert_eq!(closed.reason.as_deref(), Some("credential-revoked"));
        let target = json!({ "listener": "main", "session": rows[0].id });
        assert_eq!(js::to_value(&closed.target), target);
        assert!(!daemon.live(Main, &cookie).await);
    });
}

#[test]
fn has_no_write_on_a_daemon_that_does_not_write() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions {
            writes: false,
            ..SiteOptions::default()
        })
        .await;
        assert!(daemon.answers(DASHBOARD_STATUS_METHOD) && daemon.answers(DASHBOARD_SESSIONS_LIST_METHOD));
        for method in [DASHBOARD_SESSIONS_REVOKE_METHOD].into_iter().chain(SIGNIN_METHODS) {
            assert!(!daemon.answers(method));
            assert!(daemon.rpc(&daemon.owner, method, params_for(method)).await.is_err());
        }
        // Nor the routes a browser would ask by.
        for path in [DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH] {
            let asked = Ask::new(Main, "POST", path).body("{}");
            assert!(daemon.open(asked).await.is_none(), "{path}");
        }
    });
}

#[test]
fn says_the_dashboard_is_not_served_when_no_listener_carries_it_and_nothing_waits() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions {
            listeners: vec![],
            ..SiteOptions::default()
        })
        .await;
        let status: Json = daemon.call(DASHBOARD_STATUS_METHOD, json!({})).await;
        let wanted = json!({
            "served": false,
            "listeners": [],
            "role": "standalone",
            "sessions": { "open": 0, "max": 32 },
            "members": [],
        });
        assert_eq!(status, wanted);
        assert_eq!(daemon.listed().await, []);
        let revoked: Json = daemon
            .call(DASHBOARD_SESSIONS_REVOKE_METHOD, json!({ "id": NOBODY }))
            .await;
        assert_eq!(revoked, json!({ "id": NOBODY, "revoked": false }));
        assert_eq!(daemon.pending().await, []);
        assert!(!is_approved(&daemon.approve("ABCD-EFGH").await));
        assert!(!daemon.deny("ABCD-EFGH").await);
    });
}

#[test]
fn drops_an_idle_session_from_the_list_and_never_lists_one_past_its_end() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let cookie = daemon.sign_in(Main, &daemon.viewer).await;
        let row = daemon.listed().await.remove(0);
        assert_eq!(row.created_at, "2026-12-11T00:00:00.000Z");
        assert_eq!(row.idle_expires_at, "2026-12-11T12:00:00.000Z");
        assert_eq!(row.expires_at, "2026-12-18T00:00:00.000Z");
        // Used an hour later: its idle end moves, its end does not.
        sleep(Duration::from_millis(HOUR)).await;
        assert!(daemon.live(Main, &cookie).await);
        let row = daemon.listed().await.remove(0);
        assert_eq!(row.last_seen_at, "2026-12-11T01:00:00.000Z");
        assert_eq!(row.idle_expires_at, "2026-12-11T13:00:00.000Z");
        assert_eq!(row.expires_at, "2026-12-18T00:00:00.000Z");
        // Twelve idle hours later it is gone from the list, and its cookie is no session.
        sleep(Duration::from_millis(12 * HOUR)).await;
        assert_eq!(daemon.listed().await, []);
        assert!(!daemon.live(Main, &cookie).await);
    });
}

// ---------------------------------------------------------------- #2018: approving a browser

#[test]
fn signs_in_exactly_the_browser_that_asked_with_a_fresh_credential_nobody_sees_the_token_of() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        for listener in DASHBOARD_LISTENERS {
            daemon.later().await;
            let before = daemon.records().len();
            let asking = match listener {
                Main => ask(Main).peer("127.0.0.42"),
                _ => ask(listener),
            };
            let remote = match listener {
                Main => "127.0.0.42",
                TailnetIngress => TAILNET_PEER,
                Lan => NEIGHBOUR,
            };
            let browser = daemon.asked_from(asking).await;
            let (left, right) = browser.code.split_once('-').unwrap();
            let drawn =
                |half: &str| half.len() == 4 && half.chars().all(|c| DASHBOARD_SIGNIN_CODE_ALPHABET.contains(c));
            assert!(drawn(left) && drawn(right), "{}", browser.code);
            // The cookie is HttpOnly, SameSite=Strict and lives as long as the request; Secure and
            // __Host- on https.
            let set = browser.reply.cookies()[0].to_owned();
            assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"), "{set}");
            assert!(set.contains(&format!("Max-Age={}", DASHBOARD_SIGNIN_LIMITS.ttl_ms / 1000)));
            let secure = set.starts_with("__Host-orrery-dash-pending=") && set.contains("; Secure");
            assert_eq!(secure, listener != Main);
            // The code is in no header or cookie: the answer's body only.
            assert!(!format!("{:?}", browser.reply.headers).contains(&browser.code));

            // The owner sees it with its listener and client address.
            let rows = daemon.pending().await;
            let row = rows.iter().find(|row| row.code == browser.code).unwrap();
            assert_eq!((row.listener, row.remote.as_deref()), (listener, Some(remote)));

            // Waiting says waiting and when it ends, and nothing else.
            let waiting = daemon.wait(listener, &browser.cookie).await;
            let wanted = json!({ "state": "waiting", "expiresAt": row.expires_at });
            assert_eq!((waiting.status, waiting.json()), (200, wanted));
            assert!(waiting.cookies().is_empty());

            // Another browser that learned the code: one with no cookie, one with its own request.
            let other = daemon.asked(listener).await;
            let made = daemon.approved(&browser.code.to_lowercase()).await;
            assert_eq!(made.preset, DashboardSignInPreset::Dashboard);
            let drawn = made.principal.strip_prefix(&format!("browser-{listener}-")).unwrap();
            assert!(drawn.len() == 8 && drawn.bytes().all(|byte| byte.is_ascii_alphanumeric()));
            let end = daemon.clock.now() + 7 * 24 * 3_600_000;
            assert_eq!(date::parse(&made.expires_at), Some(end));
            assert_eq!(daemon.wait(listener, "").await.status, 401);
            assert_eq!(daemon.wait(listener, &other.cookie).await.json()["state"], "waiting");
            // No longer listed as waiting once approved.
            assert!(!daemon.waiting_codes().await.contains(&browser.code));

            // The browser that asked gets the session, once, and its pre-session cookie is cleared.
            let claimed = daemon.wait(listener, &browser.cookie).await;
            assert_eq!(claimed.status, 200, "{}", claimed.body);
            let answer = claimed.json();
            assert_eq!(answer["state"], "approved");
            assert_eq!(answer["session"]["principal"], json!(made.principal));
            assert_eq!(answer["session"]["credentialId"], json!(made.credential_id));
            assert_eq!(answer["session"]["listener"], json!(listener));
            assert!(clears_pending(&claimed));
            let session = session_of(&claimed);
            let who = daemon.send(who_is(listener, &session)).await.json();
            assert_eq!(
                (&who["principal"], &who["mode"]),
                (&json!(made.principal), &json!("read-only"))
            );
            assert_eq!(daemon.wait(listener, &browser.cookie).await.status, 401);

            // The credential is an ordinary one: listed, read-only, expiring, never the owner's grants.
            let listed = daemon.credentials.list();
            let listed = listed.iter().find(|one| one.id == made.credential_id).unwrap();
            let shown = js::to_value(listed);
            assert_eq!(shown["principal"], json!(made.principal));
            assert_eq!(shown["expiresAt"], json!(made.expires_at));
            assert!(
                !shown["permissions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("config.write"))
            );
            let label = format!("dashboard sign-in approved for a browser on {listener} from {remote}");
            assert_eq!(shown["label"], json!(label));

            // Nothing the daemon answered or audited carries the token's secret; the audit names the
            // credential and never the code.
            let since = js::to_value(&daemon.records()[before..]);
            let since = since.as_array().unwrap();
            let operation = since
                .iter()
                .find(|one| one["operation"] == DASHBOARD_SIGNIN_APPROVE_METHOD);
            let operation = operation.unwrap();
            assert_eq!(
                (&operation["event"], &operation["outcome"]),
                (&json!("operation"), &json!("succeeded"))
            );
            assert_eq!(operation["target"], json!({ "credentialId": made.credential_id }));
            assert_eq!(operation["actor"]["principal"], "owner");
            let opened = since.iter().find(|one| one["event"] == "session.opened").unwrap();
            assert_eq!(opened["reason"], "approved");
            assert_eq!(opened["actor"]["principal"], json!(made.principal));
            assert_eq!(opened["actor"]["credential"], json!(made.credential_id));
            let asked = since.iter().find(|one| one["event"] == "signin.requested").unwrap();
            assert_eq!(asked["target"], json!({ "listener": listener }));
            let audited = js::stringify(&json!(since));
            for hidden in [&browser.code, &browser.code.replace('-', ""), value_of(&browser.cookie)] {
                assert!(!audited.contains(hidden), "{hidden}");
            }
            let answered = js::stringify(&js::to_value(&made));
            for text in [&answered, &claimed.body, &waiting.body, &browser.reply.body] {
                assert!(!text.contains("orca1."));
            }
        }
        daemon.sweep();
    });
}

#[test]
fn makes_a_session_listed_and_revocable_as_a_pasted_credentials_is() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let browser = daemon.asked(Main).await;
        let viewer = json!({ "code": browser.code, "preset": "viewer" });
        let made = approved(daemon.approve_as(&daemon.owner, viewer).await);
        assert_eq!(made.preset, DashboardSignInPreset::Viewer);
        let session = session_of(&daemon.wait(Main, &browser.cookie).await);
        let rows = daemon.listed().await;
        let row = rows.iter().find(|row| row.credential_id == made.credential_id).unwrap();
        assert_eq!((&row.principal, row.listener), (&made.principal, Main));
        // Revoked by its public id: the session ends, the credential is untouched.
        let revoked: Json = daemon
            .call(DASHBOARD_SESSIONS_REVOKE_METHOD, json!({ "id": row.id }))
            .await;
        assert_eq!(revoked["revoked"], json!(true));
        assert!(!daemon.live(Main, &session).await);
        assert!(daemon.credentials.current(&made.credential_id).is_ok());

        // Another approval, then the credential revoked: that session ends too.
        let again = daemon.asked(Main).await;
        let second = daemon.approved(&again.code).await;
        let session = session_of(&daemon.wait(Main, &again.cookie).await);
        assert!(daemon.live(Main, &session).await);
        daemon.credentials.revoke(&second.credential_id).await.unwrap();
        assert!(!daemon.live(Main, &session).await);
    });
}

#[test]
fn refuses_a_request_the_owner_denied_and_voids_one_after_three_wrong_codes() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let denied = daemon.asked(Main).await;
        assert!(daemon.deny(&denied.code).await);
        let refused = daemon.wait(Main, &denied.cookie).await;
        assert_eq!(refused.refusal(), (401, "AUTH_INVALID".to_owned()));
        assert!(clears_pending(&refused));
        assert!(!is_approved(&daemon.approve(&denied.code).await));

        let browser = daemon.asked_from(ask(Main).peer("127.0.0.43")).await;
        let wrong = match browser.code.starts_with("2222") {
            true => "3333-3333",
            false => "2222-2222",
        };
        for _ in 1..DASHBOARD_SIGNIN_LIMITS.max_wrong_answers {
            assert!(!is_approved(&daemon.approve(wrong).await));
        }
        // Two wrong answers: it still waits.
        assert_eq!(daemon.waiting_codes().await, std::slice::from_ref(&browser.code));
        // The third wrong answer (a deny counts too) voids it: the right code then signs in nobody.
        assert!(!daemon.deny(wrong).await);
        assert_eq!(daemon.pending().await, []);
        assert!(!is_approved(&daemon.approve(&browser.code).await));
        assert_eq!(daemon.wait(Main, &browser.cookie).await.status, 401);
        let voided = records(&daemon, AuditEvent::SigninEnded, "voided");
        assert_eq!(voided[0].remote.as_deref(), Some("127.0.0.43"));
        // A malformed code is refused before it is compared, and is no wrong answer.
        for code in ["", "ABCD-EFG", "ABCD-EFGO", "ABCD-EFGH-J", "abcdefgh1"] {
            let code = json!({ "code": code });
            let answered = daemon
                .rpc(&daemon.owner, DASHBOARD_SIGNIN_APPROVE_METHOD, code.clone())
                .await;
            assert_eq!(answered, Err("PROTOCOL_MESSAGE".to_owned()), "{code}");
        }
    });
}

#[test]
fn expires_a_request_after_five_minutes_and_revokes_an_approval_nobody_claimed() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let ttl = Duration::from_millis(DASHBOARD_SIGNIN_LIMITS.ttl_ms as u64);
        let lapsed = daemon.asked(Main).await;
        sleep(ttl).await;
        assert_eq!(daemon.wait(Main, &lapsed.cookie).await.status, 401);
        assert!(!is_approved(&daemon.approve(&lapsed.code).await));

        sleep(Duration::from_millis(60_000)).await;
        let unclaimed = daemon.asked(Main).await;
        let made = daemon.approved(&unclaimed.code).await;
        assert!(daemon.credentials.current(&made.credential_id).is_ok());
        sleep(ttl).await;
        assert_eq!(daemon.pending().await, []);
        until(|| daemon.credentials.current(&made.credential_id).is_err()).await;
        assert_eq!(daemon.wait(Main, &unclaimed.cookie).await.status, 401);
        assert_eq!(records(&daemon, AuditEvent::SigninEnded, "expired-unclaimed").len(), 1);
    });
}

#[test]
fn checks_the_approvals_end_before_the_code_so_a_mistyped_date_is_no_wrong_answer() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let browser = daemon.asked(Main).await;
        let now = daemon.clock.now();
        for end in [now + 30_000, now + 31 * 24 * 3_600_000] {
            let params = json!({ "code": browser.code, "expiresAt": iso_from_ms(end) });
            let answered = daemon.rpc(&daemon.owner, DASHBOARD_SIGNIN_APPROVE_METHOD, params).await;
            assert_eq!(answered, Err("PROTOCOL_MESSAGE".to_owned()));
        }
        assert_eq!(daemon.waiting_codes().await, std::slice::from_ref(&browser.code));
        let end = iso_from_ms(now + 3_600_000);
        let params = json!({ "code": browser.code, "expiresAt": end });
        assert_eq!(approved(daemon.approve_as(&daemon.owner, params).await).expires_at, end);
        // The session ends no later than its credential.
        let claimed = daemon.wait(Main, &browser.cookie).await.json();
        assert_eq!(claimed["session"]["expiresAt"], json!(end));
    });
}

#[test]
fn limits_asking_per_address_before_any_work_and_holds_at_most_five_requests() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let from = |n: u8| ask(Main).peer(&format!("127.0.0.{n}"));
        // Three a minute from one address; the fourth is refused and nothing is made.
        for _ in 0..DASHBOARD_SIGNIN_LIMITS.starts_per_address {
            daemon.asked_from(from(50)).await;
        }
        let limited = daemon.send(from(50)).await;
        assert_eq!(limited.status, 429);
        assert!(limited.header("retry-after").unwrap().parse::<i64>().unwrap() > 0);
        assert!(limited.cookies().is_empty());
        assert_eq!(daemon.pending().await.len(), 3);
        let last = daemon.last();
        assert_eq!(last.reason.as_deref(), Some("dashboard-signin-rate-limited"));
        assert_eq!(last.remote.as_deref(), Some("127.0.0.50"));
        // Five at most wait on the daemon, whoever asks.
        daemon.asked_from(from(51)).await;
        daemon.asked_from(from(52)).await;
        assert_eq!(daemon.send(from(53)).await.status, 429);
        assert_eq!(daemon.last().reason.as_deref(), Some("dashboard-signin-full"));
        assert_eq!(daemon.pending().await.len() as i64, DASHBOARD_SIGNIN_LIMITS.max_waiting);
    });
}

#[test]
fn takes_requests_that_arrive_together_against_the_same_limit() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let asking = (0..6).map(|_| daemon.send(ask(Main).peer("127.0.0.60")));
        let replies = futures_util::future::join_all(asking).await;
        let of = |status: u16| replies.iter().filter(|reply| reply.status == status).count();
        assert_eq!((of(200), of(429)), (3, 3));
    });
}

#[test]
fn replaces_a_browsers_own_earlier_request_when_it_asks_again() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let first = daemon.asked(Main).await;
        let second = daemon.asked_from(ask(Main).cookie(&first.cookie)).await;
        assert_eq!(daemon.waiting_codes().await, [second.code]);
        assert_eq!(daemon.wait(Main, &first.cookie).await.status, 401);
    });
}

#[test]
fn refuses_a_config_writer_that_may_not_issue_and_leaves_the_request_waiting() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let issue = async |principal: &str, permissions: Vec<Permission>| {
            let options = IssueOptions {
                principal: principal.to_owned(),
                permissions: Some(permissions),
                scope: Some(unrestricted()),
                ..IssueOptions::default()
            };
            daemon.issue_with(options).await.token
        };
        let writes = [Permission::ConfigRead, Permission::ConfigWrite];
        let grants = PresetName::Dashboard.permissions();
        // The zero-touch setup's credential: config.read and config.write, nothing else.
        let setup = issue("setup", writes.to_vec()).await;
        // Every grant the issued credential would hold, and config.write, but not permissions.grant.
        let writer = issue("writer", [&writes[..], &grants].concat()).await;
        // permissions.grant and config.write, but not host.telemetry.read, which `dashboard` grants.
        let mut held = [&writes[..], &grants, &[Permission::PermissionsGrant]].concat();
        held.retain(|permission| *permission != Permission::HostTelemetryRead);
        let granter = issue("granter", held).await;

        let browser = daemon.asked(Main).await;
        let credentials = daemon.credentials.list().len();
        let before = daemon.records().len();
        for token in [&setup, &writer, &granter] {
            let code = json!({ "code": browser.code });
            let answered = daemon.rpc(token, DASHBOARD_SIGNIN_APPROVE_METHOD, code).await;
            assert_eq!(answered, Err("AUTH_FORBIDDEN".to_owned()));
        }
        // Refused before the code is compared: enough wrong ones to void the request change nothing.
        for _ in 0..DASHBOARD_SIGNIN_LIMITS.max_wrong_answers {
            let wrong = json!({ "code": "2222-2222" });
            let answered = daemon.rpc(&granter, DASHBOARD_SIGNIN_APPROVE_METHOD, wrong).await;
            assert_eq!(answered, Err("AUTH_FORBIDDEN".to_owned()));
        }
        // The first two fail the guard; the third the issuance rule, before the code is looked at.
        let since = daemon.records().split_off(before);
        let by = |principal: &str| {
            let mut of = since.iter();
            of.find(|one| one.actor.as_ref().is_some_and(|actor| actor.principal == principal))
                .unwrap()
        };
        assert_eq!(by("setup").event, AuditEvent::AuthzDenied);
        assert_eq!(
            by("setup").reason.as_deref(),
            Some("missing-permission:permissions.grant")
        );
        assert_eq!(
            by("granter").operation.as_deref(),
            Some(DASHBOARD_SIGNIN_APPROVE_METHOD)
        );
        assert_eq!(js::to_value(by("granter"))["outcome"], "failed");
        // Nothing was minted, and the request still waits: no refusal counted as a wrong answer.
        assert_eq!(daemon.credentials.list().len(), credentials);
        assert_eq!(daemon.waiting_codes().await, std::slice::from_ref(&browser.code));
        assert!(daemon.waits(&browser).await);
        // The granter may hand out what it holds itself: a `viewer` credential.
        let viewer = json!({ "code": browser.code, "preset": "viewer" });
        let made = approved(daemon.approve_as(&granter, viewer).await);
        assert_eq!(made.preset, DashboardSignInPreset::Viewer);
        // The owner's approval of another browser succeeds, with the dashboard preset.
        let other = daemon.asked(Main).await;
        let made = daemon.approved(&other.code).await;
        assert_eq!(made.preset, DashboardSignInPreset::Dashboard);
        assert_eq!(daemon.credentials.list().len(), credentials + 2);
    });
}

#[test]
fn never_issues_a_credential_that_outlives_the_approvers_own() {
    local_paused(async {
        let daemon = Owned::new(SiteOptions::default()).await;
        let end = daemon.clock.now() + 2 * 24 * 3_600_000;
        let brief = IssueOptions {
            principal: "brief-owner".to_owned(),
            preset: Some(PresetName::Owner),
            expires_at: Some(end),
            ..IssueOptions::default()
        };
        let brief = daemon.issue_with(brief).await.token;
        let browser = daemon.asked(Main).await;
        let made = approved(daemon.approve_as(&brief, json!({ "code": browser.code })).await);
        assert_eq!(made.expires_at, iso_from_ms(end));
    });
}

// ---------------------------------------------------------------- who may approve a sign-in

fn owner_principal(change: impl FnOnce(&mut Principal)) -> CredentialCheck {
    let mut principal = Principal {
        id: "approver".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("c1".to_owned()),
        permissions: PresetName::Owner.permissions().into_iter().collect(),
        scope: unrestricted(),
        ..orrery_auth::principal::local_principal()
    };
    change(&mut principal);
    Ok(principal)
}

/// What the rule says of an approver whose credential reads as `change` left it.
fn judged(preset: PresetName, change: impl FnOnce(&mut Principal)) -> std::result::Result<Option<i64>, String> {
    let approver = SignInApprover {
        principal_id: "approver".to_owned(),
        credential_id: "c1".to_owned(),
    };
    sign_in_issuer(|_| owner_principal(change), &approver, preset).map_err(|error| code_of(&error))
}

#[test]
fn only_the_owners_grants_an_unrestricted_scope_and_all_it_issues_may_approve() {
    use PresetName::{Dashboard, Viewer};
    let forbidden = Err("AUTH_FORBIDDEN".to_owned());
    assert_eq!(judged(Dashboard, |_| ()), Ok(None));
    for missing in [
        Permission::PermissionsGrant,
        Permission::ConfigWrite,
        Permission::HostTelemetryRead,
        Permission::RunsRead,
    ] {
        let without = |held: &mut Principal| held.permissions.retain(|one| *one != missing);
        assert_eq!(judged(Dashboard, without), forbidden, "{missing}");
    }
    // host.telemetry.read is the dashboard preset's, not the viewer's.
    let without = |held: &mut Principal| held.permissions.retain(|one| *one != Permission::HostTelemetryRead);
    assert_eq!(judged(Viewer, without), Ok(None));
    // A restricted scope holds no workspace grant, whatever its record says.
    let restricted = [
        ResourceScope {
            workflows: Grant::Only(vec!["one".to_owned()]),
            ..unrestricted()
        },
        ResourceScope {
            runs: RunScope::Owned,
            ..unrestricted()
        },
        ResourceScope {
            plans: Some(Grant::Only(vec!["p".to_owned()])),
            ..unrestricted()
        },
    ];
    for scope in restricted {
        assert_eq!(judged(Viewer, |held| held.scope = scope), forbidden);
    }
    // Another principal's credential is not the approver's.
    assert_eq!(judged(Viewer, |held| held.id = "someone-else".to_owned()), forbidden);
    let end = "2027-01-01T00:00:00.000Z";
    assert_eq!(
        judged(Viewer, |held| held.expires_at = Some(end.to_owned())),
        Ok(date::parse(end))
    );
}

/// How another writer changes the owner's record while the approval waits.
type Withdraw = fn(&mut Json);

/// Approve with an owner credential while this test holds the store's lock, so the issue's transaction
/// cannot start; change the owner's record in the file meanwhile, as another writer holding the lock would;
/// then let the transaction run. Both checks outside the transaction have passed by then, against the record
/// as it was.
async fn approve_while(
    workspace: &TempWorkspace,
    change: Withdraw,
) -> (Rc<Owned>, Asked, std::result::Result<Json, String>) {
    let file = workspace.join("credentials.json");
    let options = SiteOptions {
        file: Some(file.clone()),
        ..SiteOptions::default()
    };
    let daemon = Rc::new(Owned::new(options).await);
    let browser = daemon.asked(Main).await;
    let approving = orrery_auth::private_file::locked(&file, async || {
        let (from, code) = (daemon.clone(), json!({ "code": browser.code }));
        let approving = Promise::spawn(async move {
            let answered = from.rpc(&from.owner, DASHBOARD_SIGNIN_APPROVE_METHOD, code).await;
            Rc::new(answered)
        });
        // The code matched and the request is being approved: it is no longer waiting.
        while !daemon.waiting_codes().await.is_empty() {
            sleep(Duration::from_millis(1)).await;
        }
        let mut stored = js::parse(&workspace.read("credentials.json")).unwrap();
        let held = stored["credentials"].as_array_mut().unwrap();
        change(held.iter_mut().find(|one| one["principal"] == "owner").unwrap());
        orrery_auth::private_file::write_private_file(&file, &js::stringify(&stored))?;
        Ok(approving)
    });
    let answered = approving.await.unwrap().await;
    (daemon, browser, (*answered).clone())
}

#[test]
fn mints_nothing_for_an_approver_withdrawn_while_the_issue_waits_for_the_lock() {
    let refusals: [(&str, Withdraw, &str); 4] = [
        ("revoked", |one| one["revokedAt"] = json!(START), "AUTH_INVALID"),
        (
            "expired",
            |one| one["expiresAt"] = json!("2026-12-10T23:59:59.000Z"),
            "AUTH_INVALID",
        ),
        (
            "narrowed to config.write without permissions.grant",
            |one| {
                let held = one["permissions"].as_array_mut().unwrap();
                held.retain(|permission| permission != "permissions.grant");
            },
            "AUTH_FORBIDDEN",
        ),
        (
            "narrowed to a restricted scope",
            |one| one["scope"] = json!({ "workflows": ["one"], "runs": "all" }),
            "AUTH_FORBIDDEN",
        ),
    ];
    for (why, change, code) in refusals {
        local(async move {
            let workspace = TempWorkspace::new();
            let (daemon, browser, answered) = approve_while(&workspace, change).await;
            assert_eq!(answered, Err(code.to_owned()), "{why}");
            assert_eq!(daemon.credentials.list().len(), 2, "{why}");
            assert!(daemon.waits(&browser).await, "{why}");
            // Nothing counted against it: two wrong codes are fewer than the three that void it.
            let owner = daemon.issue("another-owner", PresetName::Owner).await.token;
            for code in ["2222-2222", "3333-3333"] {
                let wrong = daemon.approve_as(&owner, json!({ "code": code })).await;
                assert!(!is_approved(&wrong));
            }
            assert!(daemon.waits(&browser).await, "{why}");
        });
    }
}

#[test]
fn ends_the_issued_credential_with_an_approvers_end_shortened_meanwhile() {
    local(async {
        let workspace = TempWorkspace::new();
        let near = "2026-12-11T02:00:00.000Z";
        let shorten: Withdraw = |one| one["expiresAt"] = json!("2026-12-11T02:00:00.000Z");
        let (daemon, _, answered) = approve_while(&workspace, shorten).await;
        let made: DashboardSignInApproveResult = js::from_value(answered.unwrap()).unwrap();
        let made = approved(made);
        assert_eq!(made.expires_at, near);
        let held = daemon.credentials.list();
        let held = held.into_iter().find(|one| one.id == made.credential_id).unwrap();
        assert_eq!(held.expires_at.as_deref(), Some(near));
    });
}
