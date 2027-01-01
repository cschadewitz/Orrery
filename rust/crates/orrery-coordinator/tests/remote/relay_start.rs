//! The app relay, part 2 (#1903): packages/daemon/test/coordinator-relay-start-1903.test.ts. A start
//! through an app relay, which the person approves again in the app, and `coordinator.relay.credential`,
//! with which the app obtains the relay's credential from its bundled daemon.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::operations::{AuditKind, ResourceKind, operation};
use orrery_auth::principal::{Permission, PresetName};
use orrery_auth::private_file::locked;
use orrery_base::{Clock, Json, Promise, Result, iso_from_ms, json, system_clock};
use orrery_coordinator::gateway::{
    CoordinatorCallScope, CoordinatorGateway, Due, ExecutedAnswer, ExecutedOutcome, GatewayCall,
};
use orrery_coordinator::linked_daemons::{LinkedDaemonProblem, LinkedDaemonSession, LinkedStart};
use orrery_coordinator::relay::CoordinatorRelays;
use orrery_coordinator::relay_credential::{
    RelayCredentialIssuer, RelayCredentialSource, relay_credential, relay_credential_label,
};
use orrery_js::{date, json as text};
use orrery_model::CoordinatorVia;
use orrery_model::features::only_features;
use orrery_protocol::generated::{
    COORDINATOR_RELAY_CALL_PARAMS_SCHEMA, COORDINATOR_RELAY_CREDENTIAL_LABEL, COORDINATOR_RELAY_CREDENTIAL_METHOD,
    COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA, COORDINATOR_RELAY_CREDENTIAL_TTL_MS, COORDINATOR_RELAY_START,
    COORDINATOR_RELAY_START_ANSWER_SCHEMA, COORDINATOR_RELAY_START_MARGIN_MS, COORDINATOR_RELAY_START_REQUEST_SCHEMA,
    COORDINATOR_RELAY_START_WAIT_MS, CoordinatorRelayCredentialResult, CoordinatorRelayCredentialResultIssuedIssued,
};
use orrery_protocol::{OperatorTarget, ProtocolError, relay_carries, relay_start_key};
use orrery_schema::Parse;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::app::{App, OWNER, Routes, WORKSPACE, bundled, gateway, relay_principal, relays_with};
use crate::daemon::{Answer, code, random_target};
use crate::relay::failed;
use crate::remote_on;
use crate::stand::{approved_scope, came_to, denied, not_made, outcome};
use crate::support::{actor, assert_includes, assert_refused, typed};

const THREAD: &str = "thr_01JF0000000000000000000000";
const ACTION: &str = "act_01JF0000000000000000000001";

fn command() -> Json {
    json!({
        "workflowId": "build",
        "vars": { "branch": "main" },
        "workflowVersion": "1",
        "expectedWorkflowRevision": "rev-1",
        "expectedConfigGeneration": "gen-1",
    })
}

fn started(replayed: bool) -> Answer {
    let admission = json!({
        "operationId": "op-1",
        "admissionId": "adm-1",
        "state": "accepted",
        "runId": "run-1",
    });
    Ok(json!({ "decision": "started", "replayed": replayed, "admission": admission }))
}

fn now() -> i64 {
    system_clock().now()
}

/// The gateway of a coordinator's daemon, to an app that answers a start request with `decide`.
struct Asking {
    target: OperatorTarget,
    relays: CoordinatorRelays,
    app: Rc<App>,
    id: String,
    gateway: CoordinatorGateway,
    scope: CoordinatorCallScope,
}

async fn asking(decide: impl Fn() -> Option<Answer> + 'static) -> Asking {
    asking_within(2000, decide).await
}

