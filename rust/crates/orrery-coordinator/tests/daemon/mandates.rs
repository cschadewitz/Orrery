//! Mandates end to end (#1894, protocol 2.88): a scripted coordinator asks for a mandate through the
//! real daemon, transport, gateway and guard; the owner approves it (narrowed) over the wire; a later
//! call it covers is made at once, as the approver, journaled and audited with the mandate's id; an
//! uncovered, excluded, expired, used-up or revoked call is an ordinary card; and a mandate whose
//! approving credential was revoked covers nothing. Synthetic credentials.
//!
//! Over the thread of `watches`, whose suite has the same `setup`.
//!
//! From packages/daemon/test/coordinator-mandates-1894.test.ts.

use orrery_auth::credentials::Issued;
use orrery_base::{Json, json};
use orrery_coordinator::gateway::CoordinatorMandateLimits;
use orrery_js::json::{stringify, to_value};
use orrery_protocol::generated::coordinator::{
    COORDINATOR_MANDATES_LIST_METHOD, COORDINATOR_MANDATES_REVOKE_METHOD, CoordinatorMandatesListResult,
    CoordinatorMandatesRevokeResult,
};
use orrery_protocol::generated::handshake::HelloResult;
use orrery_protocol::{OPERATOR_TOOLS, PROTOCOL_VERSION};
use orrery_schema::Parse;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::daemon::{hello, refused};
use crate::scripted::{Step, call};
use crate::support::{assert_includes, coordinator_on};
use crate::watches::{Given, Shared, Talk};

fn request() -> Json {
    json!({
        "summary": "Cancel run-gate if it is still stuck, and tell its agent why.",
        "tools": ["cancel_run"],
        "runs": ["run-gate"],
        "maxActions": 3,
        "expiresInMinutes": 120,
    })
}

/// [`request`] with one field of its own.
fn request_with(name: &str, value: Json) -> Json {
    let mut asked = request();
    asked[name] = value;
    asked
}

fn asks(request: Json) -> Step {
    call("request_mandate", request)
}

fn cancel(run: &str, reason: &str) -> Step {
    call("cancel_run", json!({ "runId": run, "reason": reason }))
}

fn none() -> Vec<Json> {
    Vec::new()
}

impl Talk {
    fn owner(&self) -> &str {
        &self.shared.owner.token
    }

    /// One turn of one step; what its call was told.
    async fn told(&self, step: Step) -> Json {
        self.turn(vec![step]).await.remove(0)
    }

    async fn mandates(&self) -> Vec<Json> {
        let listed = self.ok(COORDINATOR_MANDATES_LIST_METHOD, self.here()).await;
        let listed = CoordinatorMandatesListResult::parse(&listed).unwrap();
        listed.mandates.iter().map(to_value).collect()
    }

    fn revokes(&self, mandate: &Json) -> Json {
        json!({ "threadId": self.thread_id, "mandateId": mandate })
    }

    /// Ask for `request`, and approve it with `token`. Answers the granted mandate.
    async fn grant_as(&self, token: &str, request: Json) -> Json {
        let answer = self.turn_as(token, vec![asks(request)]).await.remove(0);
        assert_includes(&answer, json!({ "waiting": true }));
        let action = self.action(&answer).await;
        self.approve_as(token, &action, None).await.unwrap();
        let mut granted = self.mandates().await.into_iter();
        let granted = granted.find(|mandate| mandate["actionId"] == action["id"]);
        granted.expect("the mandate")
    }

    async fn grant(&self, request: Json) -> Json {
        self.grant_as(self.owner(), request).await
    }
}

#[test]
fn speaks_2_88_or_later_lists_the_mandate_methods_and_offers_request_mandate_to_the_coordinator_only() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        let hello = HelloResult::parse(&s.ok("hello", hello()).await).unwrap();
        assert_eq!(to_value(&hello.protocol), to_value(&PROTOCOL_VERSION));
        assert!(hello.protocol.minor >= 88);
        let methods = hello.methods.unwrap();
        for method in [COORDINATOR_MANDATES_LIST_METHOD, COORDINATOR_MANDATES_REVOKE_METHOD] {
            assert!(methods.iter().any(|listed| listed == method), "{method}");
        }
        let tools = s.tools().await;
        let request = tools.iter().find(|tool| tool["name"] == "request_mandate").unwrap();
        let properties = request["inputSchema"]["properties"].as_object().unwrap();
        let mut properties: Vec<_> = properties.keys().map(String::as_str).collect();
        properties.sort_unstable();
        assert_eq!(
            properties,
            [
                "expiresInMinutes",
                "maxActions",
                "runs",
                "summary",
                "tools",
                "workflows"
            ]
        );
        // Not in the shared registry, so never published over MCP.
        assert!(!OPERATOR_TOOLS.iter().any(|tool| tool.name == "request_mandate"));
        s.close().await;
    });
}

