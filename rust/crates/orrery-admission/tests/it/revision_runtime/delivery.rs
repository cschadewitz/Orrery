//! The correction from its acceptance to the one attempt that it is for.

use orrery_admission::revision::input::BoundaryStatus;
use orrery_admission::revision::seam::RevisionStepRuntime;
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_model::OrreryEventType;
use orrery_model::revision_input::RevisionPayload;
use orrery_store::LeaseRequest;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::fixture::{Fixture, declare, emit, fails_with, refused, text};
use super::stores::Interrupt;

fn values(secret: &str) -> RevisionPayload {
    let Json::Object(values) = json!({ "secret": secret }) else {
        unreachable!()
    };
    RevisionPayload::Values { values }
}

#[test]
fn uses_the_actual_context_fence_without_nested_lease_acquisition_and_keeps_projections_current() {
    local(async {
        let f = Fixture::new().await;
        let receipt = f.submitted().await;
        f.leases.acquired.set(0);
        let d = f.destination().await;
        assert_eq!(f.leases.acquired.get(), 1);
        assert_eq!(d.step_id, f.boundary.attempt_id);
        let render = d.hooks.claim(Box::new(|slot| {
            Box::pin(async move {
                assert_eq!(slot.payload, text("PRIVATE CORRECTION"));
                Ok("Original".to_owned())
            })
        }));
        let handoff = render.await.unwrap();
        assert!(handoff.prompt.contains("Original\n\nHuman revision"));
        assert_eq!(handoff.target.pending.revision_id, receipt.revision_id);
        d.hooks.before_send(&handoff).await.unwrap();
        d.hooks.confirm(&handoff).await.unwrap();
        assert_eq!(f.leases.acquired.get(), 1);
        let last_seq = d.rc.state.borrow().last_seq;
        assert_eq!(last_seq, f.last_seq().await);
        assert_eq!(d.rc.public_state().last_seq, last_seq);
        assert!(f.authorize_execution.asked.get() > 0);
        f.release(&d.rc).await;
    });
}

#[test]
fn commits_one_gate_decision_atomically_and_keeps_correction_and_prompt_material_out_of_public_events() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let answered = |kind| kind == OrreryEventType::HumanAnswered;
        assert!(!f.read().await.iter().any(|event| answered(event.event_type())));
        assert_eq!(f.decisions().await, 1);
        assert_eq!(f.answer().await.as_deref(), Some("changes"));
        let d = f.destination().await;
        d.claim("PRIVATE BASE").await.unwrap();
        let echoed = json!({ "vars": { "echoed": "PRIVATE CORRECTION" } });
        emit(&d.rc, "vars.set", echoed).await;
        let public = f.public_text().await;
        assert!(!public.contains("PRIVATE CORRECTION"));
        assert!(!public.contains("PRIVATE BASE"));
        let inputs = f.stores.execution.get_inputs("run").await.unwrap().unwrap();
        assert!(inputs.secrets.contains(&"PRIVATE CORRECTION".into()));
        f.release(&d.rc).await;
    });
}

#[test]
fn refuses_parked_service_mutation_while_the_interpreter_owns_the_run() {
    local(async {
        let f = Fixture::new().await;
        let rc = f.attach().await;
        refused(f.submit("PRIVATE CORRECTION").await, json!({ "code": "RUN_LEASED" }));
        f.release(&rc).await;
    });
}

#[test]
fn replaces_only_the_pending_reserved_slot_never_a_claimed_delivery() {
    local(async {
        let f = Fixture::new().await;
        let first = f.submitted().await;
        let second = f.replace(&first, "SECOND").await.unwrap();
        let d = f.destination().await;
        let handoff = d.claim("Base").await.unwrap();
        assert!(handoff.prompt.contains("SECOND"));
        assert!(!handoff.prompt.contains("PRIVATE CORRECTION"));
        f.release(&d.rc).await;
        assert!(f.replace(&second, "THIRD").await.is_err());
    });
}

/// `it.each(["cancelled", "moved"])`
async fn invalidated_by(kind: &str, payload: Json) {
    let f = Fixture::new().await;
    f.submitted().await;
    let d = f.destination().await;
    let handoff = d.claim("Base").await.unwrap();
    emit(&d.rc, kind, payload).await;
    refused(d.hooks.before_send(&handoff).await, json!({ "code": "REVISION_STALE" }));
    f.release(&d.rc).await;
}

#[test]
fn invalidates_cancelled_destinations_before_claim_or_send() {
    local(invalidated_by("run.cancelled", json!({})));
}

#[test]
fn invalidates_moved_destinations_before_claim_or_send() {
    let moved = json!({ "stepRunId": "other", "nodeId": "end", "nodeType": "end", "attempt": 1 });
    local(invalidated_by("step.scheduled", moved));
}

