//! From packages/daemon/test/maintenance.test.ts and the parts of runtime-maintenance.test.ts that
//! are about the boundary itself.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::stand_in::ZodError;
use orrery_base::{Json, OrreryError, Promise, Result, json};
use orrery_control::maintenance::{Maintenance, MaintenanceOptions, RuntimeProof, UnfinishedWork};
use orrery_control::runtime_activity::{ActivitySnapshot, RuntimeActivity};
use orrery_protocol::{
    RuntimeActivityReason, RuntimeDrainResultUnfinished, RuntimeDrainResultUnfinishedStatus, RuntimeMaintenanceTarget,
};
use orrery_testkit::{TempWorkspace, local, local_paused, settle};
use pretty_assertions::assert_eq;

fn any(value: &Json) -> std::result::Result<Json, ZodError> {
    Ok(value.clone())
}

fn answers(answer: &'static str) -> Method {
    Method::json(any, move |_, _| async move { Ok(json!(answer)) })
}

async fn call(table: &MethodTable, method: &str, params: Json) -> Result<Json> {
    let method = &table[method];
    let params = method.params.safe_parse(&params).map_err(OrreryError::foreign)?;
    (method.handle)(params, MethodContext::default()).await
}

fn refusal(answer: Result<Json>) -> String {
    answer.expect_err("a refusal").message().to_owned()
}

fn target() -> RuntimeMaintenanceTarget {
    RuntimeMaintenanceTarget {
        workspace_id: "5b3f7bd2-8c1a-4a53-9d43-7a1f6d6f0a01".to_owned(),
        instance_id: "0b8c0f3e-2f0e-4f5c-8f5b-b6f0f8c9b102".to_owned(),
        process_id: 4242,
    }
}

/// A table with a call that waits, one that makes a run, and one that only reads.
struct Fixture {
    table: MethodTable,
    activity: RuntimeActivity,
    finish: Rc<RefCell<Vec<Rc<dyn Fn()>>>>,
    unfinished: Rc<RefCell<Vec<Promise<UnfinishedWork>>>>,
}

fn work(count: i64) -> UnfinishedWork {
    let status = RuntimeDrainResultUnfinishedStatus::Paused;
    let unfinished = (count > 0).then_some(RuntimeDrainResultUnfinished { status, count });
    UnfinishedWork {
        unfinished: unfinished.into_iter().collect(),
        truncated: false,
    }
}

fn fixture(options: MaintenanceOptions) -> Fixture {
    let activity = RuntimeActivity::new();
    let idle = || {
        Ok(ActivitySnapshot {
            available: true,
            active: Vec::new(),
        })
    };
    activity.bind(idle, || false).unwrap();
    // What each reading of the unfinished runs gives, the last one from then on.
    let unfinished = Rc::new(RefCell::new(vec![Promise::resolved(work(0))]));
    let readings = unfinished.clone();
    let runtime = RuntimeProof {
        activity: activity.clone(),
        target: target(),
        unfinished: Some(Rc::new(move || {
            let mut readings = readings.borrow_mut();
            let reading = if readings.len() > 1 {
                readings.remove(0)
            } else {
                readings[0].clone()
            };
            Box::pin(async move { Ok(reading.await) })
        })),
    };
    let maintenance = Maintenance::new(MaintenanceOptions {
        runtime: Some(runtime),
        ..options
    });
    let finish: Rc<RefCell<Vec<Rc<dyn Fn()>>>> = Rc::default();
    let finishing = finish.clone();
    let waits = Method::json(any, move |_, _| {
        let (done, resolver) = Promise::with_resolver();
        finishing.borrow_mut().push(Rc::new(move || resolver.resolve(())));
        async move {
            done.await;
            Ok(Json::Null)
        }
    });
    let table = MethodTable::from_iter([
        ("hello".to_owned(), answers("hello")),
        ("agents.list".to_owned(), waits),
        ("runs.start".to_owned(), answers("started")),
        ("runs.list".to_owned(), answers("runs")),
    ]);
    Fixture {
        table: maintenance.wrap(&table),
        activity,
        finish,
        unfinished,
    }
}

