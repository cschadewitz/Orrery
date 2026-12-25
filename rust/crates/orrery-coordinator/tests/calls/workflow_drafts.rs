//! coordinator-workflow-drafts-1891.test.ts, what needs no daemon: a covered draft call's check at its
//! effect, which approval covers a draft, and a method that takes no operator target (#1891).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_auth::method::{DraftCheck, DraftInstance};
use orrery_base::{Json, OrreryError, Result, json};
use orrery_coordinator::gateway::{
    ActionApproval, COORDINATOR_DRAFT_BOUND_METHODS, CoordinatorApprovals, CoordinatorCallScope, CoordinatorDraftGrant,
    CoordinatorGateway, CoordinatorGatewayOptions, ExecutedOutcome, GatewayOutcome, ReadApproval,
};
use orrery_coordinator::service::draft_grant;
use orrery_model::MutationActor;
use orrery_model::coordinator::CoordinatorThread;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::gate::{answered, assert_not_made, came_to, due, execute, lapsed, lapses_once_asked, object, via, with};
use crate::support::{actor, coordinator_on, discovery, invoke, typed};

const CREATED: &str = "2026-12-11T00:00:01.000Z";
const EDIT: &str = "edit_workflow_draft";
const OPEN: &str = "open_workflow_draft";

fn laptop() -> MutationActor {
    actor("laptop", "c")
}

fn edit() -> Json {
    let rename = json!({ "op": "setWorkflow", "name": "Gated, renamed by the coordinator" });
    json!({ "workflowId": "gated", "expectedRevision": 0, "ops": [rename] })
}

/// The draft the approval in the thread covers.
fn mine() -> DraftInstance {
    DraftInstance {
        workflow_id: "gated".to_owned(),
        owner: "laptop".to_owned(),
        created_at: CREATED.to_owned(),
        ..DraftInstance::default()
    }
}

fn view(created_at: &str) -> Json {
    json!({
        "workflowId": "gated",
        "revision": 1,
        "createdAt": created_at,
        "owner": { "principalId": "laptop", "you": true },
    })
}

/// A gateway whose draft calls `answer` makes: the method and the check it was given.
fn gateway(
    answer: impl AsyncFn(&str, Option<DraftCheck>) -> Result<Json> + 'static,
    may_act: impl Fn() -> bool + 'static,
) -> CoordinatorGateway {
    let reads = invoke(async |call| match call.method.as_str() {
        "operator.discover" => Ok(with(
            discovery(&["workflowDrafts.apply", "workflowDrafts.open", "workflowDrafts.get"]),
            json!({
                "scope": {
                    "runs": "all",
                    "workflows": "*",
                    "permissions": ["config.read", "config.write", "coordinator.use"],
                },
            }),
        )),
        method => panic!("unexpected {method}"),
    });
    CoordinatorGateway::new(CoordinatorGatewayOptions {
        approvals: Some(Rc::new(|| {
            Some(CoordinatorApprovals {
                read: ReadApproval::Allow,
                mutate: Some(ActionApproval::Ask),
                ..CoordinatorApprovals::default()
            })
        })),
        may_act: Some(Rc::new(move |_, _| may_act())),
        execute: Some(execute(async move |call| {
            answer(&call.method, call.draft_instance).await
        })),
        ..CoordinatorGatewayOptions::new(reads)
    })
}

/// A thread whose approval `act_1` covers the draft of `gated`.
fn scope() -> CoordinatorCallScope {
    CoordinatorCallScope {
        draft_grant: Rc::new(|workflow| {
            (workflow == "gated").then(|| CoordinatorDraftGrant {
                action_id: "act_1".to_owned(),
                workflow_id: "gated".to_owned(),
                created_at: CREATED.to_owned(),
            })
        }),
        ..CoordinatorCallScope::new("cth_1")
    }
}