#[test]
fn asks_with_a_card_grants_it_narrowed_and_covers_the_next_call_without_one_as_the_approver_audited_with_its_id() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        let asked = s.told(asks(request())).await;
        let card = s.actions().await.remove(0);
        let expected = json!({
            "id": asked["actionId"], "tool": "request_mandate", "kind": "mandate", "status": "proposed",
        });
        assert_includes(&card, expected);
        // Wider than asked is not a narrowing.
        let wider = s.approve_as(s.owner(), &card, Some(json!({ "maxActions": 4 }))).await;
        assert_eq!(refused(&wider).1, Some("not-narrower"));
        // Narrowing is only for a mandate request.
        let decided = s.approve_as(s.owner(), &card, Some(json!({ "maxActions": 1 }))).await;
        let expected = json!({ "status": "executed", "outcome": "ok", "kind": "mandate" });
        assert_includes(&decided.unwrap()["action"], expected);
        let mandate = s.mandates().await.remove(0);
        let expected = json!({
            "actionId": card["id"],
            "approver": "laptop",
            "summary": request()["summary"],
            "scope": { "tools": ["cancel_run"], "workflows": [], "runs": ["run-gate"] },
            "maxActions": 1,
            "used": 0,
            "remaining": 1,
            "state": "active",
        });
        assert_includes(&mandate, expected);
        // The credential it was granted with stays in the journal, never on a view.
        assert!(!stringify(&mandate).contains("credential"), "{mandate}");
        // The thread header shows what is left.
        let header = json!([{ "id": mandate["id"], "remaining": 1 }]);
        assert_includes(&s.thread().await["mandates"], header);

        let made = s.told(cancel("run-gate", "stuck")).await;
        let expected = json!({ "mandateId": mandate["id"], "result": { "runId": "run-gate" } });
        assert_includes(&made, expected);
        let message = made["message"].as_str().unwrap();
        assert!(message.contains("with no card"), "{message}");
        // No card waited: decided by the mandate, as its approver, and made once.
        let covered = s.action(&made).await;
        let expected = json!({
            "tool": "cancel_run",
            "status": "executed",
            "outcome": "ok",
            "mandateId": mandate["id"],
            "decidedBy": "laptop",
        });
        assert_includes(&covered, expected);
        assert!(!s.actions().await.iter().any(|action| action["status"] == "proposed"));
        let via = json!({ "coordinator": s.thread_id, "action": covered["id"], "mandate": mandate["id"] });
        let events = s.cancelled().await;
        assert_eq!(events.len(), 1);
        let actor = json!({ "actor": { "principalId": "laptop", "via": via } });
        assert_includes(&events[0]["payload"], actor);
        let records: Vec<_> = s.on.daemon.audit.records.borrow().iter().map(to_value).collect();
        let audited = records.iter().any(|record| {
            record["operation"] == "operator.cancel"
                && record["transport"] == "coordinator"
                && record["actor"]["principal"] == "laptop"
                && record["outcome"] == "succeeded"
                && record["via"] == via
        });
        assert!(audited, "{records:#?}");
        // Its one use is spent: recorded ended, and the next call is an ordinary card.
        let spent = json!({ "used": 1, "remaining": 0, "state": "exhausted" });
        assert_includes(&s.mandates().await[0], spent);
        assert_eq!(s.thread().await.get("mandates"), None);
        let again = s.told(cancel("run-gate", "again")).await;
        assert_includes(&again, json!({ "waiting": true }));
        let again = s.action(&again).await;
        assert_includes(&again, json!({ "status": "proposed" }));
        assert_eq!(again.get("mandateId"), None);
        s.close().await;
    });
}

#[test]
fn gives_an_uncovered_or_excluded_call_an_ordinary_card_and_refuses_a_mandate_for_what_it_never_covers() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        let mandate = s.grant(request()).await;
        // A run it does not name.
        let other = s.told(cancel("run-art", "x")).await;
        assert_includes(&other, json!({ "waiting": true }));
        let unused = json!({ "id": mandate["id"], "used": 0 });
        assert_includes(&s.mandates().await[0], unused);
        // An answer is never covered, nor asked for: the request is refused as it stands.
        let answers = request_with("tools", json!(["respond_to_approval"]));
        let answer = s.told(asks(answers)).await;
        assert_includes(&answer, json!({ "error": { "code": "PROTOCOL_MESSAGE" } }));
        // Over the configured limits.
        let over = s.told(asks(request_with("maxActions", json!(21)))).await;
        assert_includes(&over, json!({ "error": { "code": "AUTH_FORBIDDEN" } }));
        let message = over["error"]["message"].as_str().unwrap();
        assert!(message.contains("at most 20 actions"), "{message}");
        // Narrowing an ordinary action is refused.
        let card = s.action(&other).await;
        let narrowed = s.approve_as(s.owner(), &card, Some(json!({ "maxActions": 1 }))).await;
        assert_eq!(refused(&narrowed).1, Some("not-narrower"));
        s.close().await;
    });
}

