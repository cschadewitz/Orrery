//! What a watch reads of a run on a linked daemon (#1900):
//! packages/daemon/test/coordinator-linked-watches-1900.test.ts, "the gateway's linked watch reads".

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Json, OrreryError, Result, json};
use orrery_coordinator::gateway::{
    ActionApproval, CoordinatorApprovals, CoordinatorCallScope, CoordinatorDaemonGrant, CoordinatorGateway,
    CoordinatorGatewayOptions, CoordinatorLinkedRoutes, GatewayOutcome, LinkedEvents, LinkedWatchAsk, LinkedWatchEnd,
    LinkedWatchRead, LinkedWatchStart, ReadApproval,
};
use orrery_coordinator::linked_daemons::{LinkedDaemonProblem, LinkedSessionFailure};
use orrery_coordinator::watches::{LinkedWatchEvent, watch_tool_views};
use orrery_js::json::to_value;
use orrery_model::MutationActor;
use orrery_protocol::OPERATOR_TOOLS;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::remote_on;
use crate::stand::{Stand, approved_scope, moved, there};
use crate::support::{actor, invoke};

const RELAY: &str = "app-0123456789ab";
const EVENTS: &str = "operator.page";
const READ_AT: &str = "2026-12-11T00:00:00.000Z";

fn owner() -> MutationActor {
    actor("laptop", "cred")
}

/// The gateway of a daemon that runs watches, whose owner's grant is `grant`, over these links.
fn gateway(linked: Rc<dyn CoordinatorLinkedRoutes>, grant: Rc<Cell<&'static str>>) -> CoordinatorGateway {
    let mut options = CoordinatorGatewayOptions::new(invoke(async |_| -> Result<Json> {
        Err(OrreryError::plain("a linked watch reads nothing here"))
    }));
    options.current = Some(Rc::new(|_, _, _| true));
    options.approvals = Some(Rc::new(|| {
        Some(CoordinatorApprovals {
            read: ReadApproval::Allow,
            mutate: Some(ActionApproval::Ask),
            ..CoordinatorApprovals::default()
        })
    }));
    options.may_act = Some(Rc::new(|_, _| true));
    options.execute = Some(Rc::new(|_| {
        Box::pin(async { Err(OrreryError::plain("nothing here is executed")) })
    }));
    options.owner_in_force = Some(Rc::new(|_| true));
    options.watches = Some(Rc::new(|| true));
    options.grant_key = Some(Rc::new(move |_| Some(grant.get().to_owned())));
    options.linked = Some(linked);
    CoordinatorGateway::new(options)
}

/// `ids`, each linked by `laptop`, whose run has started and has one step.
fn stand(ids: &[&str], change: impl FnOnce(&mut Stand)) -> (CoordinatorGateway, Rc<Stand>) {
    let mut stand = Stand::new(&[EVENTS], async |_, _, _| unreachable!("set below"));
    stand.ids = ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>().into();
    stand.name = "Laptop app";
    stand.tools = vec!["get_events"];
    change(&mut stand);
    let target = stand.target.clone();
    stand.answer = crate::stand::answering(async move |_, _, _| {
        Ok(json!({
            "target": target,
            "items": [
                { "id": "e1", "kind": "run.started", "runId": "run-x", "seq": 1 },
                { "id": "e2", "kind": "step.started", "runId": "run-x", "seq": 2, "stepRunId": "s-1" },
            ],
            "asOf": READ_AT,
            "revision": "r1",
            "truncated": false,
            "restartRequired": false,
        }))
    });
    let stand = Rc::new(stand);
    (gateway(stand.clone(), Rc::new(Cell::new("grant-1"))), stand)
}

fn approved(daemon: &str) -> CoordinatorDaemonGrant {
    CoordinatorDaemonGrant {
        action_id: "act_1".to_owned(),
        daemon: daemon.to_owned(),
        target: there(),
    }
}

/// `laptop`'s read of `run-x` on `daemon`, which the thread approved, after `after`.
fn ask(daemon: &str, after: i64) -> LinkedWatchAsk {
    LinkedWatchAsk {
        actor: owner(),
        owner: "laptop".to_owned(),
        daemon: daemon.to_owned(),
        run_id: "run-x".to_owned(),
        after,
        approved: Some(approved(daemon)),
        approval: None,
    }
}

/// Why the watch ended, and the code.
#[track_caller]
fn ended(read: LinkedWatchRead) -> (LinkedWatchEnd, String) {
    match read {
        LinkedWatchRead::Ended { reason, code, .. } => (reason, code),
        other => panic!("{other:?}"),
    }
}