#[test]
fn refuses_replay_after_interruption_with_an_already_scheduled_or_claimed_attempt() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let d = f.destination().await;
        d.claim("Base").await.unwrap();
        f.release(&d.rc).await;
        let resumed = f.attach().await;
        let reserved = f.restarted().reserve_step(&resumed, "agent").await;
        refused(reserved, json!({ "code": "REVISION_STALE" }));
        f.release(&resumed).await;
    });
}

#[test]
fn reserves_only_the_exact_node_and_rejects_a_fabricated_handoff_target() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let rc = f.attach().await;
        assert_eq!(f.reserve(&rc, "end").await.unwrap(), None);
        f.release(&rc).await;
        let d = f.destination().await;
        let mut handoff = d.claim("Base").await.unwrap();
        let asked = f.authorize_execution.asked.get();
        handoff.target.pending.attempt_id = "another".to_owned();
        refused(d.hooks.before_send(&handoff).await, json!({ "code": "REVISION_STALE" }));
        // It is refused before anything is asked.
        assert_eq!(f.authorize_execution.asked.get(), asked);
        f.release(&d.rc).await;
    });
}

#[test]
fn rechecks_live_authority_before_send_and_leaves_an_uncertain_claim_non_replayable() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let d = f.destination().await;
        let handoff = d.claim("Base").await.unwrap();
        f.authorize_execution.refusal.set(Some("revoked"));
        fails_with(d.hooks.before_send(&handoff).await, "revoked");
        d.hooks.uncertain(&handoff).await.unwrap();
        assert!(d.claim("Base").await.is_err());
        f.release(&d.rc).await;
    });
}

#[test]
fn refuses_delivery_when_the_real_run_lease_has_been_replaced() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let d = f.destination().await;
        f.stores.leases.force_release("run:run").await.unwrap();
        let request = LeaseRequest {
            resource: "run:run".to_owned(),
            holder: "new-owner".to_owned(),
            ..LeaseRequest::default()
        };
        let replacement = f.stores.leases.acquire(request).await.unwrap();
        refused(d.claim("Base").await, json!({ "code": "RUN_LEASED" }));
        f.stores.leases.release(&replacement).await.unwrap();
    });
}

#[test]
fn keeps_values_solely_in_the_reserved_revision_slot_without_altering_the_base_prompt_or_run_vars() {
    local(async {
        let f = Fixture::with_values().await;
        f.submit_payload(values("SLOT-ONLY")).await.unwrap();
        let d = f.destination().await;
        let rc = d.rc.clone();
        let claimed = d.hooks.claim(Box::new(move |slot| {
            Box::pin(async move {
                assert_eq!(slot.payload, values("SLOT-ONLY"));
                assert!(rc.state.borrow().run.vars.is_empty());
                Ok("Original prompt".to_owned())
            })
        }));
        assert_eq!(claimed.await.unwrap().prompt, "Original prompt");
        assert!(d.rc.state.borrow().run.vars.is_empty());
        f.release(&d.rc).await;
    });
}

#[test]
fn reuses_the_original_declaration_after_restart_including_its_exact_future_attempt() {
    local(async {
        let f = Fixture::new().await;
        let rc = f.attach().await;
        let restarted = f.restarted();
        let count = f.last_seq().await;
        declare(&restarted, &rc).await.unwrap();
        assert_eq!(f.last_seq().await, count);
        f.release(&rc).await;
        let boundaries = restarted.read_boundaries("run").await.unwrap();
        assert_eq!(boundaries[0].attempt_id, f.boundary.attempt_id);
    });
}

#[test]
fn refuses_ordinary_gate_answers_before_revision_acceptance() {
    local(async {
        let f = Fixture::new().await;
        let rc = f.attach().await;
        let answer = json!({ "requestId": "ask", "stepRunId": "gate-step", "answer": "changes" });
        emit(&rc, "human.answered", answer).await;
        f.release(&rc).await;
        refused(
            f.submit("PRIVATE CORRECTION").await,
            json!({ "code": "REVISION_STALE" }),
        );
        let boundaries = f.adapter.read_boundaries("run").await.unwrap();
        assert_eq!(boundaries[0].status, BoundaryStatus::Moved);
    });
}

#[test]
fn does_not_return_or_replay_a_handoff_when_publication_succeeded_but_the_claim_response_was_lost() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let d = f.destination().await;
        f.events.interrupt.set(Some(Interrupt::After("claim response lost")));
        fails_with(d.claim("Base").await, "claim response lost");
        refused(d.claim("Another prompt").await, json!({ "code": "REVISION_STALE" }));
        let entries = f.journal_events().await;
        let claims = entries
            .iter()
            .filter(|event| stringify(&event.payload).contains("\"claimed\""));
        assert_eq!(claims.count(), 1);
        f.release(&d.rc).await;
    });
}