/// A delayed effect: the world changes (`change`), then the service asks the check about `draft` and
/// makes the effect, which `effects` counts.
fn effect(
    draft: Option<DraftInstance>,
    effects: &Rc<Cell<usize>>,
    change: impl Fn() + 'static,
) -> impl AsyncFn(&str, Option<DraftCheck>) -> Result<Json> + 'static {
    let effects = effects.clone();
    async move |_: &str, check: Option<DraftCheck>| {
        tokio::task::yield_now().await;
        change();
        check.expect("the check")(draft.as_ref())?;
        effects.set(effects.get() + 1);
        Ok(view(draft.as_ref().map_or("", |draft| draft.created_at.as_str())))
    }
}

mod a_covered_draft_calls_check {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn is_made_as_one_call_carrying_the_check_with_no_separate_read_first() {
        local(async {
            let _on = coordinator_on();
            let methods = Rc::new(RefCell::new(Vec::new()));
            let begun = Rc::new(Cell::new(0));
            let (made, begins) = (methods.clone(), begun.clone());
            let drafts = async move |method: &str, check: Option<DraftCheck>| {
                made.borrow_mut().push(method.to_owned());
                if let Some(check) = check {
                    check(Some(&mine()))?;
                }
                Ok(view(CREATED))
            };
            let scope = CoordinatorCallScope {
                begin: Some(Rc::new(move || begins.set(begins.get() + 1))),
                ..scope()
            };
            let answer = gateway(drafts, || true)
                .call(&laptop(), EDIT, &edit(), Some(&scope), None)
                .await;
            assert_eq!(*methods.borrow(), ["workflowDrafts.apply"]);
            assert_eq!(begun.get(), 1);
            // Made and covered (this stand-in's view is not the full contract, so it answers as invalid).
            let answer = answered(answer);
            assert_eq!(answer.covered_by.as_deref(), Some("act_1"));
            assert_ne!(answer.outcome, GatewayOutcome::Denied);
        });
    }

    #[test]
    fn refuses_at_the_effect_when_the_draft_the_authority_or_the_turn_changed_after_the_call_was_made() {
        local(async {
            let _on = coordinator_on();
            let effects = Rc::new(Cell::new(0));
            let laptop = laptop();
            // Replaced: another createdAt. Another's: another owner. Gone: none.
            let replaced = DraftInstance {
                created_at: "2026-12-11T00:00:09.000Z".to_owned(),
                ..mine()
            };
            let anothers = DraftInstance {
                owner: "desk".to_owned(),
                ..mine()
            };
            for draft in [Some(replaced), Some(anothers), None] {
                let edited = gateway(effect(draft.clone(), &effects, || ()), || true);
                let edited = edited.call(&laptop, EDIT, &edit(), Some(&scope()), None).await;
                assert_eq!(came_to(&edited), ("denied", Some("AUTH_FORBIDDEN")), "{draft:?}");
                // A covered open of a draft that is not the approved one is asked for instead, never made.
                let opened = gateway(effect(draft.clone(), &effects, || ()), || true);
                let args = json!({ "workflowId": "gated" });
                let opened = opened.call(&laptop, OPEN, &args, Some(&scope()), None).await;
                assert_eq!(came_to(&opened), ("gated", None), "{draft:?}");
            }
            // The person's authority ends mid-call.
            let may = Rc::new(Cell::new(true));
            let (ends, asked) = (may.clone(), may);
            let revoked = gateway(effect(Some(mine()), &effects, move || ends.set(false)), move || {
                asked.get()
            });
            let revoked = revoked.call(&laptop, EDIT, &edit(), Some(&scope()), None).await;
            assert_eq!(came_to(&revoked), ("denied", Some("AUTH_FORBIDDEN")));
            // A draft action of the workflow starts mid-call: the approval read is no longer in force.
            let in_force = Rc::new(Cell::new(true));
            let (ends, asked) = (in_force.clone(), in_force);
            let started = gateway(effect(Some(mine()), &effects, move || ends.set(false)), || true);
            let superseded = CoordinatorCallScope {
                in_force: Some(Rc::new(move |_| asked.get())),
                ..scope()
            };
            let started = started.call(&laptop, EDIT, &edit(), Some(&superseded), None).await;
            assert_eq!(came_to(&started), ("denied", Some("AUTH_FORBIDDEN")));
            // The turn ends mid-call.
            let ended = Rc::new(Cell::new(false));
            let (ends, asked) = (ended.clone(), ended);
            let late = gateway(effect(Some(mine()), &effects, move || ends.set(true)), || true);
            let ending = CoordinatorCallScope {
                ended: Some(Rc::new(move || asked.get().then(|| "turn-ended".to_owned()))),
                ..scope()
            };
            let late = late.call(&laptop, EDIT, &edit(), Some(&ending), None).await;
            assert_eq!(came_to(&late), ("denied", Some("RUN_STATE")));
            assert_eq!(effects.get(), 0);
        });
    }

