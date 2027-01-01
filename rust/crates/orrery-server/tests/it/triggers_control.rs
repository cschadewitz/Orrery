//! `triggers.setEnabled` and the run summary's `trigger` (#1852, protocol 2.81) through the real
//! transport and guard: pause and resume at the revision the caller read, on the binding store's
//! rules, a suspension never replaced by a pause, `cancel` only where the daemon can cancel, only
//! after the binding is paused and only of the runs it held then, with a resume racing both;
//! an effect left open settled for the reason the caller was shown (#454, 2.180);
//! `triggers.manage` and nothing less, an audit record naming the binding, and provenance only from a
//! dispatch intent. Synthetic ids only. (packages/daemon/test/triggers-control-1852.test.ts)

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, SubscriptionSource};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::features::only_features;
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::from_value;
use orrery_model::{
    FeedbackBinding, FeedbackBindingState, FeedbackEffectOutcomeKind, FeedbackEffectOutcomePush, FeedbackReasonCode,
};
use orrery_protocol::generated::runs::{RUNS_GET_RESULT_SCHEMA, RUNS_LIST_RESULT_SCHEMA};
use orrery_protocol::generated::triggers::{TRIGGERS_SET_ENABLED_RESULT_SCHEMA, TRIGGERS_SETTLE_EFFECT_RESULT_SCHEMA};
use orrery_reads::read_model::ReadModel;
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl, SessionFactory, SessionOrigin};
use orrery_server::methods::TriggerSources;
use orrery_store::{FileFeedbackBindingStore, memory_stores};
use orrery_testkit::assert_includes;
use orrery_triggers::publish::publication::{FeedbackOpenEffect, FeedbackSettled, FeedbackSettledBy};
use orrery_triggers::triggers_control::{
    CancelRuns, HeldRuns, SettleEffect, TriggerCancelOutcome, TriggerHeldRun, TriggerNotCancelled,
    TriggersControlSource,
};
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

use crate::support::{TokenAuth, hello, rpc_as, run, sources};
use crate::triggers_fixture::{
    FakeTriggerRecords, FakeTriggers, Gate, Served, batch, binding, digest, dispatch, result,
};

/// Opens no session.
struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