#[test]
fn revoking_takes_effect_at_the_next_call() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        let mandate = s.grant(request()).await;
        let revokes = s.revokes(&mandate["id"]);
        let revoked = s.ok(COORDINATOR_MANDATES_REVOKE_METHOD, revokes.clone()).await;
        let revoked = CoordinatorMandatesRevokeResult::parse(&revoked).unwrap();
        let expected = json!({ "revoked": true, "mandate": { "state": "revoked", "remaining": 0 } });
        assert_includes(&revoked, expected);
        // Idempotent: revoking again answers it as it is.
        let again = s.ok(COORDINATOR_MANDATES_REVOKE_METHOD, revokes).await;
        assert_includes(&again, json!({ "revoked": false, "mandate": { "state": "revoked" } }));
        let next = s.told(cancel("run-gate", "stuck")).await;
        assert_includes(&next, json!({ "waiting": true }));
        assert_eq!(s.cancelled().await, none());
        // Another principal's thread, or a mandate that does not exist, is not found.
        let unknown = s.revokes(&json!("mnd_unknown"));
        let unknown = s.call(COORDINATOR_MANDATES_REVOKE_METHOD, unknown).await;
        assert_eq!(refused(&unknown).1, Some("not-found"));
        s.close().await;
    });
}

#[test]
fn covers_nothing_once_it_expired_and_the_sweep_records_it() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        let mandate = s.grant(request_with("expiresInMinutes", json!(1))).await;
        s.shared.clock.advance(61_000);
        let late = s.told(cancel("run-gate", "stuck")).await;
        assert_includes(&late, json!({ "waiting": true }));
        assert_eq!(s.cancelled().await, none());
        let expired = json!({ "id": mandate["id"], "state": "expired", "remaining": 0, "used": 0 });
        assert_includes(&s.mandates().await[0], expired);
        s.close().await;
    });
}

#[test]
fn is_checked_against_the_approving_credential_as_it_stands_at_each_use_revoked_it_covers_nothing() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        // The same person on a second device: a credential of their own, with the same grants.
        let phone: Issued = s.shared.issue("laptop").await;
        // Granted from the phone; the phone's credential is then revoked.
        let mandate = s.grant_as(&phone.token, request()).await;
        assert!(s.shared.credentials.revoke(&phone.credential.id).await.unwrap());
        let next = s.told(cancel("run-gate", "stuck")).await;
        // Fail closed: an ordinary card, which the person decides with the credential they hold now.
        assert_includes(&next, json!({ "waiting": true }));
        assert_eq!(s.cancelled().await, none());
        let unused = json!({ "id": mandate["id"], "used": 0, "state": "active" });
        assert_includes(&s.mandates().await[0], unused);
        s.close().await;
    });
}

#[test]
fn is_ended_by_coordinator_stop_and_by_closing_the_thread() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Talk::start().await;
        s.grant(request()).await;
        let stopped = s.ok("coordinator.stop", json!({})).await;
        assert_includes(&stopped, json!({ "mandatesEnded": 1 }));
        assert_includes(&s.mandates().await[0], json!({ "state": "stopped" }));
        s.grant(request()).await;
        s.ok("coordinator.threads.close", s.here()).await;
        let mandates = s.mandates().await;
        let mut states: Vec<_> = mandates
            .iter()
            .map(|mandate| mandate["state"].as_str().unwrap())
            .collect();
        states.sort_unstable();
        assert_eq!(states, ["stopped", "thread-closed"]);
        s.close().await;
    });
}

#[test]
fn is_not_offered_with_mandates_off_and_grants_nothing_the_person_cannot_approve() {
    let _coordinator = coordinator_on();
    local(async {
        let given = Given {
            mandates: CoordinatorMandateLimits {
                max_actions: 0,
                max_hours: 24,
            },
            ..Given::default()
        };
        let off = Talk::over(&Shared::new().await, given).await;
        let tools = off.tools().await;
        assert!(!tools.iter().any(|tool| tool["name"] == "request_mandate"));
        // The session was never given the tool.
        let refused = off.told(asks(request())).await;
        assert_includes(&refused, json!({ "text": "no tool request_mandate" }));
        assert_eq!(off.actions().await, none());
        off.close().await;
    });
}