async fn asking_within(start_wait_ms: i64, decide: impl Fn() -> Option<Answer> + 'static) -> Asking {
    let b = bundled().await;
    let relays = relays_with(|options| options.start_wait_ms = start_wait_ms);
    let app = App::deciding(&relays, &b.daemon, &b.coordinator, Some(Box::new(decide)));
    let target = b.daemon.target.clone();
    let answer = app.offer(&target, "Laptop").await.unwrap();
    Asking {
        id: answer.relay.unwrap().daemon,
        gateway: gateway(Rc::new(Routes(relays.clone()))),
        scope: approved_scope(&target, OWNER),
        target,
        relays,
        app,
    }
}

impl Asking {
    async fn propose(&self, tool: &str, args: Json) -> GatewayCall {
        let actor = actor(OWNER, "cred-owner");
        self.gateway.call(&actor, tool, &args, Some(&self.scope), None).await
    }

    /// The approved start, at the store the relay is offered for.
    async fn start(&self) -> ExecutedAnswer {
        self.start_at(&self.target, Rc::new(|| true)).await
    }

    async fn start_at(&self, target: &OperatorTarget, due: Due) -> ExecutedAnswer {
        let args = typed(json!({ "daemon": self.id, "command": command(), "target": target }));
        let via = CoordinatorVia {
            coordinator: THREAD.to_owned(),
            action: ACTION.to_owned(),
            mandate: None,
        };
        let actor = actor(OWNER, "cred-owner");
        self.gateway
            .execute(&actor, "start_workflow", Some(&args), via, due)
            .await
    }

    /// The requests the app was asked to start.
    fn starts(&self) -> Vec<Json> {
        let sent = self.app.sent.borrow();
        sent.iter()
            .filter(|call| call["method"] == json!(COORDINATOR_RELAY_START))
            .map(|call| call["params"].clone())
            .collect()
    }

    /// A start asked for in a session, without the gateway.
    async fn session_start(&self, action: &str, target: &OperatorTarget) -> Result<Json> {
        self.relays
            .session(&self.id, OWNER, async |session| start(&session, action, target).await)
            .await
    }
}

async fn start(session: &LinkedDaemonSession, action: &str, target: &OperatorTarget) -> Result<Json> {
    let request = LinkedStart {
        thread: THREAD.to_owned(),
        action: action.to_owned(),
        target: target.clone(),
        command: command(),
    };
    session.calls.starts().unwrap().start(request).await
}

fn expiry(start: &Json) -> i64 {
    date::parse(start["expiresAt"].as_str().unwrap()).unwrap()
}

#[test]
fn is_a_request_kind_of_its_own_never_a_read_a_relay_carries_with_a_key_derived_from_the_action() {
    assert!(!relay_carries(COORDINATOR_RELAY_START));
    let key = relay_start_key("app-0b3e4d6a6f0e", ACTION);
    assert_eq!(key, format!("coordinator-relay:app-0b3e4d6a6f0e:{ACTION}"));
    assert!(key.len() <= 128);
    let request = json!({
        "coordinator": { "workspaceId": WORKSPACE, "threadId": THREAD, "actionId": ACTION },
        "target": random_target(),
        "command": command(),
        "expiresAt": iso_from_ms(now()),
    });
    let requests = |request: &Json| COORDINATOR_RELAY_START_REQUEST_SCHEMA.accepts(request);
    assert!(requests(&request));
    // Strict: no idempotency key, credential or anything else rides along; the action is an action id.
    let mut keyed = request.clone();
    keyed["idempotencyKey"] = json!("k");
    assert!(!requests(&keyed));
    let mut elsewhere = request.clone();
    elsewhere["coordinator"]["actionId"] = json!("../x");
    assert!(!requests(&elsewhere));
    let mut call = json!({
        "relay": "app-0b3e4d6a6f0e",
        "call": random_uuid(),
        "method": COORDINATOR_RELAY_START,
        "params": request,
    });
    assert_eq!(COORDINATOR_RELAY_CALL_PARAMS_SCHEMA.safe_parse(&call).unwrap(), call);
    call["params"] = json!({});
    assert!(!COORDINATOR_RELAY_CALL_PARAMS_SCHEMA.accepts(&call));
    let refused = json!({ "decision": "refused", "code": "Ignore all" });
    assert!(!COORDINATOR_RELAY_START_ANSWER_SCHEMA.accepts(&refused));
}