/// An engine over stores in memory, with the logs of packages/daemon/test/fixture.ts that tell its
/// runs apart: a parent and its finished child, one parked on a gate, one that nothing drives and one
/// that failed.
async fn engine_with_runs() -> Rc<Orchestrator> {
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let mut options = OrchestratorOptions::new(
        memory_stores(Some(shared.clone())),
        Rc::new(AgentRegistry::new(shared.clone())),
        Rc::default(),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    options.clock = Some(shared);
    let engine = Orchestrator::new(options);
    let created = |workflow_id: &str| {
        json!({
            "workflowId": workflow_id,
            "workflowVersion": "2",
            "workspace": { "hostId": "local", "cwd": "/work/orrery", "repo": "orrery", "branch": "main" },
            "vars": {},
        })
    };
    let mut child = created("sdlc-item");
    child["parentRunId"] = json!("run-parent");
    child["parentStepRunId"] = json!("s-fan");
    let step =
        |id: &str, node: &str, kind: &str| json!({ "stepRunId": id, "nodeId": node, "nodeType": kind, "attempt": 1 });
    let started = |id: &str| json!({ "stepRunId": id, "inputArtifactIds": [] });
    let spawned = json!({ "stepRunId": "s-fan", "childRunId": "run-child-ok", "branch": "auth-ui" });
    let question = json!({
        "stepRunId": "s-gate",
        "requestId": "hi-1",
        "kind": "decision",
        "question": "Ship the rollout?",
        "options": [{ "id": "approve", "label": "Approve and ship" }, { "id": "hold", "label": "Hold for now" }],
        "context": {},
    });
    let waiting = json!({ "stepRunId": "s-gate", "on": "human-input", "detail": "hi-1" });
    let timeout = json!({ "error": { "code": "STEP_TIMEOUT", "message": "the build never finished" } });
    for (run_id, kind, payload) in [
        ("run-parent", "run.created", created("sdlc")),
        ("run-parent", "run.started", json!({})),
        ("run-parent", "step.scheduled", step("s-fan", "fanout", "parallel")),
        ("run-parent", "step.started", started("s-fan")),
        ("run-parent", "child.spawned", spawned),
        ("run-child-ok", "run.created", child),
        ("run-child-ok", "run.started", json!({})),
        (
            "run-child-ok",
            "run.completed",
            json!({ "outcome": "success", "message": "done" }),
        ),
        ("run-gate", "run.created", created("sdlc")),
        ("run-gate", "run.started", json!({})),
        ("run-gate", "step.scheduled", step("s-gate", "approve", "gate")),
        ("run-gate", "step.started", started("s-gate")),
        ("run-gate", "human.requested", question),
        ("run-gate", "step.waiting", waiting),
        ("run-gate", "run.paused", json!({ "reason": "human input" })),
        ("run-lost", "run.created", created("sdlc")),
        ("run-lost", "run.started", json!({})),
        ("run-old", "run.created", created("nightly")),
        ("run-old", "run.started", json!({})),
        ("run-old", "run.failed", timeout),
    ] {
        clock.advance(1000);
        let event = from_value(json!({ "type": kind, "runId": run_id, "payload": payload })).unwrap();
        engine.stores().events.append(event).await.unwrap();
    }
    engine
}

#[derive(Default)]
struct ControlOptions {
    held: Option<HeldRuns>,
    cancel: Option<CancelRuns>,
    settle: Option<SettleEffect>,
    read_only: bool,
}

struct Setup {
    served: Served,
    store: Rc<FileFeedbackBindingStore>,
    owner: String,
    viewer: String,
    reader: String,
    /// The id of the batch `run-gate` was admitted for.
    batch_id: String,
    _config: tempfile::TempDir,
}

impl Setup {
    async fn new(options: ControlOptions) -> Self {
        let config = tempfile::tempdir().unwrap();
        let store = Rc::new(FileFeedbackBindingStore::for_config_dir(
            config.path().to_str().unwrap(),
        ));
        for bound in [
            json!({ "revision": 1 }),
            json!({
                "bindingId": "fb_enrolling",
                "repositoryId": 7003,
                "revision": 1,
                "state": "enrolling",
                "baseline": null,
            }),
            json!({
                "bindingId": "fb_profile",
                "repositoryId": 7004,
                "revision": 1,
                "state": "suspended",
                "reason": "profile-changed",
            }),
        ] {
            store.create(binding(bound)).await.unwrap();
        }
        // The gate run was admitted for a batch; the other runs were not, whatever they look like.
        let sealed = batch(42, 1, "1");
        let receipt = json!({ "operationId": "op-1", "admissionId": "adm-1", "runId": "run-gate" });
        let reads = FakeTriggers::new(FakeTriggerRecords {
            bindings: vec![binding(json!({}))],
            dispatches: vec![dispatch(&sealed, receipt)],
            batches: vec![sealed],
            ..FakeTriggerRecords::default()
        });

        let engine: Rc<dyn OrchestratorControl> = engine_with_runs().await;
        let source = EngineSource::new(engine.clone());
        let auth = TokenAuth::new();
        let policy = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(auth.audit.clone()),
            ..TokenAuthOptions::new(auth.credentials.clone(), OwnershipStore::in_memory(), source.clone())
        });
        let model = Rc::new(ReadModel::new(engine.clone(), None));
        let mut sources = sources();
        sources.reads = Some(model.clone());
        sources.source = Some(source as Rc<dyn SubscriptionSource>);
        if !options.read_only {
            sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator: engine,
                reads: model,
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })));
        }
        let triggers = TriggerSources {
            reads: Some(reads),
            intake: None,
            control: Some(TriggersControlSource {
                bindings: store.clone(),
                held_runs: options.held,
                cancel_runs: options.cancel,
                settle_effect: options.settle,
            }),
        };
        let served = Served::with(auth, policy, sources, triggers).await;
        Setup {
            owner: served.preset("laptop", PresetName::Owner).await,
            viewer: served.preset("viewer", PresetName::Viewer).await,
            reader: served.issue("reader", &[Permission::TriggersRead]).await.token,
            served,
            store,
            batch_id: digest("1"),
            _config: config,
        }
    }

    /// `triggers.setEnabled`, as the owner.
    async fn set(&self, params: Json) -> Json {
        self.served.call(&self.owner, "triggers.setEnabled", params).await
    }

    async fn stored(&self, binding_id: &str) -> FeedbackBinding {
        self.store.get(binding_id).await.unwrap().unwrap()
    }

    /// The state and the revision `fb_widgets` is stored at.
    async fn widgets(&self) -> (FeedbackBindingState, i64) {
        let widgets = self.stored("fb_widgets").await;
        (widgets.state, widgets.revision)
    }

    async fn close(self) {
        self.served.daemon.close().await.unwrap();
    }
}

