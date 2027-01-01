//! Pause, cancel and inspect as `orrery serve` answers them (#454, #1852): `triggers.setEnabled` over the
//! stores and runs of the production pipeline, and `intake.list` and `intake.get` over its journal and
//! protected payloads.
//!
//! From packages/cli/test/feedback-control-454.test.ts; its case of a binding that changes while the
//! journal is read is in orrery-triggers (`feedback_reads`).

// A run on a checkout of its own is for Linux only.
#![cfg(target_os = "linux")]

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::MethodContext;
use orrery_auth::credentials::CredentialStore;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, json};
use orrery_core::features::only_features;
use orrery_js::json::from_value;
use orrery_model::{
    FeedbackBinding, FeedbackBindingPrincipal, FeedbackBindingState, FeedbackEffectIntent, FeedbackEventKind,
    FeedbackEventState, FeedbackLaneState, FeedbackReasonCode, MutationActor, OrreryEventPayload, RunStatus,
};
use orrery_protocol::generated::TriggersChangedParamsKind;
use orrery_protocol::generated::intake::{IntakeListParams, IntakePayloadView};
use orrery_protocol::generated::triggers::{
    TriggersSetEnabledParams, TriggersSetEnabledResult, TriggersSettleEffectParams, TriggersSettleEffectResult,
    TriggersSettleEffectResultKind, TriggersSettleEffectResultOutcome, TriggersSettleEffectResultSettledBy,
};
use orrery_run::orchestrator::{CancelGuard, Orchestrator as _, StartRunOptions};
use orrery_store::EffectState;
use orrery_triggers::feedback_control::{FeedbackControlWiring, TriggerRuns, feedback_control};
use orrery_triggers::intake_model::IntakeModel;
use orrery_triggers::publish::publication::{FeedbackAuthorize, FeedbackOpenEffect};
use orrery_triggers::triggers_control::{
    BindingChange, TriggerBindings, TriggerCancelOutcome, TriggerNotCancelled, TriggersControl,
};
use pretty_assertions::assert_eq;

use crate::daemon::{At, FeedbackDaemon, FeedbackDaemonOptions};
use crate::reads::snapshot;
use crate::session::ScriptedEdit;
use crate::world::{BINDING_ID, FeedbackWorld, WORKFLOW_ID};

/// A daemon whose first cycle has baselined and enabled the binding.
async fn open(agent: ScriptedEdit, at: Option<At>) -> (FeedbackWorld, FeedbackDaemon) {
    let world = FeedbackWorld::new().await;
    let options = FeedbackDaemonOptions {
        fence: Some(1),
        agent,
        at,
        ..FeedbackDaemonOptions::default()
    };
    let daemon = FeedbackDaemon::open(&world, options).await;
    daemon.cycle().await;
    (world, daemon)
}

/// One admitted run whose agent is in its turn (the run reads `waiting` on it) and stays there.
struct Running {
    daemon: FeedbackDaemon,
    run_id: String,
    _world: FeedbackWorld,
}

impl Running {
    async fn open() -> Self {
        let (at_agent, waiting) = Promise::with_resolver();
        let at: At = Rc::new(move |point| {
            if point == "agent-waiting" {
                waiting.resolve(());
            }
        });
        let (world, daemon) = open(ScriptedEdit::Wait, Some(at)).await;
        world.review("CHANGES_REQUESTED", "Handle the empty list.", &[]);
        daemon.intake.tick().await.unwrap();
        daemon.pipeline.cycle().await.unwrap();
        daemon.advance(120_000);
        daemon.pipeline.cycle().await.unwrap();
        in_time(at_agent).await;
        let run_id = daemon.runs().await[0].id.clone();
        Running {
            daemon,
            run_id,
            _world: world,
        }
    }

    async fn status(&self) -> RunStatus {
        let orchestrator = &self.daemon.app.orchestrator;
        orchestrator.get_summary(&self.run_id).await.unwrap().status
    }

