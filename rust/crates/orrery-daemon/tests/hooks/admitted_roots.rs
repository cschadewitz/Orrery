//! `hooks-serve-admitted-roots-1950.test.ts`: observe dispatch under `orrery serve` validates a command
//! hook's program against the writable roots of the generation its run was admitted under. That
//! generation travels with the event the dispatcher scoped, so delayed or concurrent scope work for
//! other events can never evict it between scope resolution and root validation; when it is not known,
//! it is resolved again, and if that fails the check refuses rather than falling back to the current
//! roots only.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::json;
use orrery_daemon::hook_dispatch_serve::AdmittedGenerations;
use orrery_hooks::hooks::HookEnvelopeRedaction;
use orrery_hooks::lifecycle::{LifecycleEventIds, RawLifecycleEvent, gate_event};
use orrery_model::HookEventName;
use orrery_testkit::local;
use tokio::task::JoinSet;

fn finished(run_id: &str) -> RawLifecycleEvent {
    let payload = json!({ "status": "succeeded" }).as_object().unwrap().clone();
    let at = "2026-12-10T21:00:00.000Z";
    gate_event(HookEventName::RunFinished, at, LifecycleEventIds::run(run_id), payload)
}

/// What `generations` says of `event` where nothing can resolve its run again.
async fn known(generations: &AdmittedGenerations<String>, event: &RawLifecycleEvent) -> Option<String> {
    generations.admitted(event, async || None).await.ok()
}

#[test]
fn a_generation_survives_delayed_and_concurrent_scope_work_for_thousands_of_other_events() {
    local(async {
        let generations = Rc::new(AdmittedGenerations::default());
        let older = finished("run-old");
        let _older = generations.remember(&older, "gen-1".to_owned());

        // While this delivery awaits trust and path lookups, other deliveries scope their own events, for
        // other runs and for the same run under a newer generation.
        let mut others = JoinSet::new();
        for i in 0..5000 {
            let generations = generations.clone();
            others.spawn_local(async move {
                tokio::time::sleep(Duration::from_millis(1)).await;
                let run_id = if i % 2 == 0 {
                    "run-old".to_owned()
                } else {
                    format!("run-{i}")
                };
                generations.remember(&finished(&run_id), format!("gen-{}", i + 2))
            });
        }
        let _others = others.join_all().await;

        let resolved = Cell::new(0);
        let resolve = async || {
            resolved.set(resolved.get() + 1);
            Some("current".to_owned())
        };
        assert_eq!(generations.admitted(&older, resolve).await.unwrap(), "gen-1");
        assert_eq!(resolved.get(), 0);
    });
}

#[test]
fn an_event_it_did_not_scope_is_resolved_again() {
    local(async {
        let generations = AdmittedGenerations::default();
        let resolve = async || Some("gen-r".to_owned());
        assert_eq!(generations.admitted(&finished("r"), resolve).await.unwrap(), "gen-r");
    });
}

#[test]
fn an_unavailable_generation_is_refused_and_never_the_current_roots_alone() {
    local(async {
        let generations = AdmittedGenerations::<String>::default();
        let refused = generations
            .admitted(&finished("gone"), async || None)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("admitted generation is unavailable"),
            "{refused}"
        );
    });
}

/// The TypeScript keeps the generations in a `WeakMap`: here the attempt's scope holds each one.
#[test]
fn a_generation_is_known_for_as_long_as_a_scope_of_its_event_is_held() {
    local(async {
        let generations = AdmittedGenerations::default();
        let event = finished("r");
        let redaction = || HookEnvelopeRedaction::new(|value| value);
        let first = generations.remember(&event, "gen-1".to_owned()).with(redaction());
        assert_eq!(first.text("as it was"), "as it was");
        // A second attempt at the same event, before the first one's scope is gone.
        let second = generations.remember(&event, "gen-2".to_owned()).with(redaction());
        let kept = second.clone();
        drop((first, second));
        assert_eq!(known(&generations, &event).await.as_deref(), Some("gen-2"));
        // An equal event is another event.
        assert_eq!(known(&generations, &finished("r")).await, None);
        drop(kept);
        assert_eq!(known(&generations, &event).await, None);
    });
}
