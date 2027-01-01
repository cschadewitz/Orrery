//! Routed calls (#1899) at the gateway: packages/daemon/test/coordinator-routing-1899.test.ts, "the
//! gateway's routed changes". A stand-in session gives the outcomes of a routed change that a read-only
//! coordinator credential cannot reach: a lost connection, a changed store, a refusal.

use std::rc::Rc;

use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_coordinator::gateway::{
    COORDINATOR_FIRST_USE_KEY, CoordinatorCallScope, CoordinatorGateway, CoordinatorGatewayOptions,
    CoordinatorLinkedRoutes, Due, ExecutedAnswer, ExecutedOutcome, GatedCall, GatewayCall, GatewayOutcome, action_call,
    link_receipt, parse_link_receipt,
};
use orrery_coordinator::linked_daemons::{LinkedDaemonProblem, LinkedSessionFailure};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};
use orrery_model::{CoordinatorActionEffect, CoordinatorVia, MutationActor};
use orrery_protocol::ProtocolError;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::remote_on;
use crate::stand::{
    Stand, answered, answering, approved_scope, came_to, denied, moved, not_made, outcome, page, there,
    unapproved_scope,
};
use crate::support::{actor, ask_everything, assert_includes, discovery, forbidden, invoke, target, typed};

const CANCEL: &str = "operator.cancel";
const HERE_OPERATIONS: [&str; 3] = ["operator.discover", "operator.page", CANCEL];
const THERE_OPERATIONS: [&str; 2] = ["operator.page", CANCEL];

fn owner() -> MutationActor {
    actor("laptop", "cred")
}

/// A linked daemon that lets the coordinator credential cancel.
fn cancels() -> Stand {
    let mut stand = Stand::new(&THERE_OPERATIONS, async |_, _, _| {
        Ok(json!({ "runId": "run-gate", "asOf": "2026-12-11T00:00:00.000Z" }))
    });
    stand.tools = vec!["list_runs"];
    stand
}

/// The gateway of a daemon where `laptop` may cancel, routed to `linked`.
fn gateway(linked: &Rc<Stand>) -> CoordinatorGateway {
    let linked: Rc<dyn CoordinatorLinkedRoutes> = linked.clone();
    let mut options = CoordinatorGatewayOptions::new(invoke(async |call| match &*call.method {
        "operator.discover" => {
            let mut answer = discovery(&HERE_OPERATIONS);
            answer["collections"] = json!(["runs"]);
            Ok(answer)
        }
        "operator.page" => Ok(page(&typed(target()))),
        method => Err(OrreryError::plain(format!("unexpected {method}"))),
    }));
    options.approvals = Some(Rc::new(|| Some(ask_everything())));
    options.may_act = Some(Rc::new(|_, _| true));
    options.execute = Some(Rc::new(|_| {
        Box::pin(async { Err(OrreryError::plain("a routed change is never made on this daemon")) })
    }));
    options.linked = Some(linked);
    CoordinatorGateway::new(options)
}

fn stand(change: impl FnOnce(&mut Stand)) -> (CoordinatorGateway, Rc<Stand>) {
    let mut stand = cancels();
    change(&mut stand);
    let stand = Rc::new(stand);
    (gateway(&stand), stand)
}

fn scope() -> CoordinatorCallScope {
    approved_scope(&there(), "laptop")
}

fn args() -> Json {
    json!({ "daemon": "box", "runId": "run-gate", "reason": "stale" })
}

/// The arguments the action of `args` stores.
fn stored() -> JsonObject {
    let mut stored = object(args());
    stored.insert("target".to_owned(), json!(there()));
    stored
}

fn first_use() -> JsonObject {
    object(json!({ "daemon": "box", (COORDINATOR_FIRST_USE_KEY): { "target": there() } }))
}

#[track_caller]
fn object(value: Json) -> JsonObject {
    match value {
        Json::Object(object) => object,
        other => panic!("{other} is not an object"),
    }
}

async fn call(gateway: &CoordinatorGateway, name: &str, args: Json, scope: &CoordinatorCallScope) -> GatewayCall {
    gateway.call(&owner(), name, &args, Some(scope), None).await
}