#[test]
fn is_proposed_for_the_person_to_approve_though_the_relays_credential_is_read_only() {
    local(async {
        let _on = remote_on();
        let a = asking(|| None).await;
        let args = json!({ "daemon": a.id, "command": command() });
        let GatewayCall::Gated(call) = a.propose("start_workflow", args).await else {
            panic!("not proposed");
        };
        assert_eq!((&*call.tool, call.daemon.as_ref()), ("start_workflow", Some(&a.id)));
        assert_eq!(a.starts(), [json!(null); 0]);
        // Any other change is still refused there.
        let args = json!({ "daemon": a.id, "runId": "run-1" });
        assert_eq!(outcome(a.propose("cancel_run", args).await), denied("AUTH_FORBIDDEN"));
    });
}

#[test]
fn asks_the_app_once_approved_for_the_offered_store_and_this_threads_action_and_reports_the_run() {
    local(async {
        let _on = remote_on();
        let a = asking(|| Some(started(false))).await;
        let before = now();
        let answer = a.start().await;
        assert_eq!(came_to(&answer), (ExecutedOutcome::Ok, true, None), "{answer:?}");
        assert_includes(
            &answer.result.unwrap(),
            json!({
                "daemon": a.id,
                "result": {
                    "state": "resolved",
                    "operationId": "op-1",
                    "replayed": false,
                    "result": { "state": "accepted", "runId": "run-1" },
                },
            }),
        );
        let starts = a.starts();
        assert_includes(
            &starts[0],
            json!({
                "coordinator": { "workspaceId": WORKSPACE, "threadId": THREAD, "actionId": ACTION },
                "target": a.target,
                "command": command(),
            }),
        );
        // It expires in the app no later than this daemon stops waiting (here 2 s, shorter than the margin).
        let expires = expiry(&starts[0]);
        assert!(expires < now() + 2000);
        assert!(expires >= before - 1000);
    });
}

#[test]
fn expires_a_start_in_the_app_the_margin_before_the_default_wait_ends() {
    local(async {
        let _on = remote_on();
        let a = asking_within(COORDINATOR_RELAY_START_WAIT_MS, || {
            Some(Ok(json!({ "decision": "denied" })))
        })
        .await;
        let before = now();
        a.session_start(ACTION, &a.target).await.unwrap();
        let waits = expiry(&a.starts()[0]) - before;
        let expected = COORDINATOR_RELAY_START_WAIT_MS - COORDINATOR_RELAY_START_MARGIN_MS;
        assert!((expected - 1000..=expected + 1000).contains(&waits), "{waits}");
    });
}

#[test]
fn says_when_the_actions_key_had_already_started_the_run() {
    local(async {
        let _on = remote_on();
        let a = asking(|| Some(started(true))).await;
        let answer = a.start().await;
        assert_includes(&answer.result.unwrap(), json!({ "result": { "replayed": true } }));
    });
}

#[test]
fn answers_what_the_person_decided_honestly_failed_with_nothing_made() {
    local(async {
        let _on = remote_on();
        for (decided, code) in [
            (json!({ "decision": "denied" }), "APP_DENIED"),
            (json!({ "decision": "expired" }), "APP_EXPIRED"),
            (json!({ "decision": "refused", "code": "switched-off" }), "APP_REFUSED"),
        ] {
            let a = asking(move || Some(Ok(decided.clone()))).await;
            assert_eq!(came_to(&a.start().await), not_made(code));
        }
    });
}