    /// The principals that the run's own record says cancelled it.
    async fn cancelled_by(&self) -> Vec<Option<String>> {
        let events = self.daemon.app.orchestrator.stores().events.read(&self.run_id).await;
        let cancelled = events.unwrap().into_iter().filter_map(|event| match event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => Some(cancelled.actor.map(|actor| actor.principal_id)),
            _ => None,
        });
        cancelled.collect()
    }

    fn not_cancelled(&self, reason: &str) -> TriggerCancelOutcome {
        TriggerCancelOutcome {
            cancelled: vec![],
            not_cancelled: vec![TriggerNotCancelled {
                run_id: self.run_id.clone(),
                reason: reason.to_owned(),
            }],
        }
    }

    /// Closing waits for what runs, so that is ended first, whatever the test got to.
    async fn close(self) {
        let orchestrator = &self.daemon.app.orchestrator;
        orchestrator.cancel(&self.run_id, None, None, None).await.unwrap();
        self.daemon.close().await;
    }
}

async fn in_time<T>(work: impl Future<Output = T>) -> T {
    let ended = tokio::time::timeout(Duration::from_secs(60), work).await;
    ended.expect("an answer within a minute")
}

async fn set(
    wiring: &FeedbackControlWiring,
    revision: i64,
    enabled: bool,
    cancel: bool,
) -> Result<TriggersSetEnabledResult> {
    let control = TriggersControl::new(feedback_control(wiring.clone()).source);
    let params = TriggersSetEnabledParams {
        binding_id: BINDING_ID.to_owned(),
        revision,
        enabled,
        cancel: cancel.then_some(true),
    };
    control.set_enabled(&params).await
}

async fn cancel(wiring: FeedbackControlWiring, binding: &FeedbackBinding, run_id: &str) -> TriggerCancelOutcome {
    let cancel_runs = feedback_control(wiring).source.cancel_runs.unwrap();
    cancel_runs(binding.clone(), vec![run_id.to_owned()]).await.unwrap()
}

/// The engine's runs, with something that happens when one is asked for.
struct Meanwhile {
    runs: Rc<dyn TriggerRuns>,
    /// Before the first answer to whether a run has ended.
    reading: RefCell<Option<LocalBoxFuture<'static, ()>>>,
    /// In place of the first cancel.
    cancelling: RefCell<Option<LocalBoxFuture<'static, ()>>>,
    cancels: Cell<usize>,
}

impl Meanwhile {
    fn new(runs: &Rc<dyn TriggerRuns>) -> Self {
        Meanwhile {
            runs: runs.clone(),
            reading: RefCell::default(),
            cancelling: RefCell::default(),
            cancels: Cell::new(0),
        }
    }
}

#[async_trait(?Send)]
impl TriggerRuns for Meanwhile {
    async fn started_by(&self, run_id: &str) -> Result<Option<String>> {
        self.runs.started_by(run_id).await
    }
    async fn has_ended(&self, run_id: &str) -> Result<bool> {
        let meanwhile = self.reading.take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
        self.runs.has_ended(run_id).await
    }
    async fn cancel(&self, run_id: &str, actor: MutationActor, guard: CancelGuard) -> Result<()> {
        self.cancels.set(self.cancels.get() + 1);
        let instead = self.cancelling.take();
        match instead {
            Some(instead) => {
                instead.await;
                Ok(())
            }
            None => self.runs.cancel(run_id, actor, guard).await,
        }
    }
    async fn was_cancelled_by(&self, run_id: &str, principal_id: &str) -> Result<bool> {
        self.runs.was_cancelled_by(run_id, principal_id).await
    }
}

/// A store in which the binding names another credential.
struct Replaced(FeedbackBinding);

#[async_trait(?Send)]
impl TriggerBindings for Replaced {
    async fn get(&self, _: &str) -> Result<Option<FeedbackBinding>> {
        let FeedbackBindingPrincipal { id, .. } = self.0.principal.clone().unwrap();
        Ok(Some(FeedbackBinding {
            principal: Some(FeedbackBindingPrincipal {
                id,
                credential_id: "cred_other".to_owned(),
            }),
            ..self.0.clone()
        }))
    }
    async fn update(&self, _: &str, _: i64, _: BindingChange) -> Result<FeedbackBinding> {
        Err(OrreryError::plain("not used"))
    }
}