async fn execute_as(
    gateway: &CoordinatorGateway,
    approver: &MutationActor,
    name: &str,
    args: &JsonObject,
    due: Due,
) -> ExecutedAnswer {
    let via = CoordinatorVia {
        coordinator: "thr_1".to_owned(),
        action: "act_1".to_owned(),
        mandate: None,
    };
    gateway.execute(approver, name, Some(args), via, due).await
}

async fn execute(gateway: &CoordinatorGateway, name: &str, args: &JsonObject) -> ExecutedAnswer {
    execute_as(gateway, &owner(), name, args, Rc::new(|| true)).await
}

#[track_caller]
fn gated(call: GatewayCall) -> GatedCall {
    match call {
        GatewayCall::Gated(call) => call,
        GatewayCall::Answered(answer) => panic!("answered {answer:?}"),
    }
}

fn failure(reason: LinkedDaemonProblem, message: &str, sent: bool) -> LinkedSessionFailure {
    LinkedSessionFailure {
        reason,
        message: message.to_owned(),
        sent,
        last_heard_at: None,
    }
}

#[test]
fn gates_a_change_with_the_daemon_and_the_store_its_discovery_named() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|_| {});
        let call = gated(call(&gateway, "cancel_run", args(), &scope()).await);
        assert_eq!(call.tool, "cancel_run");
        assert_eq!(call.daemon.as_deref(), Some("box"));
        assert_eq!(call.args, Some(stored()));
        assert!(linked.calls.borrow().is_empty());
        // The action's call is the agent's.
        let agents = action_call("cancel_run", Some(&stored()));
        assert_eq!((&*agents.tool, agents.args), ("cancel_run", Some(object(args()))));
    });
}

#[test]
fn asks_for_first_use_when_the_thread_has_no_approval_of_the_daemon() {
    local(async {
        let _on = remote_on();
        let (gateway, _) = stand(|_| {});
        let listed = call(&gateway, "list_runs", json!({ "daemon": "box" }), &unapproved_scope()).await;
        let gated = gated(listed);
        assert_eq!(gated.tool, "list_runs");
        assert_eq!(gated.daemon.as_deref(), Some("box"));
        assert_eq!(gated.effect, CoordinatorActionEffect::Mutate);
        let stored = gated.args.unwrap();
        // It names the daemon's store.
        assert_includes(&stored, Json::Object(first_use()));
        let agents = action_call("list_runs", Some(&stored));
        let asked = object(json!({ "daemon": "box" }));
        assert_eq!((&*agents.tool, agents.args.as_ref()), ("list_runs", Some(&asked)));
        assert!(gateway.may_decide(&owner(), "list_runs", Some(&stored)));
        // Without the first-use key, a read is never an action to decide.
        assert!(!gateway.may_decide(&owner(), "list_runs", Some(&asked)));
    });
}

#[test]
fn in_a_turn_a_watch_started_reads_only_an_approved_daemon_and_proposes_nothing_there() {
    local(async {
        let _on = remote_on();
        let watching = |scope: CoordinatorCallScope| CoordinatorCallScope {
            watch_turn: true,
            ..scope
        };
        let list = json!({ "daemon": "box" });
        // No first-use card, and no connection opened to name the store.
        let (gateway, unapproved) = stand(|_| {});
        let first = call(&gateway, "list_runs", list.clone(), &watching(unapproved_scope())).await;
        assert_eq!(outcome(first), denied("WATCH_TURN"));
        assert!(unapproved.sessions.borrow().is_empty());
        // No routed change, even on an approved daemon, and nothing sent.
        let (gateway, approved) = stand(|stand| {
            stand.answer = answering(async |method, _, _| {
                Ok(if method == "operator.page" {
                    page(&there())
                } else {
                    Json::Null
                })
            });
        });
        let change = call(&gateway, "cancel_run", args(), &watching(scope())).await;
        assert_eq!(outcome(change), denied("WATCH_TURN"));
        assert!(approved.sessions.borrow().is_empty());
        // Another person's link is still refused for what it is, before anything else.
        let (theirs, other) = stand(|stand| stand.enrolled_by = Some("someone-else".to_owned()).into());
        let refused = call(&theirs, "list_runs", list.clone(), &watching(scope())).await;
        assert_eq!(outcome(refused), denied("LINK_NOT_OWNED"));
        assert!(other.sessions.borrow().is_empty());
        // A read of a daemon the thread approved is made, labelled, as in a person's turn.
        let read = answered(call(&gateway, "list_runs", list, &watching(scope())).await);
        assert_eq!(read.outcome, GatewayOutcome::Ok, "{read:?}");
        assert_eq!(read.result.unwrap()["daemon"], "box");
        assert_eq!(approved.methods_called(), ["operator.page"]);
        // Approved as another store than it serves now (#2255): no card in a watch's turn, nothing asked.
        let (gateway, now) = stand(|_| {});
        let before = watching(approved_scope(&moved(&there()), "laptop"));
        let changed = call(&gateway, "list_runs", json!({ "daemon": "box" }), &before).await;
        assert_eq!(outcome(changed), denied("TARGET_CHANGED"));
        assert!(now.calls.borrow().is_empty());
    });
}