fn event(seq: i64, kind: &str, step_run_id: Option<&str>) -> LinkedWatchEvent {
    LinkedWatchEvent {
        seq,
        r#type: kind.to_owned(),
        step_run_id: step_run_id.map(str::to_owned),
    }
}

fn events(events: Vec<LinkedWatchEvent>, last_seq: i64) -> LinkedEvents {
    LinkedEvents {
        target: there(),
        events,
        last_seq,
        grant: "grant-1".to_owned(),
    }
}

#[test]
fn reads_an_app_relays_run_like_a_dialled_links_and_ends_with_the_relay() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(&[RELAY], |_| {});
        let read = gateway.linked_watch_read(ask(RELAY, 1)).await;
        let new = vec![event(2, "step.started", Some("s-1"))];
        assert_eq!(read, LinkedWatchRead::Ok(events(new, 2)));
        let refusal = || gateway.linked_watch_refusal(&owner(), RELAY, "laptop", Some("grant-1"));
        assert_eq!(refusal(), None);
        // The app closed: the relay is offered no longer.
        linked.ids.borrow_mut().clear();
        let read = gateway.linked_watch_read(ask(RELAY, 2)).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::RelayEnded);
        assert_eq!(refusal(), Some(LinkedWatchEnd::RelayEnded));
        assert_eq!(linked.sessions.borrow().len(), 1);
    });
}

#[test]
fn refuses_another_principals_link_and_a_changed_grant_before_any_session() {
    local(async {
        let _on = remote_on();
        let (gateway, linked) = stand(&["box"], |_| {});
        let intruders = LinkedWatchAsk {
            actor: actor("intruder", "c2"),
            owner: "intruder".to_owned(),
            ..ask("box", -1)
        };
        let read = gateway.linked_watch_read(intruders).await;
        assert_eq!(ended(read), (LinkedWatchEnd::Authority, "LINK_NOT_OWNED".to_owned()));
        assert_eq!(
            gateway.linked_watch_refusal(&owner(), "box", "laptop", Some("grant-0")),
            Some(LinkedWatchEnd::Authority)
        );
        let unapproved = LinkedWatchAsk {
            approved: None,
            ..ask("box", -1)
        };
        let read = gateway.linked_watch_read(unapproved).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::LinkChanged);
        assert!(linked.sessions.borrow().is_empty());
    });
}

#[test]
fn ends_on_a_changed_store_and_waits_on_an_unreachable_daemon() {
    local(async {
        let _on = remote_on();
        let (gateway, now) = stand(&["box"], |stand| stand.target = moved(&there()));
        let read = gateway.linked_watch_read(ask("box", -1)).await;
        assert_eq!(ended(read), (LinkedWatchEnd::LinkChanged, "TARGET_CHANGED".to_owned()));
        // Setting a watch in a person's turn asks for the daemon again as it is now (#2255); a turn a watch
        // started asks for nothing.
        let asked = json!({ "daemon": "box", "runId": "run-x", "until": ["finished"] });
        let set = async |scope: &CoordinatorCallScope| {
            let asked = asked.as_object().unwrap();
            gateway.linked_watch_start(&owner(), "box", "run-x", asked, scope).await
        };
        let scope = approved_scope(&there(), "laptop");
        let LinkedWatchStart::Gated(card) = set(&scope).await else {
            panic!("a first use");
        };
        assert_eq!((&*card.tool, card.daemon.as_deref()), ("watch_run", Some("box")));
        let mut stored = asked.clone();
        stored["firstUse"] = json!({ "target": now.target, "replaces": there() });
        assert_eq!(card.args.map(Json::Object), Some(stored));
        let watching = CoordinatorCallScope {
            watch_turn: true,
            ..scope
        };
        assert!(matches!(set(&watching).await, LinkedWatchStart::Refused(_)));
        let failing = |reason, message: &str, last_heard_at: Option<&str>| {
            let failure = LinkedSessionFailure {
                reason,
                message: message.to_owned(),
                sent: false,
                last_heard_at: last_heard_at.map(str::to_owned),
            };
            stand(&["box"], |stand| stand.fail = Some(failure)).0
        };
        // With when it was last heard.
        let away = failing(
            LinkedDaemonProblem::Unreachable,
            "lost",
            Some("2026-12-10T23:59:00.000Z"),
        );
        assert_eq!(
            away.linked_watch_read(ask("box", -1)).await,
            LinkedWatchRead::Unreachable {
                code: "LINKED_DAEMON_UNREACHABLE".to_owned(),
                last_heard_at: Some("2026-12-10T23:59:00.000Z".to_owned()),
            }
        );
        // A refusal on the connection (its credential revoked there, say) is the link changing, not a pause.
        let refused = failing(LinkedDaemonProblem::Refused, "no", None);
        let read = refused.linked_watch_read(ask("box", -1)).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::LinkChanged);
    });
}