    #[test]
    fn is_honoured_by_the_draft_methods_alone_and_never_by_deleting_or_renaming() {
        let mut methods = COORDINATOR_DRAFT_BOUND_METHODS.to_vec();
        methods.sort_unstable();
        assert_eq!(
            methods,
            [
                "workflowDrafts.apply",
                "workflowDrafts.create",
                "workflowDrafts.discard",
                "workflowDrafts.dryRun",
                "workflowDrafts.open",
                "workflowDrafts.publish",
                "workflowDrafts.review",
            ]
        );
    }

    #[test]
    fn an_approved_open_that_lapsed_is_never_dispatched_and_a_malformed_answer_grants_nothing() {
        local(async {
            let _on = coordinator_on();
            let methods = Rc::new(RefCell::new(Vec::new()));
            let made = methods.clone();
            let drafts = async move |method: &str, check: Option<DraftCheck>| {
                made.borrow_mut().push(method.to_owned());
                assert!(check.is_none());
                Ok(json!({ "not": "a draft" }))
            };
            let gateway = gateway(drafts, || true);
            let args = object(json!({ "workflowId": "gated" }));
            let open = async |due| {
                gateway
                    .execute(&laptop(), OPEN, Some(&args), via("cth_1", "act_9"), due)
                    .await
            };
            assert_not_made(&open(lapsed()).await, "lapsed");
            assert_not_made(&open(lapses_once_asked()).await, "lapsed");
            assert_eq!(*methods.borrow(), [""; 0]);
            // Made, but its answer is not a draft anyone can verify: unknown, under the key, never a grant.
            let answer = open(due()).await;
            assert_eq!((answer.outcome, answer.made), (ExecutedOutcome::Unknown, true));
            assert_eq!(answer.code.as_deref(), Some("receipt-malformed"));
            assert_eq!(answer.receipt, "coordinator:act_9");
            assert_eq!(*methods.borrow(), ["workflowDrafts.open"]);
        });
    }

    #[test]
    fn fails_closed_when_the_method_answered_without_asking_the_check() {
        local(async {
            let _on = coordinator_on();
            let unasking = gateway(async |_, _| Ok(view(CREATED)), || true);
            let answer = unasking.call(&laptop(), EDIT, &edit(), Some(&scope()), None).await;
            assert_eq!(came_to(&answer), ("error", Some("INTERNAL")));
            assert_eq!(answered(answer).result, None);
        });
    }
}

/// An executed action of the thread: `with` replaces its fields, and a `null` leaves one out.
fn action(id: &str, tool: &str, started_at: &str, over: Json) -> Json {
    let last = id.chars().last().unwrap();
    let mut action = with(
        json!({
            "id": id,
            "callId": format!("call_{id}"),
            "tool": tool,
            "effect": "mutate",
            "argsDigest": "sha256:0",
            "expiresAt": "2026-12-12T00:00:00.000Z",
            "proposedAt": started_at,
            "status": "executed",
            "outcome": "ok",
            "decidedBy": "laptop",
            "startedAt": started_at,
            "args": { "workflowId": "gated" },
            "receipt": format!("workflow-draft:gated@2026-12-11T00:00:0{last}.000Z"),
        }),
        over,
    );
    action.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    action
}

