//! Actual authenticated maintenance drains over production stores and models; no install or native proof.
//! From packages/daemon/test/runtime-drain.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use orrery_base::{AbortController, Json, OrreryError, Promise, json};
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::DirectAdmissionCommand;
use orrery_model::{RunStatus, SubmissionCommand};
use orrery_protocol::{
    RUNTIME_DRAIN_RESULT_SCHEMA, RUNTIME_MAINTENANCE_RESULT_SCHEMA, RuntimeActivityReason as Reason,
};
use orrery_run::live_input::{LiveAnswer, LiveAnswered, LiveExecution as _, LiveInputState};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_sys::crypto::random_uuid;
use orrery_sys::fs::faults;
use orrery_testkit::settle;
use tokio_tungstenite::tungstenite::Message;

use super::runtime_fixture::{Fixture, Options, runtime_fixture};
use super::runtime_work::{
    Admitting, Callback, admitting, answering, ask, assert_closed, assert_ok, assert_outcome, assert_refused, start,
};
use super::support::{Client, request, run};
use super::watched_stores::Held;

async fn fixture() -> Rc<Fixture> {
    Rc::new(runtime_fixture(Options::default()).await)
}

async fn gated() -> Rc<Fixture> {
    let options = Options {
        gated: true,
        ..Options::default()
    };
    Rc::new(runtime_fixture(options).await)
}

fn change(f: &Fixture, action: &str, token: &str) -> Json {
    json!({ "action": action, "token": token, "target": f.target })
}

impl Fixture {
    async fn drain(&self) -> Json {
        self.call("maintenance.runtime", change(self, "drain", "update-owner"))
            .await
    }

    async fn defer_for(&self, token: &str) -> Json {
        self.call("maintenance.runtime", change(self, "defer", token)).await
    }

    async fn defer(&self) -> Json {
        self.defer_for("update-owner").await
    }
}

/// A drain that is asked for while the test goes on.
fn draining(f: &Rc<Fixture>) -> Promise<Json> {
    let f = f.clone();
    Promise::spawn(async move { f.drain().await })
}

/// That a drain answered `outcome`, with exactly this work left.
#[track_caller]
fn assert_drain(response: &Json, outcome: &str, active: Json, unfinished: Json, truncated: bool) {
    assert_outcome(response, outcome);
    let result = &response["result"];
    assert_eq!(result["active"], active, "{response:?}");
    assert_eq!(result["unfinished"], unfinished, "{response:?}");
    assert_eq!(result["truncated"], json!(truncated), "{response:?}");
}

/// Holds every list of the runs until the test lets it finish, and counts them.
fn hold_lists(f: &Fixture) -> (Held, Rc<Cell<usize>>) {
    let (held, listed) = (Held::default(), Rc::new(Cell::new(0)));
    let (own, count) = (held.clone(), listed.clone());
    f.hooks.stores.list_runs.set(move || {
        count.set(count.get() + 1);
        let own = own.clone();
        async move {
            own.entered.release();
            own.finish.passed().await;
            Ok(())
        }
    });
    (held, listed)
}