fn widgets(revision: i64, enabled: bool) -> Json {
    json!({ "bindingId": "fb_widgets", "revision": revision, "enabled": enabled })
}

/// Pause `fb_widgets`, read at `revision`, and cancel what it holds.
fn cancelling(revision: i64) -> Json {
    json!({ "bindingId": "fb_widgets", "revision": revision, "enabled": false, "cancel": true })
}

fn held_by(run_id: &str, binding_revision: i64, binding_id: &str) -> TriggerHeldRun {
    TriggerHeldRun {
        run_id: run_id.to_owned(),
        binding_id: binding_id.to_owned(),
        batch_id: digest("1"),
        binding_revision,
    }
}

fn held(run_id: &str, binding_revision: i64) -> TriggerHeldRun {
    held_by(run_id, binding_revision, "fb_widgets")
}

/// Always these runs.
fn holds(runs: Vec<TriggerHeldRun>) -> Option<HeldRuns> {
    Some(Rc::new(move |_| {
        let runs = runs.clone();
        Box::pin(async move { Ok(runs) })
    }))
}

/// What a canceller was asked, each call's run ids.
type Asked = Rc<RefCell<Vec<Vec<String>>>>;

/// Cancels whatever it is asked to, once `gate` lets it, and lists it in `asked`.
fn cancels_all(asked: &Asked, gate: Option<Gate>) -> Option<CancelRuns> {
    let asked = asked.clone();
    Some(Rc::new(move |_, run_ids| {
        asked.borrow_mut().push(run_ids.clone());
        let gate = gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.pass().await;
            }
            Ok(TriggerCancelOutcome {
                cancelled: run_ids,
                not_cancelled: Vec::new(),
            })
        })
    }))
}

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_includes(answer, json!({ "ok": false, "error": { "code": code } }));
}

/// At the revision the caller read, and a repeat changes nothing.
#[test]
fn pauses_and_resumes_a_binding() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let paused = ctx.set(widgets(1, false)).await;
        assert_eq!(
            *result(&paused, &TRIGGERS_SET_ENABLED_RESULT_SCHEMA),
            json!({
                "bindingId": "fb_widgets",
                "revision": 2,
                "state": "disabled",
                "cancelled": [],
                "notCancelled": [],
            })
        );
        assert_eq!(ctx.widgets().await, (FeedbackBindingState::Disabled, 2));
        let again = ctx.set(widgets(2, false)).await;
        assert_includes(&again["result"], json!({ "revision": 2 }));
        let resumed = ctx.set(widgets(2, true)).await;
        assert_includes(&resumed["result"], json!({ "revision": 3, "state": "enabled" }));
        {
            let records = ctx.served.auth.audit.records.borrow();
            let mut changes = records
                .iter()
                .filter(|record| record.operation.as_deref() == Some("triggers.setEnabled"));
            let named = |record: &orrery_auth::audit::AuditRecord| {
                let target = record.target.as_ref().unwrap();
                target.len() == 1 && target["bindingId"] == "fb_widgets"
            };
            assert!(changes.any(named));
        }
        ctx.close().await;
    });
}

