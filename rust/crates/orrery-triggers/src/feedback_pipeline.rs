//! Feedback triggers' stages after intake in the daemon (#2152; #1852, experimental flag
//! `feedback-triggers`): the batcher, the dispatcher, the recovery sweep and the publishing sweep, as
//! `orrery serve` runs them beside the intake poller (`feedback_intake`). Off unless the flag is on;
//! idle, holding no lease, while the workspace has no enrolled repository.
//!
//! - **One writer per store.** A cycle runs only while this process holds the `feedback-dispatch`
//!   lease, and stands by while another live process polls the store (holds `feedback-intake`), so the
//!   daemon that writes the lanes is the one whose poller can move the batcher's cursor. Each holding
//!   of the lease is a tenure with its own lane fence, the next one from a durable counter
//!   (`<store>/feedback/dispatch.json`, taken under the lease): a daemon that lost the lease writes no
//!   lane its successor wrote. Every lane write runs inside the lease store's `with_ownership`. The
//!   effect outbox of each repository is fenced per tenure the same way, its writes refused once this
//!   process no longer holds the tenure.
//! - **A cycle**, every 30 seconds: for each enabled binding of the workspace, the batcher moves its
//!   new intake observations into lanes (its cursor through the poller, `advance_cursor`) and seals
//!   what is due, then the dispatcher admits sealed batches as the binding's trigger principal; then
//!   one recovery sweep and one publishing sweep over the store's lanes. A binding's failure is logged
//!   and leaves the others to run.
//! - **Tokens** are read for the binding's trigger principal through `feedback_secrets` (the catalog
//!   and the principal's token grant, checked at each read), per request, the source token for reads
//!   and the publish token for the summary comment, each with the transport scoped to the binding's
//!   repository. Git gets the publish token only through [`feedback_publisher_token`]: when the
//!   publisher asks for it (right before a push that passed every gate, or to read an open push's
//!   remote), for exactly the git remote the token's pinned endpoint serves for the binding's
//!   repository ([`feedback_git_remote`]: `https://github.com/<owner>/<name>.git` for
//!   `https://api.github.com`, no other); the publisher hands it to that one git process's credential
//!   helper on a pipe. Not granted, not readable or another remote: none, and the push is held with
//!   `publisher-secret-unavailable`, nothing sent.
//! - **Sealed verify** (`feedbackTriggers.verifyIsolation`, `feedback_sealed_verify`): absent, or set
//!   where the host does not offer it, the stages give verify no `verify_isolation`, every candidate is
//!   provisional, and publication holds it with `verify-provisional`. Available, its candidates can be
//!   input-bound and pass every gate, and are pushed when the publish token is granted and readable.
//! - **Publication** is `FeedbackPublication`, unchanged.
//! - **A person's stop** (`settle_effect`, `triggers.settleEffect`) takes its turn with the cycles in this
//!   process, under the same tenure, so an effect is never stopped while a sweep may be sending it. The
//!   caller's right to stop it is asked again once its turn comes, and again as the stop is written.
//! - **Storage:** lanes, batches, dispatch intents and the lane fence counter under `<store>/feedback`,
//!   the effect outboxes under `<store>/effects` (`feedback_files`), the comment tag key in the auth
//!   directory (`feedback_effect_key`), and publication's scratch repositories under
//!   `<store>/private-execution/feedback-scratch`. The same files on every store backend.
//!
//! Experimental, not a certified guard.
//!
//! From packages/cli/src/feedback-pipeline.ts, split: this module is the cycle and its tenure of the
//! lease, `stages` what each stage asks of the daemon, `publishing` what publication asks of it,
//! `node_source` what the run's own steps read, and `start` what `serve` calls.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::feedback_secret::{FeedbackSecrets, ReadFeedbackSecret};
use orrery_auth::guard::Authorizer;
use orrery_base::{
    AbortController, Clock, ErrorCode, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, finish, json,
};
use orrery_engine::orchestrator::Orchestrator;
use orrery_fetch::Fetch;
use orrery_model::features::feature_enabled;
use orrery_model::{FeedbackBinding, FeedbackBindingState, FeedbackLane, FeedbackProvider, OrreryConfig};
use orrery_protocol::generated::TriggersChangedParamsKind;
use orrery_store::{
    FeedbackEffectOutbox, FeedbackLaneStore, FeedbackLaneWriter, FileFeedbackBindingStore, HeldLease, InboxFence,
    IntakeJournal, IntakePayloadStore, KeepLeaseOptions, LeaseRequest, LeaseStore, keep_lease, lapsed,
    next_feedback_fence, owns_lease, with_ownership,
};