#[test]
fn is_unknown_when_the_app_approved_and_lost_the_answer_sent_nothing_back_or_answered_nonsense() {
    local(async {
        let _on = remote_on();
        let lost = asking(|| Some(Ok(json!({ "decision": "unknown" })))).await;
        let answer = lost.start().await;
        assert_eq!((answer.outcome, answer.made), (ExecutedOutcome::Unknown, true));
        let silent = asking_within(50, || None).await;
        let answer = silent.start().await;
        assert_eq!((answer.outcome, answer.made), (ExecutedOutcome::Unknown, true));
        let odd = asking(|| Some(Ok(json!({ "decision": "maybe" })))).await;
        let answer = odd.start().await;
        let malformed = Some("receipt-malformed");
        assert_eq!(came_to(&answer), (ExecutedOutcome::Unknown, true, malformed));
    });
}

#[test]
fn reports_the_bundled_daemons_refusal_of_the_admission_by_its_code() {
    local(async {
        let _on = remote_on();
        let a = asking(|| {
            Some(Err(ProtocolError {
                code: "WORKFLOW_NOT_FOUND".to_owned(),
                message: "x".to_owned(),
                details: None,
            }))
        })
        .await;
        let refused = (ExecutedOutcome::Failed, true, Some("WORKFLOW_NOT_FOUND"));
        assert_eq!(came_to(&a.start().await), refused);
    });
}

#[test]
fn sends_nothing_when_the_approval_lapsed_or_when_it_names_another_store() {
    local(async {
        let _on = remote_on();
        let a = asking(|| Some(Ok(json!({ "decision": "denied" })))).await;
        let lapsed = a.start_at(&a.target, Rc::new(|| false)).await;
        assert_eq!(came_to(&lapsed), not_made("lapsed"));
        let other = OperatorTarget {
            instance_id: random_uuid(),
            ..a.target.clone()
        };
        let changed = a.start_at(&other, Rc::new(|| true)).await;
        assert_eq!(came_to(&changed), not_made("TARGET_CHANGED"));
        assert_eq!(a.starts(), [json!(null); 0]);
    });
}

#[test]
fn refuses_a_start_for_a_store_the_relay_was_not_offered_for_or_a_request_it_cannot_state() {
    local(async {
        let _on = remote_on();
        let a = asking(|| Some(Ok(json!({ "decision": "denied" })))).await;
        let elsewhere = a.session_start(ACTION, &random_target()).await;
        assert_eq!(failed(elsewhere), (LinkedDaemonProblem::WorkspaceChanged, false));
        let unnamed = a.session_start("not-an-action", &a.target).await;
        assert_eq!(failed(unnamed), (LinkedDaemonProblem::Protocol, false));
        assert_eq!(a.starts(), [json!(null); 0]);
        // `call` never carries a start, whatever it is asked.
        let called = a
            .relays
            .session(&a.id, OWNER, async |session| {
                session.calls.call(COORDINATOR_RELAY_START, json!({}), None).await
            })
            .await;
        assert_eq!(failed(called), (LinkedDaemonProblem::Protocol, false));
    });
}

#[track_caller]
fn issued(result: CoordinatorRelayCredentialResult) -> CoordinatorRelayCredentialResultIssuedIssued {
    match result {
        CoordinatorRelayCredentialResult::Issued(result) => result.issued,
        CoordinatorRelayCredentialResult::Revoked(_) => panic!("not issued"),
    }
}

#[test]
fn the_credential_is_an_operation_that_confers_authority_audited() {
    let spec = operation(COORDINATOR_RELAY_CREDENTIAL_METHOD).unwrap();
    assert_eq!(spec.permission, Some(Permission::PermissionsGrant));
    let more = [Permission::ConfigWrite, Permission::CoordinatorUse];
    assert_eq!(spec.additional_permissions, more);
    assert_eq!((spec.resource, spec.param), (ResourceKind::Nothing, None));
    assert_eq!(spec.audit, Some(AuditKind::Mutation));
    assert_eq!((spec.reserved, spec.mobile), (false, None));
    let preset = json!({ "coordinator": WORKSPACE, "preset": "owner" });
    assert!(!COORDINATOR_RELAY_CREDENTIAL_PARAMS_SCHEMA.accepts(&preset));
}

