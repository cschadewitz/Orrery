//! A publication that was interrupted: its marker decides, and evidence without one stays uncertain.

use futures_util::future::join;
use orrery_base::Json;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::fixture::{Context, Fixture, fails_with, refused, unavailable, uncertain};
use super::stores::Interrupt;

#[test]
fn synchronizes_existing_markers_on_read_and_propagates_sync_failures() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        f.events.observations.set(0);
        f.adapter.read_boundaries("run").await.unwrap();
        assert!(f.events.observations.get() > 0);
        f.events.unobservable.set(Some("sync interrupted"));
        fails_with(f.adapter.read_boundaries("run").await, "sync interrupted");
        assert_eq!(f.adapter.read_boundaries("run").await.unwrap().len(), 1);
    });
}

/// `it.each(["before", "after"])`
async fn interrupted_commit(interrupt: Interrupt) {
    let f = Fixture::new().await;
    let context = Context::new("stable-operation");
    let correction = "INTERRUPTED SECRET";
    f.events.interrupt.set(Some(interrupt));
    fails_with(f.prepare(correction, &context).await, "publication interrupted");
    let recovered = f.recover(correction, &context).await;
    let published = matches!(interrupt, Interrupt::After(_));
    if published {
        assert_eq!(recovered.unwrap().revision_id, context.revision_id());
    } else {
        refused(recovered, uncertain(Some("stable-operation")));
    }
    assert_eq!(f.decisions().await, usize::from(published));
    assert!(!f.public_text().await.contains(correction));
}

#[test]
fn handles_interrupted_commit_publication_before_its_marker_without_recreating_a_gate_answer() {
    local(interrupted_commit(Interrupt::Before("publication interrupted")));
}

#[test]
fn handles_interrupted_commit_publication_after_its_marker_without_recreating_a_gate_answer() {
    local(interrupted_commit(Interrupt::After("publication interrupted")));
}

#[test]
fn rejects_unknown_fields_in_authenticated_private_entries_instead_of_accepting_a_permissive_projection() {
    local(async {
        let f = Fixture::new().await;
        let marker = f.journal_events().await.remove(0);
        let mut original = to_value(&marker);
        original["payload"]["entry"]["unexpected"] = true.into();
        let reference = random_uuid();
        let original = from_value(original).unwrap();
        f.stores.execution.put_payload(&reference, original).await.unwrap();
        let log = String::from_utf8(f.log_bytes()).unwrap();
        let mut lines: Vec<String> = log.trim_end().split('\n').map(str::to_owned).collect();
        let line = &mut lines[usize::try_from(marker.seq).unwrap()];
        let mut public = parse(line).unwrap();
        public["executionPayloadRef"] = reference.into();
        *line = stringify(&public);
        f.rewind(format!("{}\n", lines.join("\n")).as_bytes());
        refused(f.adapter.read_boundaries("run").await, unavailable());
    });
}

/// `it.each(["before", "after"])`
async fn interrupted_guard(interrupt: Interrupt) {
    let f = Fixture::new().await;
    let context = Context::new("guard-operation");
    f.execution.interrupt.set(Some(interrupt));
    fails_with(f.prepare("GUARDED SECRET", &context).await, "guard interrupted");
    let (address, guard) = f.execution.generation.take().expect("a guard");
    let shown = stringify(&guard);
    assert!(!shown.contains("GUARDED SECRET"));
    assert!(!shown.contains("revisionId"));
    // It was bound before the guard was written.
    let revision_id = context.revision_id();
    let kept: Option<Json> = f.stores.execution.get_generation(&address).await.unwrap();
    let recovered = f.recover("GUARDED SECRET", &context).await;
    if matches!(interrupt, Interrupt::Before(_)) {
        assert_eq!(kept, None);
        assert_eq!(recovered.unwrap().revision_id, revision_id);
    } else {
        assert!(kept.is_some());
        refused(recovered, uncertain(Some("guard-operation")));
        assert_eq!(f.answer().await, None);
    }
}

#[test]
fn recovers_only_when_interruption_before_guard_durability_left_no_attempt_evidence() {
    local(interrupted_guard(Interrupt::Before("guard interrupted")));
}

#[test]
fn recovers_only_when_interruption_after_guard_durability_left_no_attempt_evidence() {
    local(interrupted_guard(Interrupt::After("guard interrupted")));
}

#[test]
fn holds_concurrent_guard_present_recovery_uncertain_without_appending_another_answer() {
    local(async {
        let f = Fixture::new().await;
        let context = Context::new("concurrent-operation");
        f.events.interrupt.set(Some(Interrupt::Before("append failed")));
        fails_with(f.prepare("SECRET", &context).await, "append failed");
        let (one, other) = join(f.recover("SECRET", &context), f.recover("SECRET", &context)).await;
        assert!(one.is_err());
        assert!(other.is_err());
        assert_eq!(f.decisions().await, 0);
    });
}

#[test]
fn requires_successful_existing_marker_synchronization_after_a_lost_append_response() {
    local(async {
        let f = Fixture::new().await;
        let context = Context::new("sync-operation");
        f.events.interrupt.set(Some(Interrupt::After("response lost")));
        fails_with(f.prepare("SECRET", &context).await, "response lost");
        f.events.unsynchronized.set(true);
        fails_with(f.recover("SECRET", &context).await, "fsync failed");
        f.events.unsynchronized.set(false);
        let recovered = f.recover("SECRET", &context).await.unwrap();
        assert_eq!(recovered.revision_id, context.revision_id());
        assert_eq!(f.decisions().await, 1);
    });
}