use crate::address_feedback::AddressFeedbackSource;
use crate::batcher::{FeedbackBatcher, FeedbackSealOutcome};
use crate::dispatcher::{FeedbackDispatchOutcome, FeedbackDispatcher};
use crate::feedback_files::feedback_fence;
use crate::github::{FEEDBACK_INTAKE_LEASE, FeedbackIntakePoller};
use crate::publish::git_publisher::GitRunner;
use crate::publish::publication::{
    FeedbackAuthorize, FeedbackOpenEffect, FeedbackSettled, effect_moved, feedback_effect_ids,
};
use crate::publish::publishing_sweep::{FeedbackPublished, FeedbackPublishingOutcome, FeedbackPublishingSweep};
use crate::recovery::{FeedbackRecovered, FeedbackRecoveryOutcome, FeedbackRecoverySweep};
use crate::trigger_admission::TriggerAdmissions;
use crate::triggers_model::{TriggerChange, TriggerChangeListener};
use crate::verify_inputs::FeedbackVerifyIsolation;
use crate::workflow_nodes::bind_feedback_nodes;

mod node_source;
mod publishing;
mod stages;
mod start;
#[cfg(test)]
mod tests;

pub use publishing::{FeedbackBatchRuns, FeedbackCommentObserver, feedback_git_remote, feedback_publisher_token};
pub use start::{FeedbackTriggers, FeedbackTriggersWiring, start_feedback_triggers};

use node_source::NodeSource;
use stages::Wired;

/// The lease the daemon that writes the lanes holds.
pub const FEEDBACK_DISPATCH_LEASE: &str = "feedback-dispatch";
/// How often the stages run.
pub const FEEDBACK_PIPELINE_INTERVAL_MS: u64 = 30_000;
const LEASE_TTL_MS: i64 = 60_000;

/// Reads a binding's execution profile digest as the daemon would run it now; `None` when the
/// profile is not one feedback triggers accept.
pub type FeedbackProfileDigest = Rc<dyn Fn(&FeedbackBinding) -> LocalBoxFuture<'static, Result<Option<String>>>>;

/// Answers the git remote a binding's repository is pushed to.
pub type FeedbackPushRemote = Rc<dyn Fn(FeedbackBinding) -> LocalBoxFuture<'static, Result<String>>>;

#[derive(Clone)]
pub struct FeedbackPipelineWiring {
    pub store_dir: String,
    pub workspace_id: String,
    pub orchestrator: Rc<Orchestrator>,
    /// The daemon's admission model (`runs.admit`'s), which attaches each admitted run's execution.
    pub admissions: Rc<dyn TriggerAdmissions>,
    pub authorizer: Rc<Authorizer>,
    pub credentials: Rc<CredentialStore>,
    pub bindings: Rc<FileFeedbackBindingStore>,
    /// The intake poller of this process: the batcher's cursor moves through it.
    pub intake: FeedbackIntakePoller,
    pub journal: Rc<dyn IntakeJournal>,
    pub payloads: Rc<dyn IntakePayloadStore>,
    /// The token service, the intake poller's own.
    pub secrets: Rc<dyn FeedbackSecrets>,
    /// The configuration in effect now: its secret catalog and hosts, for the secret-value gate.
    pub catalog: Rc<dyn Fn() -> Rc<OrreryConfig>>,
    pub profile_digest: FeedbackProfileDigest,
    /// The auth directory: the comment tag key lives there.
    pub auth_dir: String,
    /// The workspace's repository (`workspace.repo`) now: the run's commits are in its object
    /// directory.
    pub workspace_repo: Rc<dyn Fn() -> Option<String>>,
    pub leases: Rc<dyn LeaseStore>,
    pub holder: String,
    pub logger: Rc<dyn Logger>,
    pub options: FeedbackPipelineOptions,
}

