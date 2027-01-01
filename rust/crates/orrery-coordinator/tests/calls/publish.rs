//! coordinator-publish-1892.test.ts, what needs no daemon: an approved publish's check at its effect
//! boundary, its receipt, and the same through the gateway (#1892).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_auth::method::{DraftCheck, DraftInstance};
use orrery_base::{Json, Result, json};
use orrery_coordinator::gateway::{
    ActionApproval, CoordinatorApprovals, CoordinatorCallScope, CoordinatorDraftGrant, CoordinatorExecution,
    CoordinatorGateway, CoordinatorGatewayOptions, ExecutedAnswer, ExecutedOutcome, ReadApproval,
};
use orrery_coordinator::publish::{PublishBoundary, PublishNow, parse_publish_receipt, publish_check, publish_receipt};
use orrery_model::{CoordinatorActionEffect, MutationActor};
use orrery_protocol::{COORDINATOR_REVIEWED_KEY, CoordinatorReviewedPublish};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::gate::{assert_not_made, came_to, due, execute, gated, object, via, with};
use crate::support::{actor, coordinator_on, discovery, invoke, typed};

const PUBLISH: &str = "publish_workflow_draft";
const CREATED: &str = "2026-12-11T00:00:01.000Z";
const GATED: &str = "id: gated
name: Gated
version: \"1\"
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
";

fn template() -> Json {
    json!({ "id": "mine/hello", "path": "templates/mine/hello.md", "text": "---\nid: mine/hello\n---\nHello.\n" })
}

fn writes() -> Json {
    json!({
        "path": "workflows/gated.yaml",
        "templates": [template()],
        "layout": { "path": "workflows/.layout/gated.json", "before": null, "after": "{ \"v\": 1 }\n" },
    })
}

/// The review a daemon answers for the draft.
fn review() -> Json {
    json!({
        "revision": 1,
        "baseVersion": "1",
        "nextVersion": "2",
        "baseText": GATED,
        "text": GATED.replace("version: \"1\"", "version: \"2\""),
        "reviewToken": "tok",
        "writes": writes(),
    })
}

/// The same, as the action keeps it.
fn reviewed() -> Json {
    with(review(), json!({ "workflowId": "gated", "draftCreatedAt": CREATED }))
}

fn published() -> Json {
    json!({
        "workflowId": "gated",
        "version": "2",
        "apply": {
            "outcome": "applied",
            "status": {
                "savedRevision": "r",
                "activeGeneration": "g-2",
                "activeRevision": "r",
                "state": "active",
                "restartRequired": [],
            },
            "validation": { "errors": [] },
        },
    })
}

const NOW: PublishNow = PublishNow {
    due: true,
    may_publish: true,
};

fn boundary() -> PublishBoundary {
    PublishBoundary {
        workflow_id: "gated".to_owned(),
        owner: "laptop".to_owned(),
        created_at: CREATED.to_owned(),
        review_token: Some("tok".to_owned()),
        writes: Some(typed(writes())),
    }
}

fn refusal(approver: &str, draft: Option<&PublishBoundary>, now: PublishNow) -> Option<&'static str> {
    let reviewed: CoordinatorReviewedPublish = typed(reviewed());
    publish_check(&reviewed, approver, draft, now).map(|refused| refused.code)
}

#[test]
fn passes_only_the_same_draft_with_the_same_review_while_due_and_permitted() {
    let same = boundary();
    assert_eq!(refusal("laptop", Some(&same), NOW), None);
    let late = PublishNow { due: false, ..NOW };
    assert_eq!(refusal("laptop", Some(&same), late), Some("lapsed"));
    let forbidden = PublishNow {
        may_publish: false,
        ..NOW
    };
    assert_eq!(refusal("laptop", Some(&same), forbidden), Some("AUTH_FORBIDDEN"));
    assert_eq!(refusal("laptop", None, NOW), Some("DRAFT_REPLACED"));
    assert_eq!(refusal("desk", Some(&same), NOW), Some("DRAFT_REPLACED"));
    let again = PublishBoundary {
        created_at: "2026-12-11T00:00:02.000Z".to_owned(),
        ..boundary()
    };
    assert_eq!(refusal("laptop", Some(&again), NOW), Some("DRAFT_REPLACED"));
    let other = PublishBoundary {
        workflow_id: "other".to_owned(),
        ..boundary()
    };
    assert_eq!(refusal("laptop", Some(&other), NOW), Some("DRAFT_REPLACED"));
    for review_token in [Some("new".to_owned()), None] {
        let changed = PublishBoundary {
            review_token,
            ..boundary()
        };
        assert_eq!(refusal("laptop", Some(&changed), NOW), Some("REVIEW_CHANGED"));
    }
}