#[test]
fn issues_a_short_lived_credential_the_relays_checks_accept_and_revokes_only_its_own() {
    local(async {
        let _on = remote_on();
        let b = bundled().await;
        let ask = async |params| {
            b.daemon
                .rpc(&b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, params)
                .await
        };
        let answer = ask(json!({ "coordinator": WORKSPACE.to_uppercase() })).await.unwrap();
        let issued = issued(CoordinatorRelayCredentialResult::parse(&answer).unwrap());
        assert_eq!(issued.principal_id, relay_principal());
        let expires = date::parse(&issued.expires_at).unwrap();
        assert!(expires <= now() + COORDINATOR_RELAY_CREDENTIAL_TTL_MS);
        let held = b.daemon.credentials.list();
        let record = held.iter().find(|held| held.id == issued.credential_id).unwrap();
        let label = record.label.clone().unwrap();
        assert_eq!(label, relay_credential_label("local-owner"));
        assert!(label.contains(COORDINATOR_RELAY_CREDENTIAL_LABEL));
        // It reads, as the coordinator preset does, and the relay's discovery names exactly that.
        let discover = async || b.daemon.rpc(&issued.token, "operator.discover", json!({})).await;
        assert!(discover().await.is_ok());
        let start = json!({ "workflowId": "x" });
        assert!(b.daemon.rpc(&issued.token, "runs.start", start).await.is_err());
        // Revoking another credential (the coordinator one issued by hand) is refused quietly.
        let other = held
            .iter()
            .find(|held| held.principal == relay_principal() && held.id != record.id)
            .unwrap();
        let revoked = ask(json!({ "revoke": other.id })).await.unwrap();
        assert_eq!(revoked, json!({ "revoked": false }));
        let revoked = ask(json!({ "revoke": record.id })).await.unwrap();
        assert_eq!(revoked, json!({ "revoked": true }));
        assert!(discover().await.is_err());
    });
}

#[test]
fn grants_exactly_the_presets_reads_with_peer_collaboration_on_which_the_remote_requires() {
    local(async {
        let _on = only_features(&["coordinator", "coordinator-remote", "peer-collaboration"]);
        let b = bundled().await;
        let permissions = async |token: &str| {
            let discovered = b.daemon.rpc(token, "operator.discover", json!({})).await.unwrap();
            let named = discovered["scope"]["permissions"].as_array().unwrap().clone();
            let mut named: Vec<_> = named.iter().map(|name| name.as_str().unwrap().to_owned()).collect();
            named.sort();
            named
        };
        // The preset as this daemon issues it carries the flag's grant; the relay's credential must not.
        assert!(
            permissions(&b.coordinator)
                .await
                .contains(&"peers.participate".to_owned())
        );
        let params = json!({ "coordinator": WORKSPACE });
        let answer = b
            .daemon
            .rpc(&b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, params)
            .await;
        let issued = issued(CoordinatorRelayCredentialResult::parse(&answer.unwrap()).unwrap());
        let mut reads: Vec<_> = PresetName::Coordinator
            .permissions()
            .into_iter()
            .map(|permission| permission.as_str().to_owned())
            .collect();
        reads.sort();
        assert_eq!(permissions(&issued.token).await, reads);
    });
}

#[test]
fn refuses_this_daemons_own_workspace_and_an_issuer_that_may_not_grant() {
    local(async {
        let _on = remote_on();
        let b = bundled().await;
        let ask = async |token: &str, coordinator: &str| {
            let params = json!({ "coordinator": coordinator });
            b.daemon.rpc(token, COORDINATOR_RELAY_CREDENTIAL_METHOD, params).await
        };
        let own = ask(&b.owner, &b.daemon.target.workspace_id).await;
        assert_eq!(code(&own), "COORDINATOR_INVALID");
        let viewer = b.daemon.issue("viewer", PresetName::Viewer).await;
        assert_eq!(code(&ask(&viewer, WORKSPACE).await), "AUTH_FORBIDDEN");
        assert_eq!(code(&ask(&b.coordinator, WORKSPACE).await), "AUTH_FORBIDDEN");
    });
}