#[tokio::test(flavor = "local")]
async fn pauses_and_leaves_the_run_alone_then_cancels_it_from_the_paused_trigger_and_the_lane_is_held() {
    let _flags = only_features(&["feedback-triggers"]);
    let running = Running::open().await;
    let (daemon, run_id) = (&running.daemon, &running.run_id);
    let FeedbackBinding { revision, .. } = daemon.binding().await;

    let paused = set(&daemon.control, revision, false, false).await.unwrap();
    assert_eq!(
        (paused.state, paused.revision),
        (FeedbackBindingState::Disabled, revision + 1)
    );
    assert_eq!((paused.cancelled, paused.not_cancelled), (vec![], vec![]));
    assert_eq!(running.status().await, RunStatus::Waiting);
    let is_binding = |kind| matches!(kind, TriggersChangedParamsKind::Binding);
    let announced =
        (daemon.changes.borrow().iter()).any(|change| change.binding_id == BINDING_ID && is_binding(change.kind));
    assert!(announced, "{:?}", daemon.changes.borrow());

    let cancelled = set(&daemon.control, revision + 1, false, true).await.unwrap();
    assert_eq!(
        (cancelled.state, cancelled.revision),
        (FeedbackBindingState::Disabled, revision + 1)
    );
    assert_eq!(
        (cancelled.cancelled, cancelled.not_cancelled),
        (vec![run_id.clone()], vec![])
    );
    daemon.settle_runs().await;
    assert_eq!(running.status().await, RunStatus::Cancelled);
    let principal = daemon.binding().await.principal.unwrap();
    assert_eq!(running.cancelled_by().await, [Some(principal.id)]);

    // The sweeps run for a paused binding too: nothing is published, and the lane says why.
    daemon.pipeline.cycle().await.unwrap();
    daemon.pipeline.cycle().await.unwrap();
    let lane = daemon.lanes.get(&daemon.key()).await.unwrap().unwrap();
    assert_eq!(lane.state, FeedbackLaneState::Held);
    assert_eq!(lane.reason, Some(FeedbackReasonCode::RunInterrupted));
    // Nothing is left to cancel, and saying so is not an error.
    let again = set(&daemon.control, revision + 1, false, true).await.unwrap();
    assert_eq!((again.cancelled, again.not_cancelled), (vec![], vec![]));

    let resumed = set(&daemon.control, revision + 1, true, false).await.unwrap();
    assert_eq!(resumed.state, FeedbackBindingState::Enabled);
    running.close().await;
}

#[tokio::test(flavor = "local")]
async fn pauses_and_cancels_in_one_call_and_refuses_a_revision_the_binding_has_moved_past() {
    let _flags = only_features(&["feedback-triggers"]);
    let running = Running::open().await;
    let daemon = &running.daemon;
    let FeedbackBinding { revision, .. } = daemon.binding().await;
    let refused = set(&daemon.control, revision - 1, false, true).await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale), "{refused}");
    assert_eq!(running.status().await, RunStatus::Waiting);
    let cancelled = set(&daemon.control, revision, false, true).await.unwrap();
    assert_eq!(cancelled.state, FeedbackBindingState::Disabled);
    assert_eq!(
        (cancelled.cancelled, cancelled.not_cancelled),
        (vec![running.run_id.clone()], vec![])
    );
    daemon.settle_runs().await;
    assert_eq!(running.status().await, RunStatus::Cancelled);
    running.close().await;
}

#[tokio::test(flavor = "local")]
async fn keeps_the_pause_and_names_the_run_it_could_not_cancel_once_the_triggers_credential_is_revoked() {
    let _flags = only_features(&["feedback-triggers"]);
    let running = Running::open().await;
    let daemon = &running.daemon;
    let FeedbackBinding {
        revision, principal, ..
    } = daemon.binding().await;
    revoke(daemon.auth.credentials.clone(), principal).await;
    let paused = set(&daemon.control, revision, false, true).await.unwrap();
    assert_eq!(
        (paused.state, paused.cancelled),
        (FeedbackBindingState::Disabled, vec![])
    );
    let [refused] = &paused.not_cancelled[..] else {
        panic!("{:?}", paused.not_cancelled);
    };
    assert_eq!(
        (&refused.run_id, &*refused.reason),
        (&running.run_id, "principal-revoked")
    );
    assert_eq!(running.status().await, RunStatus::Waiting);
    running.close().await;
}

async fn revoke(credentials: Rc<CredentialStore>, principal: Option<FeedbackBindingPrincipal>) {
    credentials.revoke(&principal.unwrap().credential_id).await.unwrap();
}