/// What the pages of a run's log are read under, and how many were.
#[derive(Default)]
struct Pages {
    /// Every page asked for.
    asked: Cell<usize>,
    /// Those that reached the wire.
    sent: Cell<usize>,
    grant: Rc<Cell<&'static str>>,
    links: RefCell<Option<Rc<Stand>>>,
}

impl Pages {
    fn counts(&self) -> (usize, usize) {
        (self.asked.get(), self.sent.get())
    }

    /// The link is `principal`'s from now on.
    fn enrolled_by(&self, principal: &str) {
        let links = self.links.borrow();
        *links.as_ref().unwrap().enrolled_by.borrow_mut() = Some(principal.to_owned());
    }
}

/// A linked daemon whose n-th page (from 0), asked with a cursor, is `page`. `held` is awaited inside
/// the session's call before the gateway's last check, as the real session awaits its binding check.
fn pager(
    page: impl Fn(&Pages, usize, Option<&str>) -> Json + 'static,
    held: impl AsyncFn(&Pages, usize) + 'static,
) -> (CoordinatorGateway, Rc<Pages>) {
    let pages = Rc::new(Pages::default());
    pages.grant.set("grant-1");
    let answered = pages.clone();
    let mut stand = Stand::new(&[EVENTS], async move |_, params: Json, before_send| {
        let n = answered.asked.get();
        answered.asked.set(n + 1);
        held(&answered, n).await;
        if let Some(before_send) = before_send {
            before_send()?;
        }
        let n = answered.sent.get();
        answered.sent.set(n + 1);
        let mut answer = crate::stand::page(&there());
        let Json::Object(fields) = page(&answered, n, params["cursor"].as_str()) else {
            panic!("a page");
        };
        answer.as_object_mut().unwrap().extend(fields);
        Ok(answer)
    });
    stand.tools = vec!["get_events"];
    let stand = Rc::new(stand);
    *pages.links.borrow_mut() = Some(stand.clone());
    (gateway(stand, pages.grant.clone()), pages)
}

fn row(seq: i64) -> Json {
    json!({ "id": format!("e{seq}"), "kind": "step.started", "runId": "run-x", "seq": seq })
}

fn two_pages(n: usize) -> Json {
    if n == 0 {
        json!({ "items": [row(1)], "nextCursor": "c1", "truncated": true })
    } else {
        json!({ "items": [row(2)] })
    }
}

#[test]
fn asks_the_owners_grant_the_links_ownership_and_the_threads_approval_before_each_page() {
    local(async {
        let _on = remote_on();
        let straight = async |_: &Pages, _: usize| {};
        // Unchanged throughout: both pages are read.
        let (gateway, kept) = pager(|_, n, _| two_pages(n), straight);
        let read = gateway.linked_watch_read(ask("box", -1)).await;
        assert!(
            matches!(&read, LinkedWatchRead::Ok(read) if read.last_seq == 2),
            "{read:?}"
        );
        assert_eq!(kept.counts(), (2, 2));

        // The owner's grant changes after the first page: the second is never sent, on a connection that
        // still answers.
        let changed = |pages: &Pages, n, _: Option<&str>| {
            if n == 0 {
                pages.grant.set("grant-2");
            }
            two_pages(n)
        };
        let (gateway, regranted) = pager(changed, straight);
        let read = gateway.linked_watch_read(ask("box", -1)).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::Authority);
        assert_eq!(regranted.counts(), (1, 1));

        // The link becomes another person's after the first page.
        let taken = |pages: &Pages, n, _: Option<&str>| {
            if n == 0 {
                pages.enrolled_by("intruder");
            }
            two_pages(n)
        };
        let (gateway, taken) = pager(taken, straight);
        let read = gateway.linked_watch_read(ask("box", -1)).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::Authority);
        assert_eq!(taken.sent.get(), 1);

        // The thread's approval is withdrawn after the first page (the poll was dropped: its watch ended).
        let approval = Rc::new(RefCell::new(Some(approved("box"))));
        let withdrawing = approval.clone();
        let withdrawn = move |_: &Pages, n, _: Option<&str>| {
            if n == 0 {
                withdrawing.take();
            }
            two_pages(n)
        };
        let (gateway, withdrawn) = pager(withdrawn, straight);
        let read = gateway
            .linked_watch_read(LinkedWatchAsk {
                approval: Some(Rc::new(move || approval.borrow().clone())),
                ..ask("box", -1)
            })
            .await;
        assert_eq!(ended(read), (LinkedWatchEnd::LinkChanged, "NOT_APPROVED".to_owned()));
        assert_eq!(withdrawn.sent.get(), 1);
    });
}

