//! #331 AC1: fresh real-service process races. AC3: boundary death/lost acknowledgements. No claim
//! about AC2/AC4/AC5, transport retries, startup sweeps or exactly-once execution.
//!
//! The direct cases of packages/engine/test/admission-retry-multiprocess.test.ts; a Request's go
//! through `RequestSubmissionService`.

use std::rc::Rc;

use crate::support::admission::*;
use orrery_base::{Json, json};
use orrery_js::json::to_value;
use orrery_model::OrreryEventType;
use orrery_model::admission_retry::RetryPhase;
use orrery_store::Stores;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

const CHILD: &str = "admission_retry_multiprocess::another_process_admits";

/// How long a lock held by another process is waited for. Generous, because the catalog mutex is held
/// through a fsync'd publication and a loaded runner must not turn a healthy claim into a timeout.
const LOCK_TIMEOUT_MS: i64 = 5_000;

/// The boundary that a completed call is.
fn boundary(call: &Call) -> Option<&'static str> {
    match call {
        Call::WriteClaim(RetryPhase::Bound) => Some("bound"),
        Call::WriteClaim(RetryPhase::Accepted) => Some("receipt"),
        Call::PutGeneration(id) if id.starts_with("direct-material-") => Some("material"),
        Call::PutGeneration(id) if id.starts_with("admission-execution-intent:") => Some("reserved"),
        Call::PutGeneration(id) if id.starts_with("admission-execution-policy:") => Some("policy"),
        Call::PutInputs { run_id, .. } if run_id.starts_with("run_") => Some("inputs"),
        Call::StartRun => Some("created"),
        Call::OnRunAdmitted => Some("owner"),
        _ => None,
    }
}

/// The other process: the real admission over the test's stores. It tells what it reached, and stops
/// at `stopAt` until it is released, or killed before its caller sees the acknowledgement.
#[test]
fn another_process_admits() {
    let Some((part, parent)) = part() else { return };
    local(async {
        let dir = text(&part, "/dir").to_owned();
        let stop_at = text(&part, "/stopAt").to_owned();
        let tap = Rc::<Tap>::default();
        let engine = Engine::new(stores_in(&dir, &tap), &tap, program(true), None).await;
        let (_, service) = direct_service(&dir, &engine, LOCK_TIMEOUT_MS);
        let owner = Owner::of("process-workspace", "process-owner", None, engine.stores(), &tap);
        tap.clear();

        let own = parent.clone();
        tap.before(Rc::new(move |call| {
            let parent = own.clone();
            let call = call.clone();
            Box::pin(async move {
                match call {
                    Call::Claim => parent.gate("claim", Json::Null).await,
                    Call::LockClaim => parent.tell("locking", Json::Null),
                    _ => {}
                }
                Ok(())
            })
        }));
        let (own, stop) = (parent.clone(), stop_at.clone());
        tap.after(Rc::new(move |call| {
            let reached = boundary(call).filter(|name| *name == stop);
            let parent = own.clone();
            Box::pin(async move {
                if let Some(name) = reached {
                    parent.gate("boundary", json!({ "name": name })).await;
                }
                Ok(())
            })
        }));
        // Its catalog mutex is behind a contender when it is let go. From there it waits only on the
        // owner's operation lock, which a test that wants the bounded refusal holds until that
        // refusal arrives.
        let impatient = part["contenderLockMs"].as_i64().map(|timeout| {
            let (_, service) = direct_service(&dir, &engine, timeout);
            service.claims
        });
        let (own, stop, claims) = (parent.clone(), stop_at.clone(), service.claims.clone());
        let races = part["races"] == true;
        tap.claimed.replace(Some(Rc::new(move |claim| {
            let (parent, claims, impatient) = (own.clone(), claims.clone(), impatient.clone());
            let (fresh, stops) = (claim.fresh, stop == "claimed");
            let told = json!({ "fresh": fresh, "operationId": claim.record.operation_id });
            Box::pin(async move {
                parent.tell("claimed", told);
                if stops {
                    parent.gate("boundary", json!({ "name": "claimed" })).await;
                }
                // Both callers entered claim on an empty ledger. Delay the non-owner until the owner
                // holds the operation mutex, then prove bounded live contention.
                if races && !fresh {
                    parent.gate("contender", Json::Null).await;
                    if let Some(impatient) = &impatient {
                        claims.lock_through(impatient);
                    }
                }
            })
        })));

        let starts = || tap.times(&Call::StartRun);
        let ready =
            json!({ "operations": service.claims.batch().await, "runs": engine.runs().await, "starts": starts() });
        parent.gate("ready", ready).await;
        let result = service.admit(&command(), "same-key", &owner).await.unwrap();
        if stop_at == "response" {
            parent.gate("boundary", json!({ "name": "response" })).await;
        }
        parent.tell("result", json!({ "result": result, "starts": starts() }));
    });
}

