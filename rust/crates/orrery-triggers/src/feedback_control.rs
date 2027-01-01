//! What `orrery serve` gives `triggers.setEnabled` and `triggers.settleEffect` (#454, #1852; experimental
//! flag `feedback-triggers`), so a person can pause, resume, and pause and cancel a feedback trigger from
//! the app. The rules are the method's (`triggers_control`); this file supplies the stores and the
//! cancel.
//!
//! - **Bindings** are the workspace's own, in the store `orrery triggers` writes. One of another
//!   workspace is not found. Every change made here is announced (`triggers.changed`), so other
//!   windows read it again.
//! - **Cancel** acts as the binding's trigger principal: the credential the binding names must still
//!   be exactly the grant enrollment issued, and each run must have been started by that principal.
//!   Otherwise the run is left alone and the answer says why. Each run is cancelled as `runs.cancel`
//!   does, with the engine's own lease check, so a run another process drives is refused there.
//!   One run's refusal leaves the others to be cancelled.
//! - **The credential is checked again at the mutation.** Right before the engine aborts a run or
//!   writes its cancellation, and before each child of a parked run, the binding is read again and
//!   must still name the same credential, and that credential must still be good. Revoking or
//!   replacing it stops a cancel already under way.
//! - **`cancelled` is confirmed, not assumed.** Only a run whose own record says this principal
//!   cancelled it is answered so. One that ended without it, before or during the cancel, is
//!   `run-ended`; one asked to stop that has not within `confirm_ms` is `cancel-requested`.
//! - **Settling an effect** is the pipeline's (`FeedbackPipeline::settle_effect`), attached once it runs;
//!   until then, or with no pipeline in this process, it is refused.
//!
//! The lane is not written here: the recovery and publishing sweeps, which run for a paused binding
//! too, see the cancelled run and hold its lane.
//!
//! From packages/cli/src/feedback-control.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::EngineSource;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::resources::ResourceResolver as _;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, json, system_clock};
use orrery_model::{FeedbackBinding, FeedbackBindingPrincipal, MutationActor, OrreryEventPayload, RunStatus};
use orrery_protocol::generated::TriggersChangedParamsKind;
use orrery_run::orchestrator::{CancelGuard, OrchestratorControl};
use tokio::time::{Instant, sleep};

use crate::feedback_pipeline::FeedbackPipeline;
use crate::feedback_reads::FeedbackReads;
use crate::trigger_principal::{TriggerPrincipalRefusal, resolve_trigger_principal};
use crate::triggers_control::{
    BindingChange, SettleEffect, TriggerBindings, TriggerCancelOutcome, TriggerHeldRun, TriggerNotCancelled,
    TriggersControlSource,
};
use crate::triggers_model::{TriggerChange, trigger_not_found};

const CONFIRM_MS: u64 = 5_000;
const CONFIRM_POLL: Duration = Duration::from_millis(50);
const CANCEL_REASON: &str = "cancelled when its feedback trigger was paused";

/// What a cancel asks of the engine.
#[async_trait(?Send)]
pub trait TriggerRuns {
    /// The principal that started the run.
    async fn started_by(&self, run_id: &str) -> Result<Option<String>>;
    async fn has_ended(&self, run_id: &str) -> Result<bool>;
    async fn cancel(&self, run_id: &str, actor: MutationActor, guard: CancelGuard) -> Result<()>;
    /// Whether the run's own record says that `principal_id` cancelled it.
    async fn was_cancelled_by(&self, run_id: &str, principal_id: &str) -> Result<bool>;
}

/// The engine's runs.
pub struct EngineRuns(pub Rc<dyn OrchestratorControl>);

#[async_trait(?Send)]
impl TriggerRuns for EngineRuns {
    async fn started_by(&self, run_id: &str) -> Result<Option<String>> {
        let facts = EngineSource::new(self.0.clone()).run(run_id).await?;
        Ok(facts.and_then(|facts| facts.started_by))
    }

    async fn has_ended(&self, run_id: &str) -> Result<bool> {
        let status = self.0.get_summary(run_id).await?.status;
        Ok(matches!(
            status,
            RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
        ))
    }

    async fn cancel(&self, run_id: &str, actor: MutationActor, guard: CancelGuard) -> Result<()> {
        let reason = Some(CANCEL_REASON.to_owned());
        self.0.cancel(run_id, reason, Some(actor), Some(guard)).await
    }

