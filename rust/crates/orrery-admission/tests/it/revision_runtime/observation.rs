//! Reads over a complete observation, which neither own the run nor write to it.

use std::rc::Rc;

use orrery_admission::revision::input::with_run;
use orrery_base::{Promise, json};
use orrery_js::json::from_value;
use orrery_store::ExecutionSensitivity;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::fixture::{Fixture, fails_with, pending, refused, text};
use super::stores::{Hold, Hook, Interrupt, Reads};

#[test]
fn reads_an_exact_pending_correction_while_another_owner_holds_the_execution_lease() {
    local(async {
        let f = Fixture::new().await;
        let receipt = f.submitted().await;
        let rc = f.attach().await;
        f.leases.acquired.set(0);
        f.events.publications.set(0);
        f.execution.generations.set(0);
        f.execution.inputs.set(0);
        assert_eq!(f.adapter.read_boundaries("run").await.unwrap().len(), 1);
        let view = f.service.read_pending(&pending(&receipt)).await.unwrap();
        assert_eq!(view.payload, Some(text("PRIVATE CORRECTION")));
        assert!(view.replacement_allowed);
        assert_eq!(f.leases.acquired.get(), 0);
        assert_eq!(f.events.publications.get(), 0);
        assert_eq!(f.execution.generations.get(), 0);
        assert_eq!(f.execution.inputs.get(), 0);
        let held = f.stores.leases.get("run:run").await.unwrap().unwrap();
        assert!(held.guarded_id.is_some());
        assert_eq!(held.guarded_id, rc.lease.borrow().as_ref().unwrap().guarded_id);
        refused(f.submit("PRIVATE CORRECTION").await, json!({ "code": "RUN_LEASED" }));
        f.release(&rc).await;
    });
}

#[test]
fn never_gives_a_writer_run_leased_because_an_observation_is_in_flight() {
    local(async {
        let f = Fixture::new().await;
        let (hold, started, release) = Hold::new();
        f.events.hold.replace(Some(hold));
        let adapter = f.adapter.clone();
        let reading = Promise::spawn(async move { adapter.read_boundaries("run").await });
        started.await;
        assert_eq!(f.stores.leases.get("run:run").await.unwrap(), None);
        let submitted = f.submit("PRIVATE CORRECTION").await;
        release.resolve(());
        submitted.unwrap();
        refused(reading.await, json!({ "code": "RUN_STATE" }));
        assert_eq!(f.adapter.read_boundaries("run").await.unwrap().len(), 1);
    });
}

/// `it.each(["event", "sensitivity"])`
async fn changed_during_its_final_collect(hook: impl FnOnce(&Fixture) -> Hook) {
    let f = Fixture::new().await;
    f.submitted().await;
    f.events.before_verify.replace(Some(hook(&f)));
    refused(f.adapter.read_boundaries("run").await, json!({ "code": "RUN_STATE" }));
}

#[test]
fn refuses_a_projection_changed_during_its_final_event_collect() {
    local(changed_during_its_final_collect(|f| {
        let events = f.stores.events.clone();
        Rc::new(move || {
            let events = events.clone();
            Box::pin(async move {
                let changed = json!({ "runId": "run", "type": "vars.set", "payload": { "vars": { "changed": true } } });
                events.append(from_value(changed).unwrap()).await.map(drop)
            })
        })
    }));
}

#[test]
fn refuses_a_projection_changed_during_its_final_sensitivity_collect() {
    local(changed_during_its_final_collect(|f| {
        let execution = f.stores.execution.clone();
        Rc::new(move || {
            let execution = execution.clone();
            Box::pin(async move {
                let sensitivity = ExecutionSensitivity {
                    sensitive_names: vec!["new".to_owned()],
                    secrets: vec!["new private value".into()],
                };
                execution.add_sensitivity("run", sensitivity).await
            })
        })
    }));
}

#[test]
fn cannot_publish_even_when_a_caller_misuses_the_read_only_journal_transaction() {
    local(async {
        let f = Fixture::new().await;
        let receipt = f.submitted().await;
        let before = f.log_bytes();
        let journal = f.adapter.read_journal();
        let misused = with_run(&*journal, "run", async |tx| {
            let record = tx.record(&receipt.revision_id).await?.unwrap();
            let expected = record.receipt.expected_revision.clone();
            tx.transition(record, &expected).await
        });
        fails_with(misused.await, "cannot publish");
        assert_eq!(f.log_bytes(), before);
    });
}

#[test]
fn refuses_an_observational_result_when_a_writer_leaves_a_guard_without_its_marker() {
    local(async {
        let f = Fixture::new().await;
        let before = f.log_bytes();
        let journal = f.adapter.read_journal();
        let read = with_run(&*journal, "run", async |_| {
            f.events
                .interrupt
                .set(Some(Interrupt::Before("publication interrupted")));
            fails_with(f.submit("PRIVATE CORRECTION").await, "publication interrupted");
            Ok("must not escape as a successful read")
        });
        refused(read.await, json!({ "code": "RUN_STATE" }));
        assert_eq!(f.log_bytes(), before);
    });
}

#[test]
fn refuses_a_partial_event_tail_without_repairing_it_or_claiming_no_revision_exists() {
    local(async {
        let f = Fixture::new().await;
        let mut partial = f.log_bytes();
        partial.extend(b"{\"unfinished\":");
        f.rewind(&partial);
        refused(f.adapter.read_boundaries("run").await, json!({ "code": "RUN_STATE" }));
        assert_eq!(f.log_bytes(), partial);
    });
}

#[test]
fn verifies_observational_identities_without_replaying_decrypted_payloads_a_second_time() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        f.execution.reads.take();
        let journal = f.adapter.read_journal();
        let projected = with_run(&*journal, "run", async |_| Ok(f.execution.reads.get()))
            .await
            .unwrap();
        let Reads {
            payloads,
            inputs,
            generations,
        } = projected;
        assert!(payloads > 0 && inputs > 0 && generations > 0, "{projected:?}");
        assert_eq!(f.execution.reads.get(), projected);
    });
}