impl Fixture {
    async fn call(&self, method: &str) -> Result<Json> {
        call(&self.table, method, json!({})).await
    }

    async fn legacy(&self, action: &str, token: &str) -> Result<Json> {
        call(&self.table, "maintenance", json!({ "action": action, "token": token })).await
    }

    async fn runtime(&self, action: &str, token: &str) -> Result<Json> {
        let target = target();
        let params = json!({ "action": action, "token": token, "target": target });
        call(&self.table, "maintenance.runtime", params).await
    }
}

fn idle_proof(outcome: &str, active: &[&str]) -> Json {
    json!({ "proof": "runtime-v1", "target": target(), "outcome": outcome, "active": active })
}

fn drain_proof(outcome: &str, active: &[&str], unfinished: Json, truncated: bool) -> Json {
    json!({
        "proof": "runtime-drain-v1", "target": target(), "outcome": outcome, "active": active,
        "unfinished": unfinished, "truncated": truncated,
    })
}

#[test]
fn closes_admission_atomically_and_guards_active_calls_and_the_token() {
    local(async {
        let f = Rc::new(fixture(MaintenanceOptions::default()));
        let running = Promise::spawn({
            let f = f.clone();
            async move { f.call("agents.list").await.is_ok() }
        });
        settle().await;
        let busy = json!({ "ready": false, "active": ["agents.list"] });
        assert_eq!(f.legacy("prepare", "a").await.unwrap(), busy);
        let finish = f.finish.borrow()[0].clone();
        finish();
        assert!(running.await);
        let ready = json!({ "ready": true, "active": [] });
        assert_eq!(f.legacy("prepare", "a").await.unwrap(), ready);
        assert_eq!(
            refusal(f.call("agents.list").await),
            "Update admission is closed; retry later"
        );
        assert_eq!(f.call("hello").await.unwrap(), json!("hello"));
        assert_eq!(refusal(f.legacy("resume", "b").await), "Another updater owns admission");
        f.legacy("resume", "a").await.unwrap();
        assert_eq!(f.call("runs.start").await.unwrap(), json!("started"));
    });
}

#[test]
fn a_call_that_is_given_up_is_no_longer_counted() {
    local(async {
        let f = fixture(MaintenanceOptions::default());
        let given_up = tokio::time::timeout(Duration::from_millis(1), f.call("agents.list")).await;
        assert!(given_up.is_err());
        let ready = json!({ "ready": true, "active": [] });
        assert_eq!(f.legacy("prepare", "a").await.unwrap(), ready);
    });
}

#[test]
fn starts_closed_for_activation_health_checks() {
    local(async {
        let f = fixture(MaintenanceOptions {
            token: Some("recovery".to_owned()),
            ..MaintenanceOptions::default()
        });
        assert_eq!(f.call("hello").await.unwrap(), json!("hello"));
        f.call("runs.list").await.unwrap_err();
        assert_eq!(f.table.keys().rev().nth(1).unwrap(), "maintenance");
    });
}

#[test]
fn a_closed_file_outlives_the_daemon_and_a_resume() {
    local(async {
        let dir = TempWorkspace::new();
        let options = MaintenanceOptions {
            admission_file: Some(dir.join("activation.json")),
            ..MaintenanceOptions::default()
        };
        let f = fixture(options.clone());
        f.call("runs.list").await.unwrap();
        let file = dir.write("activation.json", "{}");
        f.call("runs.list").await.unwrap_err();
        assert_eq!(
            f.runtime("prepare", "owner").await.unwrap(),
            idle_proof("blocked", &["unavailable"])
        );
        let f = fixture(options);
        f.call("runs.list").await.unwrap_err();
        f.legacy("resume", "test").await.unwrap();
        f.call("runs.list").await.unwrap_err();
        std::fs::remove_file(file).unwrap();
        f.call("runs.list").await.unwrap();
    });
}