struct Fixture {
    dir: TempWorkspace,
    stores: Stores,
    ledger: Claims,
}

fn fixture() -> Fixture {
    let dir = TempWorkspace::new();
    let path = path_of(&dir);
    let tap = Rc::default();
    let stores = stores_in(&path, &tap);
    let options = ClaimOptions {
        faults: Faults::Retry,
        max_claims_per_principal: None,
        lock_timeout_ms: None,
    };
    let ledger = Claims::over(&path, stores.execution.clone(), &tap, options);
    Fixture { dir, stores, ledger }
}

impl Fixture {
    fn spawn(&self, stop_at: &str) -> Worker {
        Worker::start(CHILD, json!({ "dir": path_of(&self.dir), "stopAt": stop_at }))
    }

    fn racer(&self, contender_lock_ms: Option<i64>) -> Worker {
        let part = json!({
            "dir": path_of(&self.dir), "stopAt": "bound", "races": true, "contenderLockMs": contender_lock_ms,
        });
        Worker::start(CHILD, part)
    }

    /// What a new process answers to the same command.
    async fn retry(&self) -> Json {
        let mut worker = self.spawn("none");
        start(&mut worker).await;
        let result = worker.wait("result").await;
        assert!(worker.closed().await.success());
        result
    }

    async fn assert_durable(&self, result: &Json, runs: usize) {
        assert_eq!(self.ledger.batch().await, [text(result, "/operationId")]);
        let ids = self.stores.events.list_runs().await.unwrap();
        assert_eq!(ids.len(), runs);
        for id in &ids {
            // Admission never drives execution. One and only one authenticated creation event.
            let events = self.stores.events.read_range(id, Default::default()).await.unwrap();
            let types: Vec<_> = events.iter().map(|event| event.event_type()).collect();
            assert_eq!(types, [OrreryEventType::RunCreated]);
            let sync = self.stores.events.event_sync().unwrap();
            let original = to_value(&sync.synchronize_event(&events[0]).await.unwrap());
            assert_includes(&original["payload"], json!({ "actor": { "principalId": "owner" } }));
        }
        assert_eq!(self.stores.requests.list().await.unwrap(), []);
        // No Request, so no submission of one either.
        assert!(!self.dir.join("request-admissions.json").exists());
        if result["result"]["state"] == "accepted" {
            let run_id = text(result, "/result/runId");
            assert_eq!(ids, [run_id]);
            let owner = format!("process-owner:{run_id}");
            let owner = self.stores.execution.get_generation(&owner).await.unwrap();
            assert_eq!(owner, Some(json!({ "principalId": "owner" })));
        }
    }
}

async fn start(worker: &mut Worker) {
    for gate in ["ready", "claim"] {
        worker.wait(gate).await;
        worker.release(gate).await;
    }
}

fn in_progress(operation_id: &Json) -> Json {
    json!({ "state": "in-progress", "operationId": operation_id, "recovery": "inspect-or-retry" })
}