/// What a pipeline may be given besides. Absent, each is what its own comment says.
#[derive(Clone, Default)]
pub struct FeedbackPipelineOptions {
    /// Defaults to the `feedback-triggers` flag.
    pub enabled: Option<Rc<dyn Fn() -> bool>>,
    /// Told, after a cycle, of each lane a stage moved (`triggers.changed`); ids only.
    pub changed: Option<TriggerChangeListener>,
    /// What binds the verify step's inputs on this host (`system_feedback_verify_isolation`). `serve`
    /// gives it only where `feedbackTriggers.verifyIsolation` is set and the host offers it; without
    /// it, candidates are provisional and every push is held (`verify-provisional`).
    pub verify_isolation: Option<Rc<FeedbackVerifyIsolation>>,
    /// The provider's API. Defaults to GitHub's.
    pub base_url: Option<String>,
    /// Tests: what sends the requests to it.
    pub fetch: Option<Rc<dyn Fetch>>,
    /// The push remote of a binding's repository: GitHub's for its name by default.
    pub push_remote: Option<FeedbackPushRemote>,
    /// Reads a secret's value; the local host's reader by default (tests inject one).
    pub read_secret: Option<ReadFeedbackSecret>,
    /// Tests: the stores and clock to observe; a fixed lane fence instead of the next durable one.
    pub clock: Option<Rc<dyn Clock>>,
    pub lanes: Option<Rc<FeedbackLaneStore>>,
    pub outbox: Option<FeedbackEffectOutbox>,
    pub fence: Option<i64>,
    /// Tests: how a batch's run ended and what it recorded (`TriggerPublicationRuns` by default).
    pub runs: Option<Rc<dyn FeedbackBatchRuns>>,
    /// Tests: the comment port as built, to observe its calls.
    pub comments: Option<FeedbackCommentObserver>,
    /// Tests: what starts the publisher's git.
    pub git: Option<GitRunner>,
}

#[derive(Clone, Debug)]
pub enum FeedbackPipelineCycle {
    Ran {
        sealed: Vec<FeedbackSealOutcome>,
        dispatched: Vec<FeedbackDispatchOutcome>,
        recovered: Vec<FeedbackRecoveryOutcome>,
        published: Vec<FeedbackPublishingOutcome>,
    },
    /// No binding in this workspace: no lease is held.
    Idle,
    /// Another process holds the dispatch lease, or polls the store.
    Standby,
    Closed,
}

/// The stages of one tenure, each writing under its fence.
pub struct FeedbackStages {
    pub batcher: FeedbackBatcher,
    pub dispatcher: FeedbackDispatcher,
    pub recovery: FeedbackRecoverySweep,
    pub publishing: FeedbackPublishingSweep,
    pub writer: FeedbackLaneWriter,
}

/// One holding of the dispatch lease. The stages read it back at each write, so a later tenure's
/// lease never covers them.
struct Tenure {
    held: HeldLease,
    /// Dropped, or followed by another tenure of this process.
    ended: Cell<bool>,
    /// Effect outbox fences taken in this tenure, by outbox id: one acquisition each, shared.
    outbox_fences: RefCell<HashMap<String, Promise<Result<InboxFence>>>>,
}

impl Tenure {
    fn is_live(&self) -> bool {
        !self.ended.get() && self.held.held()
    }