#[test]
fn durable_closure_blocks_new_runs_first_and_all_work_after() {
    local(async {
        let (admission, existing) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(true)));
        let source = |open: &Rc<Cell<bool>>| {
            let open = open.clone();
            Some(Rc::new(move || Ok(open.get())) as Rc<dyn Fn() -> Result<bool>>)
        };
        let f = fixture(MaintenanceOptions {
            new_admission_open: source(&admission),
            existing_work_open: source(&existing),
            ..MaintenanceOptions::default()
        });
        f.call("runs.start").await.unwrap();
        admission.set(false);
        f.call("runs.start").await.unwrap_err();
        f.call("runs.list").await.unwrap();
        existing.set(false);
        f.call("runs.list").await.unwrap_err();
        f.call("hello").await.unwrap();
    });
}

#[test]
fn a_failed_observer_refuses_new_runs_and_nothing_else() {
    local(async {
        let f = fixture(MaintenanceOptions {
            new_admission_open: Some(Rc::new(|| Err(OrreryError::plain("Lost root authority")))),
            ..MaintenanceOptions::default()
        });
        f.call("runs.start").await.unwrap_err();
        f.call("runs.list").await.unwrap();
    });
}

#[test]
fn binds_the_proof_to_one_process_and_one_owner() {
    local(async {
        let f = fixture(MaintenanceOptions::default());
        let mut others = [target(), target(), target()];
        others[0].process_id += 1;
        others[1].instance_id = "f1d2a7c4-31f6-4c9d-9d0e-2c7e5a3b4c03".to_owned();
        others[2].workspace_id = "f1d2a7c4-31f6-4c9d-9d0e-2c7e5a3b4c03".to_owned();
        for other in others {
            let params = json!({ "action": "prepare", "token": "owner", "target": other });
            let answer = call(&f.table, "maintenance.runtime", params).await;
            assert_eq!(refusal(answer), "Runtime target changed");
        }
        assert_eq!(f.runtime("prepare", "owner").await.unwrap(), idle_proof("held", &[]));
        f.call("runs.start").await.unwrap_err();
        assert_eq!(
            refusal(f.legacy("resume", "owner").await),
            "Runtime admission requires its proof method"
        );
        assert_eq!(
            refusal(f.runtime("resume", "foreign").await),
            "Another updater owns admission"
        );
        assert_eq!(f.runtime("resume", "owner").await.unwrap(), idle_proof("released", &[]));
        f.call("runs.start").await.unwrap();
        assert_eq!(
            refusal(f.runtime("resume", "owner").await),
            "Runtime admission owner changed"
        );
    });
}

#[test]
fn names_what_keeps_the_process_busy() {
    local(async {
        let f = Rc::new(fixture(MaintenanceOptions::default()));
        let dispatch = f.activity.enter(RuntimeActivityReason::Dispatch, false).unwrap();
        assert_eq!(
            f.runtime("prepare", "owner").await.unwrap(),
            idle_proof("blocked", &["dispatch"])
        );
        drop(dispatch);
        let running = Promise::spawn({
            let f = f.clone();
            async move { f.call("agents.list").await.is_ok() }
        });
        settle().await;
        assert_eq!(
            f.runtime("prepare", "owner").await.unwrap(),
            idle_proof("blocked", &["rpc"])
        );
        assert_eq!(
            f.runtime("drain", "owner").await.unwrap(),
            drain_proof("draining", &["rpc"], json!([]), false)
        );
        let finish = f.finish.borrow()[0].clone();
        finish();
        assert!(running.await);
    });
}

