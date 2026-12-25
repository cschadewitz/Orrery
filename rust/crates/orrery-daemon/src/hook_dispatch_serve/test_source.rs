//! What `hooks.test` runs with in `orrery serve` (#1944, protocol 2.133).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_control::hooks_model::{HookTestRecordedEvent, HooksTestSource};
use orrery_core::hooks::HookRefusedRoot;
use orrery_hooks::hooks::{HookEnvelopeStep, HookRunScope, HookTestEvent, HookTestRoots};
use orrery_hooks::lifecycle::LifecycleDelivery;
use orrery_run::generation::GenerationMaterial;

/// What a test source reads of this daemon's runs: the dispatcher's own parts.
#[async_trait(?Send)]
pub trait HookTestRuns {
    /// The refusal roots this daemon tracks now (the active generation's, every live or admitting
    /// run's admitted generation's, every open session's), with `admitted`'s when given.
    async fn roots(&self, admitted: Option<Rc<GenerationMaterial>>) -> Result<Vec<HookRefusedRoot>>;
    /// Every lifecycle delivery of a run's log, as recovery replays it.
    async fn replay(&self, run_id: &str) -> Result<Vec<LifecycleDelivery>>;
    async fn scope(&self, run_id: &str) -> Option<HookRunScope>;
    async fn step(&self, run_id: &str, step_run_id: &str) -> Option<HookEnvelopeStep>;
}

/// `source` with `hooks.test`'s roots and recorded events in `orrery serve` (#1944). A fixture is
/// checked against a snapshot of the refusal roots this daemon tracks (no run's generation of its own).
/// A recorded event is checked against those and the roots of the generation its run was admitted
/// under, as that run's delivery would be, finished run or not: a run whose admitted generation (its
/// scope) cannot be resolved is no event (`event-unavailable`), never the daemon's roots alone.
pub fn hook_test_source(source: HooksTestSource, runs: Rc<dyn HookTestRuns>) -> HooksTestSource {
    HooksTestSource {
        roots: Some(roots(runs.clone(), None)),
        recorded: Some(Rc::new(move |run_id, seq, index| {
            let runs = runs.clone();
            Box::pin(async move { recorded(runs, &run_id, seq, index).await })
        })),
        ..source
    }
}

fn roots(runs: Rc<dyn HookTestRuns>, admitted: Option<Rc<GenerationMaterial>>) -> HookTestRoots {
    Rc::new(move || {
        let (runs, admitted) = (runs.clone(), admitted.clone());
        Box::pin(async move { runs.roots(admitted).await })
    })
}

async fn recorded(
    runs: Rc<dyn HookTestRuns>,
    run_id: &str,
    seq: i64,
    index: i64,
) -> Result<Option<HookTestRecordedEvent>> {
    let deliveries = runs.replay(run_id).await?;
    let found = deliveries
        .into_iter()
        .find(|delivery| delivery.cursor.seq == seq && delivery.cursor.index == index);
    let Some(LifecycleDelivery { event, .. }) = found else {
        return Ok(None);
    };
    let Some(scope) = runs.scope(run_id).await else {
        return Ok(None);
    };
    // The step the event names, whichever hook is tested: a context that cannot be read is no event.
    let step = match &event.step_run_id {
        Some(step_run_id) => match runs.step(run_id, step_run_id).await {
            Some(step) => Some(step),
            None => return Ok(None),
        },
        None => None,
    };
    let admitted = scope.generation.clone();
    Ok(Some(HookTestRecordedEvent {
        event: HookTestEvent {
            event: (*event).clone(),
            run: Some(super::envelope_scope(&scope, step)),
        },
        roots: Some(roots(runs, Some(admitted))),
    }))
}
