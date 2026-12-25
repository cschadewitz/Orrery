//! A task that holds a value the parent run protects (#363) goes only as a protected input, only to a worker
//! that has just said it takes one. From packages/cli/test/delegation-883.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::json;
use orrery_contracts::agents::TurnContext;
use orrery_delegation::receipts::{DelegationReceiptOutcome as Outcome, DelegationReceiptState as State};
use orrery_testkit::local;

use crate::member::refusal;
use crate::session_admission::draining;
use crate::worker::{Fault, Parent, Worker, for_turn};

const SECRET: &str = "launch-secret-363-value";

fn protected(parent: &Parent) -> TurnContext {
    TurnContext {
        task: format!("deploy with {SECRET}"),
        sensitive: true,
        protected_values: Some(vec![SECRET.to_owned()]),
        ..parent.turn("run_1")
    }
}

#[test]
fn sends_a_protected_task_only_as_a_protected_input() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let opened = worker.calls.borrow().len();
        session
            .prompt("ignored".into(), for_turn(protected(&parent)))
            .await
            .unwrap();
        let sent = worker.sent("runs.admit").remove(0);
        assert_eq!(sent["sensitiveVars"], json!(["prompt"]));
        assert_eq!(sent["protectedValues"], json!([SECRET]));
        // Checked and admitted on one connection, with nothing between.
        assert_eq!(worker.by_connection(opened)[0], ["hello", "runs.admit"]);
        // The report comes back as the worker sent it, redacted, checked against what was sent.
        assert_eq!(
            parent.report("run_1").unwrap(),
            "Remote report for: deploy with [REDACTED]\n"
        );
    });
}

#[test]
fn names_the_variable_the_agent_puts_its_prompt_in() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.agent.prompt_var = Some("request".to_owned())
            })
            .await
            .unwrap();
        // The protected values unknown, and the task protected all the same.
        let mut turn = protected(&parent);
        turn.protected_values = None;
        turn.deliverables.clear();
        session.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        let sent = worker.sent("runs.admit").remove(0);
        assert_eq!(sent["vars"], json!({ "request": format!("deploy with {SECRET}") }));
        assert_eq!(
            (&sent["sensitiveVars"], sent.get("protectedValues")),
            (&json!(["request"]), None)
        );
    });
}

#[test]
fn admits_only_on_the_connection_that_was_just_checked() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let opened = worker.calls.borrow().len();
        // The connection breaks right after the check.
        worker.next("hello", Fault::BreakAfter);
        session
            .prompt("ignored".into(), for_turn(protected(&parent)))
            .await
            .unwrap();
        let connections = worker.by_connection(opened);
        let admitting: Vec<_> = connections
            .iter()
            .filter(|methods| methods.iter().any(|method| method == "runs.admit"))
            .collect();
        // Every connection that carried the admission carried the check first, and nothing between.
        assert_eq!(admitting.len(), 2, "{connections:?}");
        assert!(
            admitting.iter().all(|methods| methods[..2] == ["hello", "runs.admit"]),
            "{connections:?}"
        );
        worker.only_run();
    });
}

#[test]
fn sends_nothing_to_a_worker_that_does_not_show_it_can_protect_the_task() {
    local(async {
        for (field, told_at_open, reason) in [
            // Its hello at open does not list one field: refused before any receipt.
            ("sensitiveVars", true, "protocol"),
            // It listed both then, and not when asked again right before the admission.
            ("protectedValues", false, "protocol"),
            // It no longer names its workspace: no identity is not a match.
            ("identity", false, "scope-changed"),
        ] {
            let (worker, parent) = (Worker::start(), Parent::new());
            let lose = || match field {
                "identity" => drop(worker.hello.borrow_mut().as_object_mut().unwrap().remove(field)),
                field => worker.no_longer_takes(field),
            };
            if told_at_open {
                lose();
            }
            let session = parent.open(&worker, "remote-task").await;
            if !told_at_open {
                lose();
            }
            let refused = session.prompt("ignored".into(), for_turn(protected(&parent))).await;
            let (code, refused_for, message) = refusal(refused);
            assert_eq!(
                (code.as_str(), refused_for),
                ("DELEGATION_REFUSED", json!(reason)),
                "{field}"
            );
            assert!(!message.contains(SECRET));
            assert!(worker.sent("runs.admit").is_empty(), "{field}");
            let state = parent.receipt("run_1").map(|receipt| receipt.state);
            assert_eq!(state, (!told_at_open).then_some(State::Submitting), "{field}");
        }
    });
}

#[test]
fn decides_a_pool_members_drain_after_the_check() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let (drains, asked): (Rc<Cell<bool>>, Rc<Cell<usize>>) = Default::default();
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.require_workflow = true;
                options.before_admit = Some(draining(&drains, &asked));
            })
            .await
            .unwrap();
        let opened = worker.calls.borrow().len();
        // The drain is recorded while the protected admission's hello is on its way.
        let begins = drains.clone();
        worker.as_it_passes("hello", move || begins.set(true));
        let refused = session.prompt("ignored".into(), for_turn(protected(&parent))).await;
        assert_eq!(refusal(refused).1, json!("member-draining"));
        // Asked once, after the hello, which nothing followed.
        assert_eq!(
            (asked.get(), worker.by_connection(opened)),
            (1, vec![vec!["hello".to_owned()]])
        );
        // Provably unsent, so the reservation was released.
        assert!(parent.receipt("run_1").is_none());

        drains.set(false);
        session
            .prompt("ignored".into(), for_turn(protected(&parent)))
            .await
            .unwrap();
        assert_eq!(asked.get(), 2);
        worker.only_run();
        assert_eq!(parent.receipt("run_1").unwrap().outcome, Some(Outcome::Succeeded));
    });
}