#[test]
fn passes_only_a_publish_about_to_write_exactly_the_files_the_card_showed() {
    let extra = with(
        template(),
        json!({ "id": "mine/extra", "path": "templates/mine/extra.md" }),
    );
    let reworded = with(
        template(),
        json!({ "text": "---\nid: mine/hello\n---\nSomething else.\n" }),
    );
    let layout = |over: Json| json!({ "layout": with(writes()["layout"].clone(), over) });
    let others = [
        None,
        Some(json!({ "path": "workflows/other.yaml" })),
        Some(json!({ "templates": [] })),
        Some(json!({ "templates": [template(), extra] })),
        Some(json!({ "templates": [reworded] })),
        Some(layout(json!({ "before": "{}\n" }))),
        Some(layout(json!({ "after": "{ \"v\": 2 }\n" }))),
    ];
    for other in others {
        let changed = PublishBoundary {
            writes: other.clone().map(|other| typed(with(writes(), other))),
            ..boundary()
        };
        assert_eq!(
            refusal("laptop", Some(&changed), NOW),
            Some("WRITES_CHANGED"),
            "{other:?}"
        );
    }
}

#[test]
fn names_only_a_publishs_answer_in_its_receipt() {
    let result = published();
    let receipt = publish_receipt(Some(&result));
    assert_eq!(receipt.as_deref(), Some("workflow-published:gated@2/applied/g-2"));
    let spaced = with(result, json!({ "version": "two words" }));
    assert_eq!(publish_receipt(Some(&spaced)), None);
    assert_eq!(publish_receipt(Some(&json!({ "workflowId": "gated" }))), None);
    assert_eq!(parse_publish_receipt(Some("workflow-draft:gated@x")), None);
    assert_eq!(parse_publish_receipt(None), None);
}

/// The draft as the publish has it at its effect, with the review and the files the card showed.
fn draft() -> DraftInstance {
    DraftInstance {
        workflow_id: "gated".to_owned(),
        owner: "laptop".to_owned(),
        created_at: CREATED.to_owned(),
        review_token: Some("tok".to_owned()),
        writes: Some(writes()),
    }
}

fn laptop() -> MutationActor {
    actor("laptop", "c")
}

/// The agent's call.
fn call() -> Json {
    json!({ "workflowId": "gated", "expectedRevision": 1, "reviewToken": "tok" })
}

/// The same with the daemon's review, as the person approved it.
fn approved() -> Json {
    let mut args = call();
    args[COORDINATOR_REVIEWED_KEY] = reviewed();
    args
}