    fn check(&self) -> Result<()> {
        if self.is_live() {
            Ok(())
        } else {
            Err(fenced("the feedback dispatch tenure ended"))
        }
    }
}

fn fenced(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(json!({ "reason": "fenced" }))
}

#[derive(Clone)]
struct Held {
    tenure: Rc<Tenure>,
    stages: Rc<FeedbackStages>,
}

struct Pipeline {
    wired: Rc<Wired>,
    node_source: Rc<dyn AddressFeedbackSource>,
    fixed_fence: Option<i64>,
    changed: Option<TriggerChangeListener>,
    current: RefCell<Option<Held>>,
    closed: Cell<bool>,
    /// Cycles and a person's settlements, one at a time in this process, in the order asked for.
    turn: tokio::sync::Mutex<()>,
    /// The cycles, once started.
    cycles: RefCell<Option<Promise<()>>>,
    /// Ends the wait between two cycles.
    stop: AbortController,
}

/// Clones are the same pipeline.
#[derive(Clone)]
pub struct FeedbackPipeline(Rc<Pipeline>);

/// The stages after intake, or `None` while the flag is off. Not started. The run's trusted nodes
/// are bound to this pipeline's batches from here on.
pub fn create_feedback_pipeline(wiring: FeedbackPipelineWiring) -> Option<FeedbackPipeline> {
    let enabled = match &wiring.options.enabled {
        Some(enabled) => enabled(),
        None => feature_enabled("feedback-triggers"),
    };
    if !enabled {
        return None;
    }
    let (fixed_fence, changed) = (wiring.options.fence, wiring.options.changed.clone());
    let wired = Rc::new(Wired::new(wiring));
    let node_source: Rc<dyn AddressFeedbackSource> = Rc::new(NodeSource::of(&wired));
    bind_feedback_nodes(&wired.wiring.orchestrator.executors, node_source.clone());
    Some(FeedbackPipeline(Rc::new(Pipeline {
        wired,
        node_source,
        fixed_fence,
        changed,
        current: RefCell::default(),
        closed: Cell::new(false),
        turn: tokio::sync::Mutex::default(),
        cycles: RefCell::default(),
        stop: AbortController::new(),
    })))
}

impl FeedbackPipeline {
    /// Take or keep the dispatch lease; `false` while another process holds it or polls the store.
    pub async fn hold(&self) -> Result<bool> {
        let pipeline = self.0.clone();
        finish(async move { pipeline.hold().await }).await
    }

    /// One cycle. [`start`](Self::start) runs them; tests call this directly.
    pub async fn cycle(&self) -> Result<FeedbackPipelineCycle> {
        let pipeline = self.0.clone();
        finish(async move { pipeline.cycle().await }).await
    }

    /// Stop one open effect of this workspace's repository, after a cycle in progress
    /// ([`FeedbackPublishingSweep::settle`]). Refused while another process runs the stages.
    pub async fn settle_effect(
        &self,
        repository_id: i64,
        effect: FeedbackOpenEffect,
        authorize: FeedbackAuthorize,
    ) -> Result<FeedbackSettled> {
        let pipeline = self.0.clone();
        finish(async move { pipeline.settle_effect(repository_id, &effect, &authorize).await }).await
    }

    /// Run a cycle now and then one 30 seconds after each, until [`close`](Self::close).
    pub fn start(&self) {
        let pipeline = &self.0;
        if pipeline.closed.get() || pipeline.cycles.borrow().is_some() {
            return;
        }
        let running = pipeline.clone();
        *pipeline.cycles.borrow_mut() = Some(Promise::spawn(async move { running.run().await }));
    }

    /// Stop the cycles, wait for one that is running, and release the lease.
    pub async fn close(&self) {
        let pipeline = self.0.clone();
        pipeline.closed.set(true);
        pipeline.stop.abort_default();
        finish(async move {
            let cycles = pipeline.cycles.borrow().clone();
            if let Some(cycles) = cycles {
                cycles.await;
            }
            let _turn = pipeline.turn.lock().await;
            pipeline.end_tenure().await;
        })
        .await;
    }