    async fn was_cancelled_by(&self, run_id: &str, principal_id: &str) -> Result<bool> {
        let events = self.0.stores().events.read(run_id).await?;
        Ok(events.iter().any(|event| match &event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => cancelled
                .actor
                .as_ref()
                .is_some_and(|actor| actor.principal_id == principal_id),
            _ => false,
        }))
    }
}

#[derive(Clone)]
pub struct FeedbackControlWiring {
    pub workspace_id: String,
    pub bindings: Rc<dyn TriggerBindings>,
    pub credentials: Rc<CredentialStore>,
    pub runs: Rc<dyn TriggerRuns>,
    /// The trigger reads over the same stores: the runs a binding holds, and who hears of a change.
    pub reads: FeedbackReads,
    pub clock: Option<Rc<dyn Clock>>,
    /// How long one call waits for the runs it asked to stop to end. Default 5 seconds.
    pub confirm_ms: Option<u64>,
}

/// The control source, with the seam the running pipeline fills in once it starts.
#[derive(Clone)]
pub struct FeedbackControl {
    pub source: TriggersControlSource,
    settles: Rc<RefCell<Option<FeedbackPipeline>>>,
}

impl FeedbackControl {
    pub fn attach_settle(&self, pipeline: &FeedbackPipeline) {
        *self.settles.borrow_mut() = Some(pipeline.clone());
    }
}

pub fn feedback_control(wiring: FeedbackControlWiring) -> FeedbackControl {
    let settles: Rc<RefCell<Option<FeedbackPipeline>>> = Rc::default();
    let attached = settles.clone();
    let settle_effect: SettleEffect = Rc::new(move |binding, effect, authorize| {
        let pipeline = attached.borrow().clone();
        Box::pin(async move {
            let Some(pipeline) = pipeline else {
                let message = "this daemon is not running its feedback triggers";
                return Err(OrreryError::new(ErrorCode::NotSupported, message)
                    .with_details(json!({ "bindingId": binding.binding_id })));
            };
            pipeline.settle_effect(binding.repository_id, effect, authorize).await
        })
    });
    let control = Rc::new(Control(wiring));
    let (held, cancelling) = (control.clone(), control.clone());
    let source = TriggersControlSource {
        bindings: control,
        held_runs: Some(Rc::new(move |binding| {
            let control = held.clone();
            Box::pin(async move { control.held_runs(&binding).await })
        })),
        cancel_runs: Some(Rc::new(move |binding, run_ids| {
            let control = cancelling.clone();
            Box::pin(async move { Ok(control.cancel_runs(&binding, run_ids).await) })
        })),
        settle_effect: Some(settle_effect),
    };
    FeedbackControl { source, settles }
}

struct Control(FeedbackControlWiring);

impl Control {
    async fn held_runs(&self, binding: &FeedbackBinding) -> Result<Vec<TriggerHeldRun>> {
        let mut running = Vec::new();
        for run in self.0.reads.held_runs(binding).await? {
            // A lane keeps its batch while its ended run is published: there is nothing left to cancel.
            // One that cannot be read stays, so the answer names it.
            if !self.0.runs.has_ended(&run.run_id).await.unwrap_or(false) {
                running.push(run);
            }
        }
        Ok(running)
    }

    async fn cancel_runs(self: &Rc<Self>, binding: &FeedbackBinding, run_ids: Vec<String>) -> TriggerCancelOutcome {
        // Every run is asked before any is waited for, so one that is slow to stop delays no other.
        let mut asked = Vec::new();
        for run_id in run_ids {
            let refused = self.request_cancel(binding, &run_id).await.err();
            asked.push((run_id, refused));
        }
        let deadline = Instant::now() + Duration::from_millis(self.0.confirm_ms.unwrap_or(CONFIRM_MS));
        let mut outcome = TriggerCancelOutcome::default();
        for (run_id, refused) in asked {
            let reason = match refused {
                Some(reason) => Some(reason),
                None => self.confirm_cancel(binding, &run_id, deadline).await.err(),
            };
            match reason {
                None => outcome.cancelled.push(run_id),
                Some(reason) => outcome.not_cancelled.push(TriggerNotCancelled {
                    run_id,
                    reason: reason.to_owned(),
                }),
            }
        }
        outcome
    }