fn gateway(
    answer: impl AsyncFn(CoordinatorExecution) -> Result<Json> + 'static,
    may_act: impl Fn() -> bool + 'static,
) -> CoordinatorGateway {
    let reads = invoke(async |call| match call.method.as_str() {
        "operator.discover" => Ok(with(
            discovery(&["workflowDrafts.publish", "workflowDrafts.review", "workflowDrafts.open"]),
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
        execute: Some(execute(answer)),
        ..CoordinatorGatewayOptions::new(reads)
    })
}

/// `check?.(draft)`.
fn ask(check: Option<&DraftCheck>, draft: Option<&DraftInstance>) -> Result<()> {
    check.map_or(Ok(()), |check| check(draft))
}

/// A gateway whose publish asks the check about `at` and answers `answer`.
fn answering(at: Option<DraftInstance>, answer: Json) -> CoordinatorGateway {
    let answers = async move |call: CoordinatorExecution| {
        ask(call.draft_instance.as_ref(), at.as_ref())?;
        Ok(answer.clone())
    };
    gateway(answers, || true)
}

async fn publish(gateway: &CoordinatorGateway, args: Json, due: Rc<dyn Fn() -> bool>) -> ExecutedAnswer {
    let via = via("cth_1", "act_9");
    gateway.execute(&laptop(), PUBLISH, Some(&object(args)), via, due).await
}

#[test]
fn makes_the_agents_call_alone_bound_by_the_check_and_fails_closed_without_the_review_or_the_check() {
    local(async {
        let _on = coordinator_on();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let calls = seen.clone();
        let publishing = async move |call: CoordinatorExecution| {
            calls.borrow_mut().push((call.method, call.params));
            ask(call.draft_instance.as_ref(), Some(&draft()))?;
            Ok(published())
        };
        let bound = gateway(publishing, || true);
        let done = publish(&bound, approved(), due()).await;
        assert_eq!((done.outcome, done.made), (ExecutedOutcome::Ok, true), "{done:?}");
        assert_eq!(done.receipt, "workflow-published:gated@2/applied/g-2");
        // The daemon's review never reaches the method; the agent's arguments do.
        assert_eq!(*seen.borrow(), [("workflowDrafts.publish".to_owned(), call())]);
        // No review, or one for another token: never made.
        for args in [call(), with(approved(), json!({ "reviewToken": "other" }))] {
            assert_not_made(&publish(&bound, args, due()).await, "NOT_EXECUTABLE");
        }
        assert_eq!(seen.borrow().len(), 1);
        // A publish that answered without asking the check is never ok.
        let unbound = gateway(async |_| Ok(published()), || true);
        let unasked = publish(&unbound, approved(), due()).await;
        assert_eq!(
            (unasked.outcome, unasked.code.as_deref()),
            (ExecutedOutcome::Unknown, Some("unbound"))
        );
    });
}

#[test]
fn refuses_at_the_boundary_with_nothing_made_when_the_draft_the_review_or_the_authority_changed() {
    local(async {
        let _on = coordinator_on();
        let rereviewed = DraftInstance {
            review_token: Some("new".to_owned()),
            ..draft()
        };
        let replaced = DraftInstance {
            created_at: "2026-12-11T00:00:09.000Z".to_owned(),
            ..draft()
        };
        let changed = [
            (Some(rereviewed), "REVIEW_CHANGED"),
            (Some(replaced), "DRAFT_REPLACED"),
            (None, "DRAFT_REPLACED"),
        ];
        for (at, code) in changed {
            assert_not_made(&publish(&answering(at, published()), approved(), due()).await, code);
        }
        // The authority, then the approval, end while the publish waits for the draft.
        let ending = |open: Rc<Cell<bool>>| {
            async move |call: CoordinatorExecution| {
                open.set(false);
                ask(call.draft_instance.as_ref(), Some(&draft()))?;
                Ok(published())
            }
        };
        let allowed = Rc::new(Cell::new(true));
        let asked = allowed.clone();
        let revoked = gateway(ending(allowed), move || asked.get());
        assert_not_made(&publish(&revoked, approved(), due()).await, "AUTH_FORBIDDEN");
        let still_due = Rc::new(Cell::new(true));
        let lapsing = gateway(ending(still_due.clone()), || true);
        let due: Rc<dyn Fn() -> bool> = Rc::new(move || still_due.get());
        assert_not_made(&publish(&lapsing, approved(), due).await, "lapsed");
    });
}

#[test]
fn proposes_only_through_a_covered_review_that_matches_the_agents_token() {
    local(async {
        let _on = coordinator_on();
        let laptop = laptop();
        let scope = CoordinatorCallScope {
            draft_grant: Rc::new(|workflow| {
                (workflow == "gated").then(|| CoordinatorDraftGrant {
                    action_id: "act_1".to_owned(),
                    workflow_id: "gated".to_owned(),
                    created_at: CREATED.to_owned(),
                })
            }),
            ..CoordinatorCallScope::new("cth_1")
        };
        let methods = Rc::new(RefCell::new(Vec::new()));
        let made = methods.clone();
        let reviewing = async move |call: CoordinatorExecution| {
            made.borrow_mut().push(call.method);
            ask(call.draft_instance.as_ref(), Some(&draft()))?;
            Ok(review())
        };
        let asking = gateway(reviewing, || true);
        let proposed = gated(asking.call(&laptop, PUBLISH, &call(), Some(&scope), None).await);
        assert_eq!(
            (&*proposed.tool, proposed.effect),
            (PUBLISH, CoordinatorActionEffect::Mutate)
        );
        assert_eq!(proposed.args.map(Json::Object), Some(approved()));
        // Only the review was made: publishing waits for the person.
        assert_eq!(*methods.borrow(), ["workflowDrafts.review"]);
        // The agent cannot supply the review itself.
        let supplied = asking.call(&laptop, PUBLISH, &approved(), Some(&scope), None).await;
        assert_eq!(came_to(&supplied), ("error", Some("PROTOCOL_MESSAGE")));
        // Another token, or no approval in this thread: refused.
        let old = with(call(), json!({ "reviewToken": "old" }));
        let old = asking.call(&laptop, PUBLISH, &old, Some(&scope), None).await;
        assert_eq!(came_to(&old), ("error", Some("CONFIG_STALE")));
        let bare = CoordinatorCallScope::new("cth_1");
        let uncovered = asking.call(&laptop, PUBLISH, &call(), Some(&bare), None).await;
        assert_eq!(came_to(&uncovered), ("denied", Some("AUTH_FORBIDDEN")));

        let reviewed_as = async |over: Json| {
            let gateway = answering(Some(draft()), with(review(), over));
            gateway.call(&laptop, PUBLISH, &call(), Some(&scope), None).await
        };
        // A diff too large for a card is published in the editor instead.
        let huge = reviewed_as(json!({ "text": "x".repeat(70 * 1024) })).await;
        assert_eq!(came_to(&huge), ("denied", Some("PUBLISH_IN_APP")));
        // More new templates than a card draws: published in the editor, never on a partial card.
        let named = |n: usize| {
            with(
                template(),
                json!({ "id": format!("mine/t{n}"), "path": format!("t/{n}.md") }),
            )
        };
        let templates: Vec<Json> = (0..17).map(named).collect();
        let many = reviewed_as(json!({ "writes": with(writes(), json!({ "templates": templates })) })).await;
        assert_eq!(came_to(&many), ("denied", Some("PUBLISH_IN_APP")));
        // A review that does not say what else publish writes is never proposed.
        let mut silent = review();
        silent.as_object_mut().unwrap().remove("writes");
        let silent = answering(Some(draft()), silent);
        let silent = silent.call(&laptop, PUBLISH, &call(), Some(&scope), None).await;
        assert_eq!(came_to(&silent), ("error", Some("PROTOCOL_MESSAGE")));
    });
}