#[test]
fn withholds_a_page_whose_owner_lost_the_grant_while_the_session_checked_its_binding() {
    local(async {
        let _on = remote_on();
        // The second page's binding check is awaited; the owner's grant changes meanwhile.
        let held = async |pages: &Pages, n: usize| {
            if n == 1 {
                tokio::time::sleep(Duration::from_millis(1)).await;
                pages.grant.set("grant-2");
            }
        };
        let (gateway, revoked) = pager(|_, _, _| two_pages(0), held);
        let read = gateway.linked_watch_read(ask("box", -1)).await;
        assert_eq!(ended(read).0, LinkedWatchEnd::Authority);
        // The second page was asked for, but never reached the wire.
        assert_eq!(revoked.counts(), (2, 1));
    });
}

#[test]
fn a_read_the_log_kept_moving_under_is_incomplete_and_goes_on_from_what_it_read() {
    local(async {
        let _on = remote_on();
        let churn = Rc::new(Cell::new(true));
        let moving = churn.clone();
        let pages = move |_: &Pages, n, cursor: Option<&str>| {
            if n == 0 {
                return json!({ "items": [row(1), row(2)], "nextCursor": "c1", "truncated": true });
            }
            if moving.get() {
                return json!({ "restartRequired": true });
            }
            // Read again from the start: what was read before is skipped by sequence number.
            if cursor.is_none() {
                return json!({ "items": [row(1), row(2)], "nextCursor": "c2", "truncated": true });
            }
            let mut last = row(3);
            last["kind"] = json!("run.completed");
            json!({ "items": [last] })
        };
        let (gateway, moving) = pager(pages, async |_, _| {});
        let first = gateway.linked_watch_read(ask("box", -1)).await;
        let both = vec![event(1, "step.started", None), event(2, "step.started", None)];
        assert_eq!(
            first,
            LinkedWatchRead::Incomplete {
                code: "RETRY_CONFLICT".to_owned(),
                read: events(both, 2),
            }
        );
        // The first page, then the restart budget (three), then one more restart: stop.
        assert_eq!(moving.sent.get(), 1 + 3 + 1);
        // Again from the cursor it kept, still moving: nothing new, and the cursor stays.
        let again = gateway.linked_watch_read(ask("box", 2)).await;
        assert_eq!(
            again,
            LinkedWatchRead::Incomplete {
                code: "RETRY_CONFLICT".to_owned(),
                read: events(Vec::new(), 2),
            }
        );
        // Once the log holds still the read completes from the cursor kept.
        churn.set(false);
        let whole = gateway.linked_watch_read(ask("box", 2)).await;
        let new = vec![event(3, "run.completed", None)];
        assert_eq!(whole, LinkedWatchRead::Ok(events(new, 3)));
    });
}

#[test]
fn sets_no_watch_from_an_incomplete_first_read() {
    local(async {
        let _on = remote_on();
        let pages = |_: &Pages, n, _: Option<&str>| {
            if n == 0 {
                two_pages(0)
            } else {
                json!({ "restartRequired": true })
            }
        };
        let (gateway, _) = pager(pages, async |_, _| {});
        let scope = CoordinatorCallScope {
            owner: Some("laptop".to_owned()),
            daemon_grant: Some(Rc::new(|_| Some(approved("box")))),
            ..CoordinatorCallScope::new("thr_1")
        };
        let asked = json!({ "daemon": "box", "runId": "run-x", "until": ["finished"] });
        let started = gateway
            .linked_watch_start(&owner(), "box", "run-x", asked.as_object().unwrap(), &scope)
            .await;
        let LinkedWatchStart::Refused(answer) = started else {
            panic!("{started:?}");
        };
        assert_eq!(answer.outcome, GatewayOutcome::Error);
        assert_eq!(answer.code.as_deref(), Some("RETRY_CONFLICT"));
        assert!(answer.message.unwrap().contains("no watch was set"));
    });
}

#[test]
fn offers_watch_run_a_daemon_only_with_linked_daemons_and_keeps_it_off_the_public_tools() {
    let takes_a_daemon = |routed| {
        let tools = watch_tool_views(routed);
        let watch = tools.iter().find(|tool| tool.name == "watch_run").unwrap();
        to_value(&watch.input_schema).to_string().contains("\"daemon\"")
    };
    assert!(takes_a_daemon(true));
    assert!(!takes_a_daemon(false));
    for tool in OPERATOR_TOOLS.iter() {
        assert!(!["watch_run", "notify_user"].contains(&tool.name));
    }
}