    /// Ask one run to stop as `binding`'s principal; the reason when it was not asked.
    async fn request_cancel(self: &Rc<Self>, binding: &FeedbackBinding, run_id: &str) -> Result<(), &'static str> {
        const REVOKED: &str = TriggerPrincipalRefusal::PrincipalRevoked.as_str();
        let Some(principal) = &binding.principal else {
            return Err(REVOKED);
        };
        if resolve_trigger_principal(&self.0.credentials, binding).is_none() {
            return Err(REVOKED);
        }
        let revoked = Rc::new(Cell::new(false));
        let refusal = |error: OrreryError| match error {
            _ if revoked.get() => REVOKED,
            error if error.is(ErrorCode::RunLeased) => "run-leased-elsewhere",
            _ => "cancel-failed",
        };
        let runs = &self.0.runs;
        if runs.started_by(run_id).await.map_err(refusal)?.as_ref() != Some(&principal.id) {
            return Err("run-not-owned");
        }
        if runs.has_ended(run_id).await.map_err(refusal)? {
            return Err("run-ended");
        }
        let actor = MutationActor {
            principal_id: principal.id.clone(),
            credential_id: Some(principal.credential_id.clone()),
            via: None,
        };
        let before_cancel = {
            let (control, revoked) = (self.clone(), revoked.clone());
            let (binding_id, principal) = (binding.binding_id.clone(), principal.clone());
            move || {
                let (control, revoked) = (control.clone(), revoked.clone());
                let (binding_id, principal) = (binding_id.clone(), principal.clone());
                Box::pin(async move {
                    if control.is_authorized(&binding_id, &principal).await? {
                        return Ok(());
                    }
                    revoked.set(true);
                    Err(OrreryError::plain(
                        "the trigger's credential is no longer the one the cancel began with",
                    ))
                }) as _
            }
        };
        let guard = CancelGuard {
            command_id: None,
            before_cancel: Some(Rc::new(before_cancel)),
        };
        runs.cancel(run_id, actor, guard).await.map_err(refusal)
    }

    /// Whether the stored binding still names `principal` and its credential is still good.
    async fn is_authorized(&self, binding_id: &str, principal: &FeedbackBindingPrincipal) -> Result<bool> {
        let stored = self.0.bindings.get(binding_id).await?;
        // The credential last: nothing is awaited between reading it and the engine's own write.
        Ok(stored.is_some_and(|stored| {
            stored.principal.as_ref() == Some(principal)
                && resolve_trigger_principal(&self.0.credentials, &stored).is_some()
        }))
    }

    /// What became of a run asked to stop, from its own record: nothing to say once it is cancelled.
    async fn confirm_cancel(
        &self,
        binding: &FeedbackBinding,
        run_id: &str,
        deadline: Instant,
    ) -> Result<(), &'static str> {
        // Asked, and its record cannot be read: nothing more is known.
        const REQUESTED: &str = "cancel-requested";
        let runs = &self.0.runs;
        while !runs.has_ended(run_id).await.map_err(|_| REQUESTED)? {
            if Instant::now() >= deadline {
                return Err(REQUESTED);
            }
            sleep(CONFIRM_POLL).await;
        }
        let principal_id = binding.principal.as_ref().map_or("", |principal| &principal.id);
        match runs.was_cancelled_by(run_id, principal_id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err("run-ended"),
            Err(_) => Err(REQUESTED),
        }
    }
}

#[async_trait(?Send)]
impl TriggerBindings for Control {
    async fn get(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let binding = self.0.bindings.get(binding_id).await?;
        Ok(binding.filter(|binding| binding.workspace_id == self.0.workspace_id))
    }

    async fn update(&self, binding_id: &str, expected_revision: i64, change: BindingChange) -> Result<FeedbackBinding> {
        let workspace_id = self.0.workspace_id.clone();
        let ours = move |current: FeedbackBinding| {
            if current.workspace_id != workspace_id {
                return Err(trigger_not_found(&current.binding_id));
            }
            change(current)
        };
        let bindings = &self.0.bindings;
        let updated = bindings.update(binding_id, expected_revision, Box::new(ours)).await?;
        let at = self.0.clock.clone().unwrap_or_else(system_clock).iso_now();
        let kind = TriggersChangedParamsKind::Binding;
        self.0.reads.changed(&TriggerChange::new(binding_id, kind, &at));
        Ok(updated)
    }
}