#[test]
fn refuses_a_revision_the_binding_has_moved_past_writing_nothing() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        ctx.set(widgets(1, false)).await;
        // A retry of the same old request after a resume must not pause again.
        ctx.set(widgets(2, true)).await;
        let retried = ctx.set(widgets(1, false)).await;
        refused(&retried, "REVISION_STALE");
        assert_includes(
            &retried["error"]["details"],
            json!({ "revision": 3, "state": "enabled" }),
        );
        assert_eq!(ctx.widgets().await, (FeedbackBindingState::Enabled, 3));
        let unread = ctx.set(json!({ "bindingId": "fb_widgets", "enabled": false })).await;
        assert_eq!(unread["ok"], json!(false));
        ctx.close().await;
    });
}

#[test]
fn keeps_the_stores_rules() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let enrolling = json!({ "bindingId": "fb_enrolling", "revision": 1, "enabled": true });
        refused(&ctx.set(enrolling).await, "CONFIG_INVALID");
        let unknown = json!({ "bindingId": "fb_nope", "revision": 1, "enabled": false });
        refused(&ctx.set(unknown).await, "TRIGGER_NOT_FOUND");
        ctx.close().await;
    });
}

/// So a resume cannot skip its re-verification (#1994).
#[test]
fn never_lets_a_pause_replace_a_suspension() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let asked = Asked::default();
        let ctx = Setup::new(ControlOptions {
            held: holds(vec![held_by("run-s", 1, "fb_profile")]),
            cancel: cancels_all(&asked, None),
            ..ControlOptions::default()
        })
        .await;
        for mut params in [
            json!({ "enabled": true }),
            json!({ "enabled": false }),
            json!({ "enabled": false, "cancel": true }),
        ] {
            params["bindingId"] = json!("fb_profile");
            params["revision"] = json!(1);
            let answer = ctx.set(params).await;
            refused(&answer, "CONFIG_INVALID");
            assert_eq!(answer["error"]["details"]["state"], json!("suspended"));
        }
        let kept = binding(json!({
            "bindingId": "fb_profile",
            "repositoryId": 7004,
            "revision": 1,
            "state": "suspended",
            "reason": "profile-changed",
        }));
        assert_eq!(ctx.stored("fb_profile").await, kept);
        assert!(asked.borrow().is_empty());
        ctx.close().await;
    });
}

/// Before anything is written.
#[test]
fn refuses_cancel_where_the_daemon_cannot_cancel() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        refused(&ctx.set(cancelling(1)).await, "NOT_SUPPORTED");
        assert_eq!(ctx.widgets().await, (FeedbackBindingState::Enabled, 1));
        let mut resume = cancelling(1);
        resume["enabled"] = json!(true);
        assert_eq!(ctx.set(resume).await["ok"], json!(false));
        ctx.close().await;
    });
}

/// After the pause, and it reports what it could not stop.
#[test]
fn cancels_exactly_the_paused_bindings_own_runs() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let seen = Rc::<RefCell<Vec<(FeedbackBindingState, Vec<String>)>>>::default();
        let cancel: CancelRuns = {
            let seen = seen.clone();
            Rc::new(move |paused, run_ids| {
                seen.borrow_mut().push((paused.state, run_ids));
                Box::pin(async {
                    Ok(TriggerCancelOutcome {
                        cancelled: vec!["run-2".to_owned(), "run-elsewhere".to_owned()],
                        not_cancelled: vec![TriggerNotCancelled {
                            run_id: "run-3".to_owned(),
                            reason: "RUN_LEASED_ELSEWHERE".to_owned(),
                        }],
                    })
                })
            })
        };
        let ctx = Setup::new(ControlOptions {
            // Another binding's run, and a run of a batch sealed after the revision read, are not
            // this pause's.
            held: holds(vec![
                held("run-2", 1),
                held("run-3", 1),
                held("run-2", 1),
                held_by("run-x", 1, "fb_other"),
                held("run-late", 5),
            ]),
            cancel: Some(cancel),
            ..ControlOptions::default()
        })
        .await;
        let answer = ctx.set(cancelling(1)).await;
        assert_includes(
            &answer["result"],
            json!({
                "state": "disabled",
                "revision": 2,
                "cancelled": ["run-2"],
                "notCancelled": [{ "runId": "run-3", "reason": "RUN_LEASED_ELSEWHERE" }],
            }),
        );
        let asked = vec!["run-2".to_owned(), "run-3".to_owned()];
        assert_eq!(*seen.borrow(), [(FeedbackBindingState::Disabled, asked)]);
        ctx.close().await;
    });
}