#[test]
fn asks_again_only_where_the_person_can_be_asked_never_making_the_call_on_the_old_approval() {
    local(async {
        let _on = remote_on();
        let before = moved(&there());
        let (gateway, linked) = stand(|_| {});
        for (name, args) in [("list_runs", json!({ "daemon": "box" })), ("cancel_run", args())] {
            let scope = approved_scope(&before, "laptop");
            let card = gated(call(&gateway, name, args.clone(), &scope).await);
            assert_eq!(card.effect, CoordinatorActionEffect::Mutate, "{name}");
            let mut stored = args;
            stored[COORDINATOR_FIRST_USE_KEY] = json!({ "target": there(), "replaces": before });
            assert_eq!(card.args.map(Json::Object), Some(stored), "{name}");
        }
        assert!(linked.calls.borrow().is_empty());
    });
}

#[test]
fn makes_an_approved_change_there_once_with_the_approved_target() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|_| {});
        let answer = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(came_to(&answer), (ExecutedOutcome::Ok, true, None), "{answer:?}");
        assert_eq!(answer.receipt, "run-gate");
        let params = json!({ "runId": "run-gate", "reason": "stale", "target": there() });
        assert_eq!(*linked.calls.borrow(), [(CANCEL.to_owned(), params)]);
    });
}

#[test]
fn refuses_with_nothing_sent_when_the_daemon_now_serves_another_store() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|stand| stand.target = moved(&there()));
        let answer = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(came_to(&answer), not_made("TARGET_CHANGED"));
        assert!(linked.calls.borrow().is_empty());
    });
}

#[test]
fn refuses_with_nothing_sent_when_the_credential_there_may_not_make_it_or_the_approval_lapsed() {
    local(async {
        let _on = remote_on();
        let (gateway, narrowed) = stand(|stand| stand.operations = vec!["operator.page"]);
        let answer = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(came_to(&answer), not_made("AUTH_FORBIDDEN"));
        let (gateway, lapsed) = stand(|_| {});
        let answer = execute_as(&gateway, &owner(), "cancel_run", &stored(), Rc::new(|| false)).await;
        assert_eq!(came_to(&answer), not_made("lapsed"));
        assert!(narrowed.calls.borrow().is_empty() && lapsed.calls.borrow().is_empty());
    });
}

#[test]
fn records_unknown_never_failed_when_the_call_was_sent_and_its_answer_lost() {
    local(async {
        let _on = remote_on();
        let (gateway, _) = stand(|stand| {
            stand.answer = answering(async |method, _, _| {
                let reset = OrreryError::plain("reset");
                Err(OrreryError::foreign(RemoteUnreachable::new(method, reset)))
            });
        });
        let lost = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(
            came_to(&lost),
            (ExecutedOutcome::Unknown, true, Some("connection-lost"))
        );
        let (gateway, _) = stand(|stand| stand.fail = Some(failure(LinkedDaemonProblem::Unreachable, "lost", true)));
        let after = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!((after.outcome, after.made), (ExecutedOutcome::Unknown, true));
        let (gateway, _) = stand(|stand| stand.answer = answering(async |_, _, _| Ok(json!({ "nonsense": true }))));
        let malformed = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(malformed.outcome, ExecutedOutcome::Unknown);
        assert_eq!(malformed.code.as_deref(), Some("receipt-malformed"));
    });
}