/// The grant is good when the request begins and goes while the run's state is being read.
#[tokio::test(flavor = "local")]
async fn stops_a_cancel_already_under_way_when_the_triggers_credential_is_replaced_or_revoked() {
    let _flags = only_features(&["feedback-triggers"]);
    let running = Running::open().await;
    let daemon = &running.daemon;
    let binding = daemon.binding().await;
    for is_replaced in [true, false] {
        let mut wiring = daemon.control.clone();
        let mut runs = Meanwhile::new(&wiring.runs);
        if is_replaced {
            wiring.bindings = Rc::new(Replaced(binding.clone()));
        } else {
            let revoked = revoke(daemon.auth.credentials.clone(), binding.principal.clone());
            runs.reading = RefCell::new(Some(Box::pin(revoked)));
        }
        let runs = Rc::new(runs);
        wiring.runs = runs.clone();
        let outcome = cancel(wiring, &binding, &running.run_id).await;
        assert_eq!(outcome, running.not_cancelled("principal-revoked"));
        // The engine was asked, and what stopped it is the check just before it acts.
        assert_eq!(runs.cancels.get(), 1);
        assert_eq!(running.status().await, RunStatus::Waiting);
        assert_eq!(running.cancelled_by().await, []);
    }
    running.close().await;
}