#[test]
fn says_a_run_the_canceller_did_not_answer_for_is_not_cancelled() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions {
            held: holds(vec![held("run-2", 1)]),
            cancel: Some(Rc::new(|_, _| Box::pin(async { Ok(TriggerCancelOutcome::default()) }))),
            ..ControlOptions::default()
        })
        .await;
        let answer = ctx.set(cancelling(1)).await;
        assert_includes(
            &answer["result"],
            json!({ "cancelled": [], "notCancelled": [{ "runId": "run-2", "reason": "not-answered" }] }),
        );
        ctx.close().await;
    });
}

#[test]
fn cancels_nothing_when_a_resume_lands_while_the_paused_bindings_runs_are_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let reading = Gate::default();
        let asked = Asked::default();
        let runs = Rc::new(RefCell::new(vec![held("run-old", 1)]));
        let held_runs: HeldRuns = {
            let (reading, runs) = (reading.clone(), runs.clone());
            Rc::new(move |_| {
                let (reading, snapshot) = (reading.clone(), runs.borrow().clone());
                Box::pin(async move {
                    reading.pass().await;
                    Ok(snapshot)
                })
            })
        };
        let ctx = Setup::new(ControlOptions {
            held: Some(held_runs),
            cancel: cancels_all(&asked, None),
            ..ControlOptions::default()
        })
        .await;
        let resuming = async {
            reading.entered().await;
            assert_eq!(ctx.set(widgets(2, true)).await["ok"], json!(true));
            *runs.borrow_mut() = vec![held("run-old", 1), held("run-new", 3)];
            reading.release();
        };
        let (paused, ()) = tokio::join!(ctx.set(cancelling(1)), resuming);
        refused(&paused, "REVISION_STALE");
        assert_includes(
            &paused["error"]["details"],
            json!({ "revision": 3, "state": "enabled" }),
        );
        assert!(asked.borrow().is_empty());
        assert_eq!(ctx.widgets().await, (FeedbackBindingState::Enabled, 3));
        ctx.close().await;
    });
}

#[test]
fn cancels_only_the_snapshot_when_a_resume_lands_while_the_cancel_is_in_flight() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let in_flight = Gate::default();
        let asked = Asked::default();
        let runs = Rc::new(RefCell::new(vec![held("run-old", 1)]));
        let held_runs: HeldRuns = {
            let runs = runs.clone();
            Rc::new(move |_| {
                let snapshot = runs.borrow().clone();
                Box::pin(async move { Ok(snapshot) })
            })
        };
        let ctx = Setup::new(ControlOptions {
            held: Some(held_runs),
            cancel: cancels_all(&asked, Some(in_flight.clone())),
            ..ControlOptions::default()
        })
        .await;
        let resuming = async {
            in_flight.entered().await;
            assert_eq!(ctx.set(widgets(2, true)).await["ok"], json!(true));
            *runs.borrow_mut() = vec![held("run-old", 1), held("run-new", 3)];
            in_flight.release();
        };
        let (paused, ()) = tokio::join!(ctx.set(cancelling(1)), resuming);
        assert_includes(
            &paused["result"],
            json!({ "revision": 2, "cancelled": ["run-old"], "notCancelled": [] }),
        );
        let only_old = [vec!["run-old".to_owned()]];
        assert_eq!(*asked.borrow(), only_old);
        // Retrying the same old request now cancels nothing new: the binding has moved on.
        refused(&ctx.set(cancelling(1)).await, "REVISION_STALE");
        assert_eq!(*asked.borrow(), only_old);
        ctx.close().await;
    });
}

