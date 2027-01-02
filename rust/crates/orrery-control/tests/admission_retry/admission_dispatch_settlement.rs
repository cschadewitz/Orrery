//! From packages/daemon/test/admission-dispatch-settlement.test.ts: the verification of a receipt
//! settles before the daemon shuts down, separately from execution. The daemon's own `close` closes the
//! model; here the model is closed.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{OrreryError, Promise};
use orrery_model::admission_retry::RetryResult;
use orrery_protocol::RuntimeActivityReason;
use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;

use crate::support::{Scene, run_of};

#[test]
fn shutdown_settles_an_active_background_receipt_read_before_returning() {
    local(async {
        for rejects in [false, true] {
            let f = Scene::on_disk().await;
            let receipt = f.admit().await;
            run_of(&receipt);
            let (entered, finish) = f.claims.hold(rejects);
            entered.await;
            let closing = f.model.close();
            settle().await;
            assert!(!closing.is_settled());
            assert!(!f.claims.settled.get());
            finish();
            closing.await;
            assert!(f.claims.settled.get());
            assert_eq!(*f.executed.borrow(), Vec::<String>::new());
            let why: Vec<_> = f.failed.borrow().iter().map(|(_, message)| message.clone()).collect();
            let expected: &[&str] = if rejects {
                &["original verification failure"]
            } else {
                &[]
            };
            assert_eq!(why, expected);
            let replay = f.admit_undriven().await;
            let RetryResult::Resolved {
                operation_id, result, ..
            } = receipt
            else {
                unreachable!()
            };
            let replayed = RetryResult::Resolved {
                operation_id,
                replayed: true,
                result,
            };
            assert_eq!(replay, replayed);
            assert_eq!(f.runs().await, 1);
            assert!(f.model.close().is_settled());
        }
    });
}

#[test]
fn fences_verification_that_is_still_queued_without_attaching_an_admitted_run() {
    local(async {
        let f = Scene::on_disk().await;
        run_of(&f.admit().await);
        let reads = f.claims.reads.get();
        f.model.close().await;
        f.idle().await;
        assert_eq!(f.claims.reads.get(), reads);
        assert_eq!(*f.executed.borrow(), Vec::<String>::new());
        assert_eq!(*f.failed.borrow(), []);
        // Nothing is attached any more, and the admission is still answered.
        run_of(&f.admit().await);
        f.idle().await;
        assert_eq!(*f.executed.borrow(), Vec::<String>::new());
        assert_eq!(f.effects.get(), 0);
    });
}

#[test]
fn shutdown_does_not_await_or_cancel_separately_started_workflow_execution() {
    local(async {
        let (entered, enter) = Promise::with_resolver();
        let (finish, release) = Promise::<()>::with_resolver();
        let enter = Rc::new(Cell::new(Some(enter)));
        let f = Scene::executing(move |_| {
            let (enter, finish) = (enter.clone(), finish.clone());
            Box::pin(async move {
                enter.take().unwrap().resolve(());
                finish.await;
                Err(OrreryError::plain("original execution failure"))
            })
        })
        .await;
        f.admit().await;
        entered.await;
        f.model.close().await;
        assert_eq!(f.executed.borrow().len(), 1);
        assert_eq!(*f.failed.borrow(), []);
        assert_eq!(f.activity.snapshot().active, [RuntimeActivityReason::Execution]);
        release.resolve(());
        f.idle().await;
        let run_id = f.executed.borrow()[0].clone();
        assert_eq!(*f.failed.borrow(), [(run_id, "original execution failure".to_owned())]);
        assert!(f.activity.snapshot().active.is_empty());
    });
}