#[test]
fn fails_closed_nothing_attempted_when_the_daemon_cannot_be_reached_before_the_call() {
    local(async {
        let _on = remote_on();
        let (gateway, _) = stand(|stand| {
            stand.fail = Some(failure(LinkedDaemonProblem::Unreachable, "ssh failed", false));
        });
        let answer = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(came_to(&answer), not_made("LINKED_DAEMON_UNREACHABLE"));
    });
}

#[test]
fn reports_the_daemons_own_guard_refusing_the_call_as_refused_before_it_ran() {
    local(async {
        let _on = remote_on();
        let (gateway, _) = stand(|stand| {
            stand.answer = answering(async |method, _, _| {
                let refusal: ProtocolError = typed(json!({ "code": "AUTH_FORBIDDEN", "message": "no" }));
                Err(OrreryError::foreign(RemoteFault::new(method, &refusal)))
            });
        });
        let answer = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(came_to(&answer), not_made("AUTH_FORBIDDEN"));
    });
}

#[test]
fn makes_an_approved_first_use_only_when_the_daemon_still_names_the_approved_store() {
    local(async {
        let _on = remote_on();
        let (gateway, same) = stand(|_| {});
        let answer = execute(&gateway, "list_runs", &first_use()).await;
        assert_eq!(came_to(&answer), (ExecutedOutcome::Ok, true, None), "{answer:?}");
        assert_eq!(answer.receipt, link_receipt("box", &there()));
        let named = parse_link_receipt(Some(&answer.receipt)).unwrap();
        assert_eq!((&*named.daemon, named.target), ("box", there()));
        let (gateway, _) = stand(|stand| stand.target = moved(&there()));
        let answer = execute(&gateway, "list_runs", &first_use()).await;
        assert_eq!(came_to(&answer), not_made("TARGET_CHANGED"));
        assert!(same.calls.borrow().is_empty());
    });
}

#[test]
fn withholds_a_routed_read_whose_answer_names_another_store_than_the_connection_discovered() {
    local(async {
        let _on = remote_on();
        let (gateway, _) = stand(|stand| {
            stand.answer = answering(async |_, _, _| Ok(page(&moved(&there()))));
        });
        let read = call(&gateway, "list_runs", json!({ "daemon": "box" }), &scope()).await;
        assert_eq!(
            outcome(read),
            (GatewayOutcome::Error, Some("TARGET_CHANGED".to_owned()))
        );
    });
}

#[test]
fn never_routes_a_workflow_draft_or_a_publish() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|_| {});
        for (name, args) in [
            ("open_workflow_draft", json!({ "daemon": "box", "workflowId": "wf" })),
            (
                "publish_workflow_draft",
                json!({ "daemon": "box", "workflowId": "wf", "expectedRevision": 1, "reviewToken": "t" }),
            ),
            (
                "respond_to_approval",
                json!({ "daemon": "box", "runId": "r", "inputId": "i", "answer": "yes" }),
            ),
        ] {
            let answer = call(&gateway, name, args, &scope()).await;
            assert_eq!(outcome(answer), denied("NOT_SUPPORTED"), "{name}");
        }
        assert!(linked.calls.borrow().is_empty());
    });
}

#[test]
fn reads_nothing_elsewhere_for_a_fan_out_the_person_may_not_make_here() {
    local(async {
        let _on = remote_on();
        let mut elsewhere = cancels();
        elsewhere.fail = Some(failure(LinkedDaemonProblem::Unreachable, "never", false));
        let elsewhere = Rc::new(elsewhere);
        let mut options = CoordinatorGatewayOptions::new(invoke(async |_| -> Result<Json> { Err(forbidden()) }));
        options.linked = Some(elsewhere.clone());
        let narrowed = CoordinatorGateway::new(options);
        let answer = answered(call(&narrowed, "list_runs", json!({ "daemon": "all" }), &scope()).await);
        assert_eq!(answer.outcome, GatewayOutcome::Denied);
        assert!(elsewhere.sessions.borrow().is_empty() && elsewhere.calls.borrow().is_empty());
    });
}