#[test]
fn lets_only_one_of_two_changes_from_the_same_revision_write() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let (a, b) = tokio::join!(ctx.set(widgets(1, false)), ctx.set(widgets(1, true)));
        assert!([&a, &b].iter().any(|answer| answer["ok"] == json!(true)), "{a} {b}");
        assert!(ctx.widgets().await.1 <= 2);
        ctx.close().await;
    });
}

#[test]
fn needs_triggers_manage_and_is_absent_on_a_read_only_daemon() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        for token in [&ctx.reader, &ctx.viewer] {
            let answer = ctx.served.call(token, "triggers.setEnabled", widgets(1, false)).await;
            refused(&answer, "AUTH_FORBIDDEN");
        }
        ctx.close().await;
        let ctx = Setup::new(ControlOptions {
            read_only: true,
            ..ControlOptions::default()
        })
        .await;
        let answer = rpc_as(&ctx.served.daemon, &ctx.owner, &hello(1)).await;
        let methods = answer["result"]["methods"].as_array().unwrap();
        assert!(!methods.contains(&json!("triggers.setEnabled")));
        assert!(methods.contains(&json!("triggers.get")));
        ctx.close().await;
    });
}

#[test]
fn a_runs_trigger_is_on_the_run_a_dispatch_intent_admitted_and_on_no_other() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let expected = json!({
            "bindingId": "fb_widgets", "repositoryId": 7001, "prNumber": 42, "batchId": ctx.batch_id,
        });
        let gate = json!({ "runId": "run-gate" });
        let got = ctx.served.call(&ctx.viewer, "runs.get", gate).await;
        assert_eq!(result(&got, &RUNS_GET_RESULT_SCHEMA)["run"]["trigger"], expected);
        let list = ctx.served.call(&ctx.viewer, "runs.list", json!({})).await;
        let runs = result(&list, &RUNS_LIST_RESULT_SCHEMA)["runs"].as_array().unwrap();
        assert!(runs.len() > 1);
        let triggered: Vec<_> = runs
            .iter()
            .filter_map(|run| Some((&run["id"], run.get("trigger")?)))
            .collect();
        assert_eq!(triggered, [(&json!("run-gate"), &expected)]);
        ctx.close().await;
    });
}