    /// The current tenure's stages, after [`hold`](Self::hold); tests drive them one at a time.
    pub fn stages(&self) -> Result<Rc<FeedbackStages>> {
        self.0.stages()
    }

    /// The source the run's trusted nodes read (bound into the orchestrator's executors).
    pub fn node_source(&self) -> Rc<dyn AddressFeedbackSource> {
        self.0.node_source.clone()
    }

    pub fn lanes(&self) -> &Rc<FeedbackLaneStore> {
        &self.0.wired.lanes
    }

    pub fn outbox(&self) -> &FeedbackEffectOutbox {
        &self.0.wired.outbox
    }
}

impl Pipeline {
    fn stages(&self) -> Result<Rc<FeedbackStages>> {
        let current = self.current.borrow();
        let held = current
            .as_ref()
            .ok_or_else(|| fenced("no feedback dispatch tenure is held"))?;
        Ok(held.stages.clone())
    }

    async fn run(self: Rc<Self>) {
        let mut delay = 0;
        loop {
            let waited = tokio::time::sleep(Duration::from_millis(delay));
            if self.stop.signal().race(waited).await.is_err() {
                return;
            }
            if let Err(error) = self.cycle().await {
                let fields = json!({ "error": error.message() });
                self.wired.logger.warn("feedback pipeline cycle failed", fields);
            }
            delay = FEEDBACK_PIPELINE_INTERVAL_MS;
        }
    }

    async fn end_tenure(&self) {
        let ended = self.current.take();
        if let Some(Held { tenure, .. }) = ended {
            tenure.ended.set(true);
            // A lease left behind lapses by itself.
            let _ = tenure.held.release().await;
        }
    }

    /// Whether another live process polls this store: it, not this one, can move the batcher's
    /// cursor.
    async fn polls_elsewhere(&self) -> Result<bool> {
        let Wired { wiring, clock, .. } = &*self.wired;
        let polling = wiring.leases.get(FEEDBACK_INTAKE_LEASE).await?;
        Ok(polling.is_some_and(|polling| polling.holder != wiring.holder && !lapsed(&polling, clock.now())))
    }

    async fn next_fence(&self, held: &HeldLease) -> Result<i64> {
        let wiring = &self.wired.wiring;
        with_ownership(&*wiring.leases, &held.lease(), async || match self.fixed_fence {
            Some(fence) => Ok(fence),
            None => next_feedback_fence(&feedback_fence(&wiring.store_dir)).await,
        })
        .await
    }

    async fn hold(&self) -> Result<bool> {
        if self.closed.get() {
            return Ok(false);
        }
        if self.polls_elsewhere().await? {
            self.end_tenure().await;
            return Ok(false);
        }
        let holds = |held: &Held| held.tenure.is_live();
        if self.current.borrow().as_ref().is_some_and(holds) {
            return Ok(true);
        }
        self.end_tenure().await;
        let wiring = &self.wired.wiring;
        let request = LeaseRequest {
            resource: FEEDBACK_DISPATCH_LEASE.to_owned(),
            holder: wiring.holder.clone(),
            ttl_ms: Some(LEASE_TTL_MS),
            note: Some("feedback dispatch".to_owned()),
        };
        let lease = wiring.leases.acquire(request).await?;
        if !owns_lease(&lease, &wiring.holder) {
            return Ok(false);
        }
        let held = keep_lease(wiring.leases.clone(), lease, KeepLeaseOptions::default());
        let fence = match self.next_fence(&held).await {
            Ok(fence) => fence,
            Err(error) => {
                let _ = held.release().await;
                return Err(error);
            }
        };
        let tenure = Rc::new(Tenure {
            held,
            ended: Cell::new(false),
            outbox_fences: RefCell::default(),
        });
        let stages = Rc::new(self.wired.stages(&tenure, fence));
        let before = self.current.replace(Some(Held { tenure, stages }));
        // Two holds at once each took the lease: only the later tenure writes.
        if let Some(before) = before {
            before.tenure.ended.set(true);
        }
        Ok(true)
    }