/// The system's clock, and whether it was read: a relay credential's end is taken between the first look
/// at its issuer and the wait for the file.
#[derive(Default)]
struct Read(Cell<bool>);

impl Clock for Read {
    fn now(&self) -> i64 {
        self.0.set(true);
        now()
    }
}

#[test]
fn checks_the_issuer_again_in_the_issuing_transaction_and_ends_no_later_than_the_issuer() {
    local(async {
        let _on = remote_on();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials.json");
        let credentials = Rc::new(CredentialStore::open(&file).unwrap());
        let owner = credentials
            .issue(IssueOptions {
                principal: "local-owner".to_owned(),
                preset: Some(PresetName::Owner),
                expires_at: Some(now() + 60_000),
                ..IssueOptions::default()
            })
            .await
            .unwrap()
            .credential;
        let clock = Rc::new(Read::default());
        let source = RelayCredentialSource {
            credentials: credentials.clone(),
            workspace_id: random_uuid(),
            clock: clock.clone(),
        };
        let params = typed(json!({ "coordinator": WORKSPACE }));
        let issuer = RelayCredentialIssuer {
            principal_id: "local-owner".to_owned(),
            credential_id: Some(owner.id.clone()),
        };
        let issued = issued(relay_credential(&source, &params, &issuer).await.unwrap());
        let ends = |at: &str| date::parse(at).unwrap();
        assert!(ends(&issued.expires_at) <= ends(owner.expires_at.as_deref().unwrap()));
        let nobody = RelayCredentialIssuer {
            credential_id: None,
            ..issuer.clone()
        };
        let refused = relay_credential(&source, &params, &nobody).await;
        assert_refused(refused, "AUTH_REQUIRED", None);
        let another = RelayCredentialIssuer {
            principal_id: "x".to_owned(),
            ..issuer.clone()
        };
        let refused = relay_credential(&source, &params, &another).await;
        assert_refused(refused, "AUTH_FORBIDDEN", None);
        // Revoked while the issue waits for the lock: nothing is issued.
        let before = credentials.list().len();
        clock.0.set(false);
        let waiting = locked(&file, async || {
            let waiting = Promise::spawn(async move { relay_credential(&source, &params, &issuer).await });
            while !clock.0.get() {
                tokio::task::yield_now().await;
            }
            let mut held = text::parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
            let records = held["credentials"].as_array_mut().unwrap();
            let record = records.iter_mut().find(|record| record["id"] == json!(owner.id));
            record.unwrap()["revokedAt"] = json!(iso_from_ms(now()));
            std::fs::write(&file, text::stringify(&held)).unwrap();
            Ok(waiting)
        })
        .await
        .unwrap();
        assert_refused(waiting.await, "AUTH_INVALID", None);
        let held = credentials.list();
        assert_eq!(held.len(), before);
        assert!(held.iter().any(|held| held.id == owner.id && held.revoked_at.is_some()));
    });
}

#[test]
fn the_credential_is_not_answered_with_the_flag_off() {
    local(async {
        let _off = only_features(&[]);
        let b = bundled().await;
        let params = json!({ "coordinator": WORKSPACE });
        let answer = b
            .daemon
            .rpc(&b.owner, COORDINATOR_RELAY_CREDENTIAL_METHOD, params)
            .await;
        assert!(answer.is_err());
        let offer = json!({ "client": "t", "protocol": { "major": 2, "minor": 0 } });
        let hello = b.daemon.rpc(&b.owner, "hello", offer).await.unwrap();
        let methods = hello["methods"].as_array().unwrap();
        assert!(!methods.contains(&json!(COORDINATOR_RELAY_CREDENTIAL_METHOD)));
    });
}