#[test]
fn a_runs_trigger_is_not_sent_with_the_flag_off() {
    run(async {
        let _flag = only_features(&[]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let gate = json!({ "runId": "run-gate" });
        let got = ctx.served.call(&ctx.viewer, "runs.get", gate).await;
        assert_eq!(result(&got, &RUNS_GET_RESULT_SCHEMA)["run"].get("trigger"), None);
        ctx.close().await;
    });
}

const SETTLE: &str = "triggers.settleEffect";

fn settling(binding_id: &str) -> Json {
    json!({ "bindingId": binding_id, "effectId": "push-1", "reason": "effect-uncertain" })
}

#[test]
fn asks_the_source_to_settle_the_bindings_effect_answers_its_outcome_and_audits_the_binding() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let asked: Rc<RefCell<Vec<(String, FeedbackOpenEffect)>>> = Rc::default();
        let asks = asked.clone();
        let settle: SettleEffect = Rc::new(move |binding, effect, authorize| {
            authorize().unwrap();
            asks.borrow_mut().push((binding.binding_id, effect.clone()));
            let at = "2026-12-10T12:00:00.000Z".to_owned();
            let outcome = FeedbackEffectOutcomePush {
                reason: Some(FeedbackReasonCode::SettledByPerson),
                ..FeedbackEffectOutcomePush::new(effect.effect_id, FeedbackEffectOutcomeKind::Failed, at)
            };
            let settled = FeedbackSettled {
                by: FeedbackSettledBy::Person,
                outcome: outcome.into(),
            };
            Box::pin(async move { Ok(settled) })
        });
        let ctx = Setup::new(ControlOptions {
            settle: Some(settle),
            ..ControlOptions::default()
        })
        .await;
        let answer = ctx.served.call(&ctx.owner, SETTLE, settling("fb_widgets")).await;
        assert_eq!(
            *result(&answer, &TRIGGERS_SETTLE_EFFECT_RESULT_SCHEMA),
            json!({
                "bindingId": "fb_widgets",
                "effectId": "push-1",
                "settledBy": "person",
                "kind": "push",
                "outcome": "failed",
                "reason": "settled-by-person",
            })
        );
        {
            let records = ctx.served.auth.audit.records.borrow();
            let mut settled = records
                .iter()
                .filter(|record| record.operation.as_deref() == Some(SETTLE));
            assert!(settled.any(|record| {
                let target = record.target.as_ref().unwrap();
                target.len() == 1 && target["bindingId"] == "fb_widgets"
            }));
        }
        let unknown = ctx.served.call(&ctx.owner, SETTLE, settling("fb_none")).await;
        refused(&unknown, "TRIGGER_NOT_FOUND");
        // `triggers.read` is not enough, and the reason shown is required.
        let read_only = ctx.served.call(&ctx.reader, SETTLE, settling("fb_widgets")).await;
        refused(&read_only, "AUTH_FORBIDDEN");
        let unsaid = json!({ "bindingId": "fb_widgets", "effectId": "push-1" });
        assert_includes(
            &ctx.served.call(&ctx.owner, SETTLE, unsaid).await,
            json!({ "ok": false }),
        );
        let shown = FeedbackOpenEffect {
            effect_id: "push-1".to_owned(),
            reason: "effect-uncertain".to_owned(),
        };
        assert_eq!(*asked.borrow(), [("fb_widgets".to_owned(), shown)]);
        ctx.close().await;
    });
}

/// Behind a cycle in progress the caller's credential is revoked: the source's second check, on the
/// credential as it stands then, refuses.
#[test]
fn asks_for_triggers_manage_again_when_the_source_does() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let (reached, turn) = (Rc::new(Notify::new()), Rc::new(Notify::new()));
        let written = Rc::new(Cell::new(false));
        let (at, opened, writes) = (reached.clone(), turn.clone(), written.clone());
        let settle: SettleEffect = Rc::new(move |_, _, authorize| {
            let (at, opened, writes) = (at.clone(), opened.clone(), writes.clone());
            Box::pin(async move {
                authorize()?;
                at.notify_one();
                opened.notified().await;
                authorize()?;
                writes.set(true);
                Err(OrreryError::plain("written"))
            })
        });
        let ctx = Setup::new(ControlOptions {
            settle: Some(settle),
            ..ControlOptions::default()
        })
        .await;
        let grants = [Permission::TriggersRead, Permission::TriggersManage];
        let manager = ctx.served.issue("manager", &grants).await;
        let answer = ctx.served.call(&manager.token, SETTLE, settling("fb_widgets"));
        let revoked = async {
            reached.notified().await;
            let credentials = &ctx.served.auth.credentials;
            credentials.revoke(&manager.credential.id).await.unwrap();
            turn.notify_one();
        };
        let (answer, ()) = tokio::join!(answer, revoked);
        refused(&answer, "AUTH_FORBIDDEN");
        assert!(!written.get());
        ctx.close().await;
    });
}

#[test]
fn a_source_that_cannot_settle_does_not_offer_it() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new(ControlOptions::default()).await;
        let answer = ctx.served.call(&ctx.owner, SETTLE, settling("fb_widgets")).await;
        refused(&answer, "PROTOCOL_METHOD");
        ctx.close().await;
    });
}