    /// What `step` did, or nothing when it failed: its failure is logged, and the rest of the cycle
    /// goes on.
    async fn settled<T>(
        &self,
        what: &str,
        binding: Option<&FeedbackBinding>,
        step: impl Future<Output = Result<Vec<T>>>,
    ) -> Vec<T> {
        step.await.unwrap_or_else(|error| {
            let mut fields = JsonObject::new();
            if let Some(binding) = binding {
                fields.insert("bindingId".to_owned(), json!(binding.binding_id));
                fields.insert("repositoryId".to_owned(), json!(binding.repository_id));
            }
            fields.insert("error".to_owned(), json!(error.message()));
            let logger = &self.wired.logger;
            logger.warn(&format!("feedback {what} failed"), fields.into());
            vec![]
        })
    }

    async fn settle_effect(
        &self,
        repository_id: i64,
        effect: &FeedbackOpenEffect,
        authorize: &FeedbackAuthorize,
    ) -> Result<FeedbackSettled> {
        let _turn = self.turn.lock().await;
        // The turn may have come long after the call: nothing is taken or read for a caller who lost the
        // right to it.
        authorize()?;
        let effect_id = &effect.effect_id;
        if self.closed.get() || !self.hold().await? {
            let message = "another process is running this workspace's feedback triggers";
            return Err(
                OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "effectId": effect_id }))
            );
        }
        let workspace_id = &self.wired.wiring.workspace_id;
        let of_effect = |lane: &FeedbackLane| {
            let ids = lane.active_batch_id.as_deref().map(feedback_effect_ids);
            lane.key.workspace_id == *workspace_id
                && lane.key.repository_id == repository_id
                && ids.is_some_and(|ids| [ids.push, ids.comment].contains(effect_id))
        };
        let Some(lane) = self.wired.lanes.list().await?.into_iter().find(of_effect) else {
            return Err(effect_moved(effect_id));
        };
        let settled = self.stages()?.publishing.settle(&lane.key, effect, authorize).await?;
        let binding = self.wired.binding_of(repository_id).await?;
        if let (Some(binding), Some(changed)) = (binding, &self.changed) {
            let at = self.wired.clock.iso_now();
            changed(&TriggerChange {
                pr_number: Some(lane.key.pr_number),
                ..TriggerChange::new(&binding.binding_id, TriggersChangedParamsKind::Lane, &at)
            });
        }
        Ok(settled)
    }

    async fn cycle(&self) -> Result<FeedbackPipelineCycle> {
        let _turn = self.turn.lock().await;
        if self.closed.get() {
            return Ok(FeedbackPipelineCycle::Closed);
        }
        let Wired { wiring, .. } = &*self.wired;
        let mut listed = wiring.bindings.list().await?;
        listed.retain(|b| b.workspace_id == wiring.workspace_id && b.provider == FeedbackProvider::Github);
        if listed.is_empty() {
            self.end_tenure().await;
            return Ok(FeedbackPipelineCycle::Idle);
        }
        if !self.hold().await? {
            return Ok(FeedbackPipelineCycle::Standby);
        }
        let stages = self.stages()?;
        let (mut sealed, mut dispatched) = (vec![], vec![]);
        // The bindings whose seal or dispatch pass moved a lane.
        let mut moved = vec![];
        let enabled = |binding: &FeedbackBinding| binding.state == FeedbackBindingState::Enabled;
        for binding in listed.iter().filter(|binding| enabled(binding)) {
            let id = &binding.binding_id;
            self.settled("intake", Some(binding), stages.batcher.intake(binding))
                .await;
            let Some(now) = wiring.bindings.get(id).await?.filter(enabled) else {
                continue;
            };
            let seals = self.settled("sealing", Some(&now), stages.batcher.pass(&now)).await;
            let then = wiring.bindings.get(id).await?.filter(enabled);
            let dispatches = match &then {
                Some(then) => {
                    let pass = stages.dispatcher.pass(then);
                    self.settled("dispatch", Some(then), pass).await
                }
                None => vec![],
            };
            if seals.iter().any(seal_moved) || dispatches.iter().any(dispatch_moved) {
                moved.push(id.clone());
            }
            sealed.extend(seals);
            dispatched.extend(dispatches);
        }
        let recovered = self.settled("recovery", None, stages.recovery.sweep()).await;
        let published = self.settled("publishing", None, stages.publishing.sweep()).await;
        if let Some(changed) = &self.changed {
            self.announce(changed, &listed, moved, &recovered, &published);
        }
        Ok(FeedbackPipelineCycle::Ran {
            sealed,
            dispatched,
            recovered,
            published,
        })
    }

    /// What a cycle changed, for `triggers.changed`: a lane a stage wrote, by binding and pull
    /// request.
    fn announce(
        &self,
        changed: &TriggerChangeListener,
        listed: &[FeedbackBinding],
        moved: Vec<String>,
        recovered: &[FeedbackRecoveryOutcome],
        published: &[FeedbackPublishingOutcome],
    ) {
        let at = self.wired.clock.iso_now();
        let lane = |binding_id: &str| TriggerChange::new(binding_id, TriggersChangedParamsKind::Lane, &at);
        for binding_id in &moved {
            changed(&lane(binding_id));
        }
        let recovered = recovered.iter().filter(|o| recovery_moved(o.kind)).map(|o| &o.key);
        let published = published.iter().filter(|o| publishing_moved(&o.kind)).map(|o| &o.key);
        for key in recovered.chain(published) {
            let binding = listed.iter().find(|b| b.repository_id == key.repository_id);
            if let Some(binding) = binding {
                changed(&TriggerChange {
                    pr_number: Some(key.pr_number),
                    ..lane(&binding.binding_id)
                });
            }
        }
    }
}