#[test]
fn opens_every_session_for_the_threads_owner_who_enrolled_the_link() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|stand| {
            stand.answer = answering(async |method, _, _| {
                Ok(if method == "operator.page" {
                    page(&there())
                } else {
                    json!({ "runId": "run-gate", "asOf": "2026-12-11T00:00:00.000Z" })
                })
            });
        });
        // The read, the change, the card and its decision.
        let read = answered(call(&gateway, "list_runs", json!({ "daemon": "box" }), &scope()).await);
        assert_eq!(read.outcome, GatewayOutcome::Ok);
        gated(call(&gateway, "cancel_run", args(), &scope()).await);
        let changed = execute(&gateway, "cancel_run", &stored()).await;
        assert_eq!(changed.outcome, ExecutedOutcome::Ok);
        let used = execute(&gateway, "list_runs", &first_use()).await;
        assert_eq!(used.outcome, ExecutedOutcome::Ok);
        assert!(gateway.may_decide(&owner(), "list_runs", Some(&first_use())));
        assert!(gateway.may_decide(&owner(), "cancel_run", Some(&stored())));
        let owners = linked.owners();
        assert!(
            !owners.is_empty() && owners.iter().all(|owner| owner == "laptop"),
            "{owners:?}"
        );
    });
}

/// A link that is not the thread owner's: every read, card, decision and execution is refused, and
/// nothing is opened.
async fn never_used(enrolled_by: Option<&str>, code: &str) {
    let _on = remote_on();
    let (gateway, linked) = stand(|stand| stand.enrolled_by = enrolled_by.map(str::to_owned).into());
    // With an approval in the thread, and without one: no read, and no card to ask for one.
    for scope in [scope(), unapproved_scope()] {
        let read = call(&gateway, "list_runs", json!({ "daemon": "box" }), &scope).await;
        assert_eq!(outcome(read), denied(code));
    }
    let change = call(&gateway, "cancel_run", args(), &scope()).await;
    assert_eq!(outcome(change), denied(code));
    // A card already proposed cannot be approved, nor made if it was.
    for (name, args) in [("list_runs", first_use()), ("cancel_run", stored())] {
        assert!(!gateway.may_decide(&owner(), name, Some(&args)), "{name}");
        let answer = execute(&gateway, name, &args).await;
        assert_eq!(came_to(&answer), not_made(code), "{name}");
    }
    assert!(linked.sessions.borrow().is_empty());
    assert!(linked.calls.borrow().is_empty());
}

#[test]
fn a_link_another_person_enrolled_is_never_used() {
    local(never_used(Some("someone-else"), "LINK_NOT_OWNED"));
}

#[test]
fn a_link_whose_record_names_nobody_is_never_used() {
    local(never_used(None, "LINK_OWNER_UNVERIFIED"));
}

#[test]
fn refuses_when_the_calls_scope_names_no_owner_or_another_owner_than_the_caller() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(|_| {});
        let list = json!({ "daemon": "box" });
        let ownerless = CoordinatorCallScope::new("thr_1");
        let read = answered(call(&gateway, "list_runs", list.clone(), &ownerless).await);
        assert_eq!(read.code.as_deref(), Some("LINK_OWNER_UNVERIFIED"));
        let theirs = approved_scope(&there(), "someone-else");
        let read = answered(call(&gateway, "list_runs", list.clone(), &theirs).await);
        assert_eq!(read.outcome, GatewayOutcome::Denied);
        let stranger = actor("someone-else", "c2");
        let read = answered(gateway.call(&stranger, "list_runs", &list, Some(&theirs), None).await);
        assert_eq!(read.code.as_deref(), Some("LINK_NOT_OWNED"));
        assert!(!gateway.may_decide(&stranger, "list_runs", Some(&first_use())));
        let answer = execute_as(&gateway, &stranger, "cancel_run", &stored(), Rc::new(|| true)).await;
        assert_eq!(came_to(&answer), not_made("LINK_NOT_OWNED"));
        assert!(linked.sessions.borrow().is_empty());
    });
}