fn thread(actions: &[Json]) -> CoordinatorThread {
    let actions = actions
        .iter()
        .map(|action| (action["id"].as_str().unwrap().to_owned(), action.clone()));
    typed(json!({
        "id": "cth_1",
        "owner": "laptop",
        "status": "open",
        "openedAt": "2026-12-11T00:00:00.000Z",
        "updatedAt": "2026-12-11T00:00:00.000Z",
        "messages": [],
        "turns": {},
        "toolCalls": {},
        "actions": Json::Object(actions.collect()),
        "mandates": {},
        "watches": {},
        "notifications": [],
    }))
}

fn covering(actions: &[Json]) -> Option<String> {
    draft_grant(&thread(actions), "gated").map(|grant| grant.action_id)
}

#[test]
fn the_approval_is_the_latest_create_or_open_of_the_persons_own_draft_ended_by_a_discard_that_may_have_been_made() {
    let discard = |over: Json| {
        action(
            "act_2",
            "discard_workflow_draft",
            "2026-12-11T03:00:00.000Z",
            with(json!({ "receipt": "x" }), over),
        )
    };
    let open = |over: Json| action("act_1", OPEN, "2026-12-11T01:00:00.000Z", over);
    let plain = open(json!({}));
    let granted = CoordinatorDraftGrant {
        action_id: "act_1".to_owned(),
        workflow_id: "gated".to_owned(),
        created_at: CREATED.to_owned(),
    };
    assert_eq!(
        draft_grant(&thread(std::slice::from_ref(&plain)), "gated"),
        Some(granted)
    );
    assert_eq!(draft_grant(&thread(std::slice::from_ref(&plain)), "other"), None);
    // In the order the calls were made, not proposed: a discard made after the second open ends it.
    let created = action("act_3", "create_workflow_draft", "2026-12-11T02:00:00.000Z", json!({}));
    assert_eq!(covering(&[plain.clone(), discard(json!({})), created]), None);
    // An unknown discard ends it too; a refused one does not.
    assert_eq!(
        covering(&[plain.clone(), discard(json!({ "outcome": "unknown" }))]),
        None
    );
    let failed = discard(json!({ "outcome": "failed" }));
    assert_eq!(covering(&[plain.clone(), failed]).as_deref(), Some("act_1"));
    // A discard refused before dispatch (#1885) did nothing: the approval stands.
    let lapsed = discard(json!({ "outcome": "failed", "code": "lapsed", "attempted": false }));
    assert_eq!(covering(&[plain, lapsed]).as_deref(), Some("act_1"));
    // An open whose answer was unconfirmed (#1885) grants nothing, whatever its receipt says.
    let unconfirmed = json!({ "outcome": "unknown", "code": "receipt-malformed" });
    assert_eq!(covering(&[open(unconfirmed)]), None);
    // Not an approval that granted nothing: another's draft (no draft receipt), another decider, a failure.
    assert_eq!(covering(&[open(json!({ "receipt": "coordinator:act_1" }))]), None);
    assert_eq!(covering(&[open(json!({ "decidedBy": "desk" }))]), None);
    assert_eq!(covering(&[open(json!({ "outcome": "failed" }))]), None);
    // Edits and reviews never grant.
    assert_eq!(covering(&[open(json!({ "tool": EDIT }))]), None);
}

#[test]
fn a_method_that_takes_no_operator_target_is_called_without_the_one_the_gateway_fills_in() {
    local(async {
        let _on = coordinator_on();
        let invoked = Rc::new(RefCell::new(Vec::new()));
        let calls = invoked.clone();
        let reads = invoke(async move |call| {
            calls.borrow_mut().push((call.method.clone(), call.params));
            match call.method.as_str() {
                "operator.discover" => Ok(discovery(&["runs.dryRunReport"])),
                method => Err(OrreryError::plain(format!("unexpected {method}"))),
            }
        });
        let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions::new(reads));
        let args = json!({ "runId": "run_1" });
        let answer = gateway.call(&laptop(), "get_dry_run_report", &args, None, None).await;
        assert_eq!(came_to(&answer).0, "error");
        assert_eq!(
            invoked.borrow().last(),
            Some(&("runs.dryRunReport".to_owned(), args)),
            "{answer:?}"
        );
    });
}