#[tokio::test(flavor = "local")]
async fn answers_cancelled_only_for_a_run_its_own_record_says_the_trigger_cancelled() {
    let _flags = only_features(&["feedback-triggers"]);
    let running = Running::open().await;
    let daemon = &running.daemon;
    let binding = daemon.binding().await;
    let instead = |instead: LocalBoxFuture<'static, ()>| {
        let mut wiring = daemon.control.clone();
        let mut runs = Meanwhile::new(&wiring.runs);
        runs.cancelling = RefCell::new(Some(instead));
        wiring.runs = Rc::new(runs);
        wiring.confirm_ms = Some(0);
        wiring
    };
    // Asked, and still going: requested, not cancelled.
    let outcome = cancel(instead(Box::pin(async {})), &binding, &running.run_id).await;
    assert_eq!(outcome, running.not_cancelled("cancel-requested"));
    // It ended without the trigger's cancel between the read and the call, which then does nothing.
    let (orchestrator, run_id) = (daemon.app.orchestrator.clone(), running.run_id.clone());
    let ended = async move {
        let reason = Some("someone else".to_owned());
        orchestrator.cancel(&run_id, reason, None, None).await.unwrap();
        while orchestrator.get_summary(&run_id).await.unwrap().status != RunStatus::Cancelled {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let outcome = in_time(cancel(instead(Box::pin(ended)), &binding, &running.run_id)).await;
    assert_eq!(outcome, running.not_cancelled("run-ended"));
    assert_eq!(running.cancelled_by().await, [None]);
    running.close().await;
}

#[tokio::test(flavor = "local")]
async fn never_cancels_a_run_the_triggers_principal_did_not_start() {
    let _flags = only_features(&["feedback-triggers"]);
    let (_world, daemon) = open(ScriptedEdit::Edit, None).await;
    let orchestrator = &daemon.app.orchestrator;
    let options = StartRunOptions {
        workflow_id: Some(WORKFLOW_ID.to_owned()),
        ..StartRunOptions::default()
    };
    let run_id = orchestrator.start_run(options, None).await.unwrap();
    let outcome = cancel(daemon.control.clone(), &daemon.binding().await, &run_id).await;
    let not_owned = TriggerNotCancelled {
        run_id: run_id.clone(),
        reason: "run-not-owned".to_owned(),
    };
    assert_eq!((outcome.cancelled, outcome.not_cancelled), (vec![], vec![not_owned]));
    let status = orchestrator.get_summary(&run_id).await.unwrap().status;
    assert_ne!(status, RunStatus::Cancelled);
    daemon.close().await;
}

/// `triggers.settleEffect` as `serve` answers it once its pipeline runs, or, without `daemon`'s, before.
async fn settle(daemon: &FeedbackDaemon, attached: bool, effect_id: &str, reason: &str) -> Settled {
    let control = feedback_control(daemon.control.clone());
    if attached {
        control.attach_settle(&daemon.pipeline);
    }
    let params = TriggersSettleEffectParams {
        binding_id: BINDING_ID.to_owned(),
        effect_id: effect_id.to_owned(),
        reason: reason.to_owned(),
    };
    TriggersControl::new(control.source)
        .settle_effect(&params, Rc::new(|| Ok(())))
        .await
}

type Settled = Result<TriggersSettleEffectResult>;

#[track_caller]
fn refused_as(settled: Settled, code: ErrorCode) {
    let refused = settled.unwrap_err();
    assert!(refused.is(code), "{refused}");
}

#[tokio::test(flavor = "local")]
async fn stops_a_comment_nobody_can_confirm_and_the_pull_request_takes_feedback_again() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let posts = Rc::new(Cell::new(0));
    let posted = posts.clone();
    let options = FeedbackDaemonOptions {
        fence: Some(1),
        lose_comment: Some(Rc::new(move || posted.replace(posted.get() + 1) == 0)),
        ..FeedbackDaemonOptions::default()
    };
    let daemon = FeedbackDaemon::open(&world, options).await;
    daemon.cycle().await;
    world.review("CHANGES_REQUESTED", "Handle the empty list.", &[]);
    daemon.cycle().await;
    let lane = daemon.lanes.get(&daemon.key()).await.unwrap().unwrap();
    let uncertain = Some(FeedbackReasonCode::EffectUncertain);
    assert_eq!((lane.state, lane.reason), (FeedbackLaneState::Publishing, uncertain));
    let views = daemon.outbox.list(&daemon.outbox_id).await.unwrap();
    let open: Vec<_> = views.iter().filter(|view| view.state.is_open()).collect();
    let [FeedbackEffectIntent::Comment(comment)] = open.iter().map(|view| &view.intent).collect::<Vec<_>>()[..] else {
        panic!("{open:?}");
    };
    let effect_id = &comment.effect_id;

    // Another reason, or another effect, is not what the person was shown: nothing is written.
    let stale = ErrorCode::RevisionStale;
    refused_as(
        settle(&daemon, true, effect_id, "verify-provisional").await,
        stale.clone(),
    );
    refused_as(
        settle(&daemon, true, "comment-unknown", "effect-uncertain").await,
        stale.clone(),
    );
    let view = daemon.outbox.get(&daemon.outbox_id, effect_id).await.unwrap().unwrap();
    assert_eq!(view.state, EffectState::Uncertain);

    // Behind a cycle in progress, a caller who lost the right to it by then stops nothing.
    world.github.clear_requests();
    let github = world.github.clone();
    let revoked: FeedbackAuthorize = Rc::new(move || {
        // The cycle before it has read GitHub by now.
        let why = match github.requests().len() {
            0 => "asked too early",
            _ => "revoked while it waited",
        };
        Err(OrreryError::plain(why))
    });
    let shown = FeedbackOpenEffect {
        effect_id: effect_id.clone(),
        reason: "effect-uncertain".to_owned(),
    };
    let (repository_id, pipeline) = (daemon.key().repository_id, &daemon.pipeline);
    let stop = pipeline.settle_effect(repository_id, shown, revoked);
    let (cycle, refused) = tokio::join!(pipeline.cycle(), stop);
    cycle.unwrap();
    assert_eq!(refused.unwrap_err().message(), "revoked while it waited");
    let view = daemon.outbox.get(&daemon.outbox_id, effect_id).await.unwrap().unwrap();
    assert_eq!(view.state, EffectState::Uncertain);

    daemon.changes.borrow_mut().clear();
    assert_eq!(
        settle(&daemon, true, effect_id, "effect-uncertain").await.unwrap(),
        TriggersSettleEffectResult {
            binding_id: BINDING_ID.to_owned(),
            effect_id: effect_id.clone(),
            settled_by: TriggersSettleEffectResultSettledBy::Person,
            kind: TriggersSettleEffectResultKind::Comment,
            outcome: TriggersSettleEffectResultOutcome::Failed,
            reason: Some("settled-by-person".to_owned()),
        }
    );
    {
        let changes = daemon.changes.borrow();
        let [change] = &changes[..] else {
            panic!("{changes:?}");
        };
        assert_eq!(change.kind, TriggersChangedParamsKind::Lane);
        assert_eq!(
            (&*change.binding_id, change.pr_number),
            (BINDING_ID, Some(world.pr_number))
        );
    }
    let after = daemon.lanes.get(&daemon.key()).await.unwrap().unwrap();
    assert_eq!(after.active_batch_id, None);
    // The comment was never sent again.
    assert_eq!(posts.get(), 1);
    refused_as(settle(&daemon, true, effect_id, "effect-uncertain").await, stale);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn refuses_to_settle_while_another_process_runs_the_triggers_or_none_does_here() {
    let _flags = only_features(&["feedback-triggers"]);
    let (world, daemon) = open(ScriptedEdit::Edit, None).await;
    let options = FeedbackDaemonOptions {
        fence: Some(2),
        holder: Some("other".to_owned()),
        ..FeedbackDaemonOptions::default()
    };
    let second = FeedbackDaemon::open(&world, options).await;
    let (push, reason) = ("push-1", "effect-uncertain");
    refused_as(settle(&second, true, push, reason).await, ErrorCode::NotSupported);
    refused_as(settle(&daemon, true, push, reason).await, ErrorCode::RevisionStale);
    refused_as(settle(&daemon, false, push, reason).await, ErrorCode::NotSupported);
    second.close().await;
    daemon.close().await;
    // Nor by a pipeline that is closed.
    refused_as(settle(&daemon, true, push, reason).await, ErrorCode::NotSupported);
}

#[tokio::test(flavor = "local")]
async fn does_not_find_a_binding_of_another_workspace_and_changes_nothing_in_it() {
    let _flags = only_features(&["feedback-triggers"]);
    let (_world, daemon) = open(ScriptedEdit::Edit, None).await;
    let elsewhere = FeedbackControlWiring {
        workspace_id: "ws_other".to_owned(),
        ..daemon.control.clone()
    };
    let before = daemon.binding().await;
    let refused = set(&elsewhere, before.revision, false, false).await.unwrap_err();
    assert!(refused.is(ErrorCode::TriggerNotFound), "{refused}");
    let bindings = feedback_control(elsewhere).source.bindings;
    let disabled = Box::new(|binding| {
        Ok(FeedbackBinding {
            state: FeedbackBindingState::Disabled,
            ..binding
        })
    });
    let refused = bindings.update(BINDING_ID, before.revision, disabled).await;
    let refused = refused.unwrap_err();
    assert!(refused.is(ErrorCode::TriggerNotFound), "{refused}");
    assert_eq!(daemon.binding().await, before);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn pages_what_the_trigger_has_seen_answers_a_reviews_text_and_writes_nothing() {
    let _flags = only_features(&["feedback-triggers"]);
    let (world, daemon) = open(ScriptedEdit::Nothing, None).await;
    world.review("CHANGES_REQUESTED", "Handle the empty list.", &["This line."]);
    daemon.intake.tick().await.unwrap();

    let before = snapshot(Path::new(&world.config_dir));
    let intake = IntakeModel::new(daemon.reads.intake(), Rc::new(|_| true), None);
    let page = |after, limit| IntakeListParams {
        binding_id: BINDING_ID.to_owned(),
        after,
        limit,
    };
    let first = intake.list(&page(None, Some(1))).await.unwrap();
    assert_eq!(first.events.len(), 1);
    let rest = intake.list(&page(first.next, None)).await.unwrap();
    assert_eq!((first.next.is_some(), rest.next), (true, None));
    let events = [first.events, rest.events].concat();
    let mut seen: Vec<_> = events
        .iter()
        .map(|event| (event.kind, event.state, event.has_payload))
        .collect();
    seen.sort_by_key(|(kind, ..)| kind.as_str());
    let accepted = FeedbackEventState::Accepted;
    let (review, comment) = (FeedbackEventKind::Review, FeedbackEventKind::ReviewComment);
    assert_eq!(seen, [(review, accepted, true), (comment, accepted, true)]);

    let nobody = MethodContext::default();
    for (kind, body, path, line) in [
        (review, "Handle the empty list.", None, None),
        (comment, "This line.", Some("src.txt"), Some(1)),
    ] {
        let event = events.iter().find(|event| event.kind == kind).unwrap();
        let params = json!({ "bindingId": BINDING_ID, "eventId": event.event_id, "payload": true });
        let got = intake.get(&from_value(params).unwrap(), &nobody).await.unwrap();
        let Some(IntakePayloadView::Present(text)) = got.payload else {
            panic!("{:?}", got.payload);
        };
        assert_eq!((&*text.body, text.path.as_deref(), text.line), (body, path, line));
    }
    assert_eq!(snapshot(Path::new(&world.config_dir)), before);
    daemon.close().await;
}