#[test]
fn races_fresh_callers_converging_on_the_same_identifiers() {
    for contended_state in ["accepted", "in-progress"] {
        local(async {
            let f = fixture();
            let accepts = contended_state == "accepted";
            // The in-progress case keeps the owner blocked until the contender's own bounded lock wait
            // runs out, so that wait is nearly all of its cost. The accepted case keeps the whole wait,
            // which the owner needs to finish.
            let contender_lock_ms = (!accepts).then_some(250);
            let (mut one, mut two) = (f.racer(contender_lock_ms), f.racer(contender_lock_ms));
            assert_ne!(one.pid(), two.pid());
            assert!(![one.pid(), two.pid()].contains(&std::process::id()));
            let ready = tokio::join!(one.wait("ready"), two.wait("ready"));
            let nothing = json!({ "operations": [], "runs": [], "starts": 0 });
            assert_eq!(ready, (nothing.clone(), nothing));
            tokio::join!(one.release("ready"), two.release("ready"));
            tokio::join!(one.wait("claim"), two.wait("claim"));
            // Both service invocations reached claim before either can publish a key.
            assert_eq!(f.ledger.batch().await, Vec::<String>::new());
            tokio::join!(one.release("claim"), two.release("claim"));
            let claims = tokio::join!(one.wait("claimed"), two.wait("claimed"));
            assert_eq!(claims.0["operationId"], claims.1["operationId"]);
            let (mut owner, mut contender) = match (claims.0["fresh"] == true, claims.1["fresh"] == true) {
                (true, false) => (one, two),
                (false, true) => (two, one),
                _ => panic!("{claims:?}"),
            };
            assert_eq!(owner.wait("boundary").await, json!({ "name": "bound" }));
            contender.wait("contender").await;
            contender.release("contender").await;
            // The second real lock call is in flight before the owner can finish. For the accepted
            // case release now; for contention keep the owner blocked until the store's own bounded
            // lock result arrives (no test sleep decides either case).
            contender.wait("locking").await;
            if accepts {
                owner.release("boundary").await;
            }
            let waiting = contender.wait("result").await;
            if !accepts {
                let expected = json!({ "starts": 0, "result": in_progress(&claims.0["operationId"]) });
                assert_eq!(waiting, expected);
                owner.release("boundary").await;
            }
            assert!(contender.closed().await.success());
            let first = owner.wait("result").await;
            assert!(owner.closed().await.success());
            let expected = json!({
                "starts": 1,
                "result": { "state": "resolved", "replayed": false, "result": { "state": "accepted" } },
            });
            assert_includes(&first, expected);
            let again = json!({ "starts": 0, "result": replayed(&first["result"]) });
            if accepts {
                assert_eq!(waiting, again);
            }
            let replay = f.retry().await;
            assert_eq!(replay, again);
            f.assert_durable(&replay["result"], 1).await;
        });
    }
}

/// Expected behavior at each completed durable call, before its caller sees the ack. Private inputs
/// without a root are deliberately uncertain. A direct root's policy was reserved before the root
/// existed (#2151), so reconciling publishes exactly that reservation.
#[test]
fn after_sigkill_at_a_boundary_a_new_process_answers_without_replacement() {
    for (boundary, outcome, runs, starts) in [
        ("claimed", "in-progress", 0, 0),
        ("bound", "recoverable-failure", 0, 0),
        ("material", "accepted", 1, 1),
        ("reserved", "accepted", 1, 1),
        ("inputs", "recoverable-failure", 0, 0),
        ("created", "accepted", 1, 0),
        ("policy", "accepted", 1, 0),
        ("owner", "accepted", 1, 0),
        ("receipt", "accepted", 1, 0),
        ("response", "accepted", 1, 0),
    ] {
        local(async {
            let f = fixture();
            let mut original = f.spawn(boundary);
            start(&mut original).await;
            let claim = original.wait("claimed").await;
            assert_eq!(claim["fresh"], true);
            assert_eq!(original.wait("boundary").await, json!({ "name": boundary }));
            assert!(!original.told("result"));
            let id = text(&claim, "/operationId");
            let before = f.ledger.record(id).await;
            // SIGKILL prevents anything from releasing held admission/operation locks.
            let killed = original.kill().await;
            assert_eq!(killed.code(), if cfg!(windows) { Some(1) } else { None });
            let recovered = f.retry().await;
            assert_eq!(recovered["starts"], starts, "{boundary}: {recovered}");
            let result = &recovered["result"];
            assert_eq!(result["operationId"], id);
            let after = f.ledger.record(id).await;
            if outcome == "in-progress" {
                assert_eq!(*result, in_progress(&claim["operationId"]));
                assert_eq!(after, before);
            } else {
                let binding = before.binding.as_ref().unwrap();
                let receipt = json!({ "state": outcome, "admissionId": binding["admissionId"] });
                assert_includes(
                    result,
                    json!({ "state": "resolved", "replayed": true, "result": receipt }),
                );
                if outcome == "accepted" {
                    assert_eq!(result["result"]["runId"], binding["runId"], "{boundary}");
                } else {
                    let failure = json!({ "code": "RUN_STATE", "recovery": "reconcile" });
                    assert_includes(&result["result"], json!({ "failure": failure }));
                }
                assert_eq!(after.binding, before.binding);
            }
            if matches!(boundary, "receipt" | "response") {
                assert_eq!(before.phase, RetryPhase::Accepted);
                let receipt = before.result.as_ref().unwrap();
                assert_eq!(receipt["state"], "accepted");
                assert_eq!(result["result"], *receipt);
            }
            // A further process must replay the same accepted OR explicitly uncertain result.
            let again = f.retry().await;
            assert_eq!(again, json!({ "result": result, "starts": 0 }));
            f.assert_durable(&again["result"], runs).await;
        });
    }
}