fn seal_moved(outcome: &FeedbackSealOutcome) -> bool {
    match outcome {
        FeedbackSealOutcome::Waiting => false,
        FeedbackSealOutcome::Sealed(_)
        | FeedbackSealOutcome::Held(_)
        | FeedbackSealOutcome::Emptied
        | FeedbackSealOutcome::Suspended => true,
    }
}

fn dispatch_moved(outcome: &FeedbackDispatchOutcome) -> bool {
    match outcome {
        FeedbackDispatchOutcome::Waiting | FeedbackDispatchOutcome::Pending { .. } => false,
        FeedbackDispatchOutcome::Running { .. }
        | FeedbackDispatchOutcome::Superseded { .. }
        | FeedbackDispatchOutcome::Held { .. }
        | FeedbackDispatchOutcome::Uncertain { .. }
        | FeedbackDispatchOutcome::Suspended { .. } => true,
    }
}

fn recovery_moved(kind: FeedbackRecovered) -> bool {
    match kind {
        FeedbackRecovered::Unchanged | FeedbackRecovered::Skipped => false,
        FeedbackRecovered::Running
        | FeedbackRecovered::Redispatch
        | FeedbackRecovered::Publishing
        | FeedbackRecovered::Superseded
        | FeedbackRecovered::Held(_)
        | FeedbackRecovered::Uncertain(_)
        | FeedbackRecovered::Ended(_) => true,
    }
}

/// A lane whose effects are not settled changed when this sweep wrote on it why.
fn publishing_moved(kind: &FeedbackPublished) -> bool {
    match kind {
        FeedbackPublished::Unchanged | FeedbackPublished::Skipped | FeedbackPublished::Error(_) => false,
        FeedbackPublished::Pending { marked, .. } => *marked,
        FeedbackPublished::Ended | FeedbackPublished::Held(_) => true,
    }
}