#[test]
fn a_drain_refuses_new_runs_until_the_last_one_ends_and_then_everything() {
    local(async {
        let f = fixture(MaintenanceOptions::default());
        f.unfinished
            .replace(vec![Promise::resolved(work(2)), Promise::resolved(work(0))]);
        let parked = json!([{ "status": "paused", "count": 2 }]);
        assert_eq!(
            f.runtime("drain", "owner").await.unwrap(),
            drain_proof("draining", &[], parked, false)
        );
        f.call("runs.start").await.unwrap_err();
        f.call("runs.list").await.unwrap();
        assert_eq!(
            refusal(f.runtime("resume", "owner").await),
            "Use defer to release a drain"
        );
        assert_eq!(
            refusal(f.runtime("prepare", "owner").await),
            "Drain must prove quiescence before idle preparation"
        );
        let held = drain_proof("held", &[], json!([]), false);
        assert_eq!(f.runtime("drain", "owner").await.unwrap(), held);
        f.call("runs.list").await.unwrap_err();
        // A drain that is proved stays proved.
        assert_eq!(f.runtime("drain", "owner").await.unwrap(), held);
        assert!(refusal(f.runtime("defer", "owner").await).starts_with("Only a draining owner can defer"));
        f.runtime("resume", "owner").await.unwrap();
        f.call("runs.start").await.unwrap();
    });
}

#[test]
fn an_idle_hold_never_becomes_a_drains_proof() {
    local(async {
        let f = fixture(MaintenanceOptions::default());
        f.runtime("prepare", "owner").await.unwrap();
        assert_eq!(
            f.runtime("drain", "owner").await.unwrap(),
            drain_proof("blocked", &["unavailable"], json!([]), false)
        );
    });
}

#[test]
fn a_stuck_reading_is_given_up_after_a_second_and_never_started_twice() {
    local_paused(async {
        let f = Rc::new(fixture(MaintenanceOptions::default()));
        let (stuck, resolver) = Promise::with_resolver();
        f.unfinished.replace(vec![stuck, Promise::resolved(work(0))]);
        let unknown = drain_proof("draining", &["unavailable"], json!([]), true);
        assert_eq!(f.runtime("drain", "owner").await.unwrap(), unknown);
        assert_eq!(f.runtime("drain", "owner").await.unwrap(), unknown);
        assert_eq!(f.unfinished.borrow().len(), 1);
        resolver.resolve(work(1));
        settle().await;
        let held = drain_proof("held", &[], json!([]), false);
        assert_eq!(f.runtime("drain", "owner").await.unwrap(), held);
    });
}

#[test]
fn a_drain_that_is_deferred_meanwhile_proves_nothing() {
    local_paused(async {
        let f = Rc::new(fixture(MaintenanceOptions::default()));
        let (reading, resolver) = Promise::with_resolver();
        f.unfinished.replace(vec![reading, Promise::resolved(work(0))]);
        let drained = Promise::spawn({
            let f = f.clone();
            async move { f.runtime("drain", "owner").await }
        });
        settle().await;
        assert_eq!(
            f.runtime("defer", "owner").await.unwrap(),
            drain_proof("released", &[], json!([]), false)
        );
        resolver.resolve(work(0));
        assert_eq!(refusal(drained.await), "Drain changed while observing unfinished work");
        f.call("runs.start").await.unwrap();
    });
}

#[test]
fn a_call_that_came_and_went_during_the_reading_spoils_the_proof() {
    local(async {
        let f = Rc::new(fixture(MaintenanceOptions::default()));
        let (reading, resolver) = Promise::with_resolver();
        f.unfinished.replace(vec![reading, Promise::resolved(work(0))]);
        let drained = Promise::spawn({
            let f = f.clone();
            async move { f.runtime("drain", "owner").await }
        });
        settle().await;
        f.call("runs.list").await.unwrap();
        resolver.resolve(work(0));
        assert_eq!(
            drained.await.unwrap(),
            drain_proof("draining", &["rpc"], json!([]), false)
        );
    });
}