#[test]
fn seals_a_no_work_drain_retains_exact_ownership_on_repetition_and_exposes_existing_idle_proof() {
    run(async {
        let f = fixture().await;
        let sealed = f.drain().await;
        assert_drain(&sealed, "held", json!([]), json!([]), false);
        let result = &sealed["result"];
        assert_eq!(result["proof"], json!("runtime-drain-v1"));
        assert!(RUNTIME_DRAIN_RESULT_SCHEMA.accepts(result));
        assert!(!RUNTIME_MAINTENANCE_RESULT_SCHEMA.accepts(result));
        assert_outcome(&f.drain().await, "held");
        let idle = f.prepare().await;
        assert_outcome(&idle, "held");
        assert_eq!(idle["result"]["proof"], json!("runtime-v1"));
        assert_refused(&f.defer().await);
        assert_refused(&start(&f).await);
        assert_closed(f.runtime.activity().enter(Reason::Callback, false).map(drop));
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn reports_active_work_refuses_new_roots_and_permits_owner_defer_without_touching_that_work() {
    run(async {
        let f = fixture().await;
        let activity = f.runtime.activity();
        let working = activity.enter(Reason::Execution, false).unwrap();
        for _ in 0..2 {
            assert_drain(&f.drain().await, "draining", json!(["execution"]), json!([]), false);
        }
        let roots = [
            ("runs.start", json!({ "workflowId": "flow" })),
            ("runs.admit", json!({ "workflowId": "flow", "idempotencyKey": "new" })),
            ("requests.submit", json!({ "title": "new", "body": "body" })),
        ];
        for (method, params) in roots {
            let refused = f.call(method, params).await;
            assert_refused(&refused);
            let message = json!("Update admission is closed; retry later");
            assert_eq!(refused["error"]["message"], message, "{method}");
        }
        assert_closed(activity.enter(Reason::Dispatch, true).map(drop));
        assert_ok(&f.call("runs.list", json!({})).await);
        assert_refused(&f.prepare().await);
        assert_refused(&f.resume().await);
        assert_refused(&f.defer_for("foreign").await);
        assert_drain(&f.defer().await, "released", json!(["execution"]), json!([]), false);
        assert_eq!(f.active(), [Reason::Execution]);
        drop(working);
        assert_ok(&start(&f).await);
        f.close().await;
    });
}

#[test]
fn keeps_durable_parked_gates_unfinished_while_allowing_their_authenticated_answer_and_continuation() {
    run(async {
        let f = gated().await;
        let started = start(&f).await;
        assert_ok(&started);
        let run_id = started["result"]["runId"].as_str().unwrap();
        let status = async || f.engine.get_state(run_id).await.unwrap().run.status;
        assert_eq!(status().await, RunStatus::Paused);
        assert!(f.active().is_empty());
        let parked = json!([{ "status": "paused", "count": 1 }]);
        assert_drain(&f.drain().await, "draining", json!([]), parked, false);
        let inputs = f.engine.pending_inputs(Some(run_id), None).await.unwrap();
        let answer = json!({ "runId": run_id, "requestId": inputs[0].id, "optionId": "finish" });
        assert_ok(&f.call("inputs.answer", answer).await);
        assert_eq!(status().await, RunStatus::Completed);
        assert_drain(&f.drain().await, "held", json!([]), json!([]), false);
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn rejects_wrong_targets_and_unauthorized_owners_before_closing_new_work_admission() {
    run(async {
        let f = fixture().await;
        let mut wrong = change(&f, "drain", "owner");
        wrong["target"]["instanceId"] = json!(random_uuid());
        assert_refused(&f.call("maintenance.runtime", wrong).await);
        let drain = change(&f, "drain", "owner");
        let viewed = f.call_as(&f.viewer.token, "maintenance.runtime", drain).await;
        assert_refused(&viewed);
        assert_eq!(viewed["error"]["code"], json!("AUTH_FORBIDDEN"));
        assert_ok(&start(&f).await);
        f.close().await;
    });
}

#[test]
fn does_not_seal_from_an_inventory_made_stale_by_completed_intervening_activity() {
    run(async {
        let f = fixture().await;
        let (listing, _) = hold_lists(&f);
        let drained = draining(&f);
        listing.entered.passed().await;
        drop(f.runtime.activity().enter(Reason::Continuation, false).unwrap());
        listing.finish.release();
        assert_drain(&drained.await, "draining", json!(["unavailable"]), json!([]), false);
        assert_outcome(&f.drain().await, "held");
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn deduplicates_repeated_pending_observations_and_refuses_a_late_result_after_defer() {
    run(async {
        let f = fixture().await;
        let (listing, listed) = hold_lists(&f);
        let first = draining(&f);
        listing.entered.passed().await;
        // The second drain and then another request, over one connection: once that one is answered, the
        // drain before it waits too.
        let mut client = Client::open_as(&f.daemon, &f.owner.token).await;
        let second = request("second", "maintenance.runtime", change(&f, "drain", "update-owner"));
        client.send(Message::text(orrery_js::json::stringify(&second))).await;
        assert_refused(&client.call("runs.get", json!({ "runId": "run_none" })).await);
        assert_eq!(listed.get(), 1);
        assert_outcome(&f.defer().await, "released");
        listing.finish.release();
        assert_refused(&first.await);
        let second = client.response().await;
        assert_eq!(second["id"], json!("second"));
        assert_refused(&second);
        assert_ok(&start(&f).await);
        f.close().await;
    });
}

#[test]
fn retains_draining_admission_on_inventory_failure_or_an_oversized_history() {
    run(async {
        let f = fixture().await;
        let unavailable = async || Err(OrreryError::plain("store unavailable"));
        f.hooks.stores.list_runs.once(unavailable);
        assert_drain(&f.drain().await, "draining", json!(["unavailable"]), json!([]), true);
        assert_refused(&start(&f).await);
        let runs = format!("{}/runs", f.app.store_dir);
        std::fs::create_dir_all(&runs).unwrap();
        for index in 0..4097 {
            std::fs::write(format!("{runs}/run-{index}.jsonl"), "").unwrap();
        }
        assert_drain(&f.drain().await, "draining", json!(["unavailable"]), json!([]), true);
        assert_outcome(&f.defer().await, "released");
        f.close().await;
    });
}

#[test]
fn bounds_stuck_inventory_reads_allows_defer_and_never_seals_from_a_late_completion() {
    run(async {
        let f = fixture().await;
        let (listing, listed) = hold_lists(&f);
        // The reading stays stuck, so the one-second bound is what ends each drain.
        for _ in 0..2 {
            let asked = Instant::now();
            let drained = f.drain().await;
            assert!(asked.elapsed() >= Duration::from_secs(1), "{:?}", asked.elapsed());
            assert_drain(&drained, "draining", json!(["unavailable"]), json!([]), true);
        }
        assert_eq!(listed.get(), 1);
        assert_outcome(&f.defer().await, "released");
        listing.finish.release();
        settle().await;
        assert_ok(&start(&f).await);
        f.close().await;
    });
}

#[test]
fn lets_a_root_admitted_before_drain_finish_through_its_later_creation_and_execution_awaits() {
    run(async {
        let f = fixture().await;
        // The first thing an admission reads is the configuration that it pins.
        let admitting = f.hooks.stores.generation.hold();
        let started = Promise::spawn({
            let f = f.clone();
            async move { start(&f).await }
        });
        admitting.entered.passed().await;
        assert!(f.engine.list_runs().await.unwrap().is_empty());
        let drained = f.drain().await;
        assert_outcome(&drained, "draining");
        let active = drained["result"]["active"].as_array().unwrap();
        for reason in ["dispatch", "rpc"] {
            assert!(active.contains(&json!(reason)), "{drained:?}");
        }
        assert_refused(&start(&f).await);
        admitting.finish.release();
        let started = started.await;
        assert_ok(&started);
        assert_eq!(started["result"]["run"]["status"], json!("succeeded"));
        assert_outcome(&f.drain().await, "held");
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn guards_direct_model_admission_entry_before_any_underlying_service_read_or_write() {
    run(async {
        let f = fixture().await;
        let working = f.runtime.activity().enter(Reason::Execution, false).unwrap();
        assert_outcome(&f.drain().await, "draining");
        let authority: Rc<Admitting> = Rc::new(admitting(&f));
        let command = DirectAdmissionCommand {
            workflow_id: "flow".to_owned(),
            ..DirectAdmissionCommand::default()
        };
        let submitted = SubmissionCommand::new("new".to_owned(), "body".to_owned());
        // Both services work on the store's files.
        let touched = Arc::new(AtomicUsize::new(0));
        let (count, store_dir) = (touched.clone(), f.app.store_dir.clone());
        let watched = faults::on(move |call| {
            if call.path.starts_with(&store_dir) {
                count.fetch_add(1, Ordering::Relaxed);
            }
            None
        });
        let retry = RetryOptions::default;
        assert_closed(f.admissions.admit_retry(&command, retry(), authority.clone()).await);
        assert_closed(f.requests.submit(submitted.clone(), authority.clone(), None).await);
        assert_closed(f.requests.submit_retry(submitted, authority.clone(), retry()).await);
        assert_eq!(touched.load(Ordering::Relaxed), 0);
        assert_outcome(&f.defer().await, "released");
        drop(working);
        // The same call that is let in works on them.
        f.admissions.admit_retry(&command, retry(), authority).await.unwrap();
        assert_ne!(touched.load(Ordering::Relaxed), 0);
        drop(watched);
        f.close().await;
    });
}

#[test]
fn never_relabels_the_old_idle_only_lease_as_proof_that_parked_work_was_inventoried() {
    run(async {
        let f = gated().await;
        assert_ok(&start(&f).await);
        assert_outcome(&f.prepare().await, "held");
        assert_drain(&f.drain().await, "blocked", json!(["unavailable"]), json!([]), false);
        f.resume().await;
        let parked = json!([{ "status": "paused", "count": 1 }]);
        assert_drain(&f.drain().await, "draining", json!([]), parked, false);
        f.defer().await;
        f.close().await;
    });
}

#[test]
fn keeps_a_live_callback_open_during_drain_and_lets_its_existing_authorized_answer_settle_it() {
    run(async {
        let f = fixture().await;
        // The callback's run is the test's own; the daemon's admission and its live questions are the real ones.
        let (turn, callback) = (AbortController::new(), Rc::new(Callback::default()));
        let (target, asked) = ask(&f, "synthetic-live-run", turn.signal(), &callback);
        assert_drain(&f.drain().await, "draining", json!(["callback"]), json!([]), false);
        let port = f.runtime.port().clone();
        assert_eq!(port.inspect(&target), LiveInputState::Pending);
        assert!(callback.emitted.borrow().is_empty());
        let answer = LiveAnswer {
            target,
            option_id: "allow".to_owned(),
            note: None,
            standing: false,
        };
        let authority = answering();
        authority.done.release();
        let answered = port.answer(answer, &authority, None).await.unwrap();
        assert_eq!(answered, LiveAnswered { delivered: true });
        assert_eq!(asked.await.unwrap().as_deref(), Some("allow"));
        assert_eq!(callback.emitted.borrow().len(), 1);
        assert_outcome(&f.drain().await, "held");
        f.resume().await;
        f.close().await;
    });
}

#[test]
fn keeps_an_uncertain_serving_binding_fenced_and_refuses_defer_until_its_proof_is_available() {
    run(async {
        let f = fixture().await;
        let working = f.runtime.activity().enter(Reason::Execution, false).unwrap();
        assert_outcome(&f.drain().await, "draining");
        let bound = &f.engine.runtime_activity;
        let prior = bound.get();
        bound.set(None);
        assert_drain(&f.drain().await, "blocked", json!(["unavailable"]), json!([]), false);
        assert_refused(&f.defer().await);
        assert_refused(&start(&f).await);
        bound.set(prior);
        assert_outcome(&f.defer().await, "released");
        drop(working);
        f.close().await;
    });
}
