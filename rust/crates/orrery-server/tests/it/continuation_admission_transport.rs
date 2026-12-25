//! Real token transports and durable stores; no permissive continuation authority fixture. From
//! packages/daemon/test/continuation-admission-transport.test.ts.
//!
//! "refuses fresh revision-action continuation" and "rejects terminal Revision continuation" need the
//! engine's revision runtime, and are not here.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource, Permission};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_control::continuation_admission::{ContinuationAdmissionModel, ContinuationAdmissionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::Orchestrator as Engine;
use orrery_js::json::{stringify, to_value};
use orrery_model::{MutationActor, OrreryEvent, OrreryEventPayload, RunStatus};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, OperatorSources, start_daemon};
use orrery_store::continuation_admission_store::{ContinuationLocatorStoreOptions, FileContinuationLocatorStore};
use orrery_store::{EventRange, execution_events};
use orrery_sys::file_lock::{liveness_domain, machine_tag};
use orrery_sys::process;
use orrery_testkit::assert_includes;
use tempfile::TempDir;

use super::support::run;
use super::transports::{BOTH, Transport};
use super::watched_stores::{Held, Watch, Watched, watch};
use super::workspace_app::{App, Setup, app};

const CONTINUATION: &str = "
id: continuation
name: Continuation
version: '1'
start: start
nodes:
  start: {type: start}
  gate:
    type: gate
    question: Go?
    options: [go]
  work: {type: 'custom:work'}
  end: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: work}
  - {from: work, to: end}
";

const WORKSPACE: &str = "transport-workspace";
/// The workspace of a daemon with an identity.
const OPERATED: &str = "4c41c2ae-8064-419a-ae88-0b1ad89ca402";

/// `custom:work`, which is held until the test lets it finish.
#[derive(Clone)]
struct Work {
    started: Rc<Cell<usize>>,
    watch: Watch,
    held: Held,
}

impl Work {
    fn new() -> Self {
        let watch = Watch::default();
        Work {
            started: Rc::default(),
            held: watch.hold(),
            watch,
        }
    }

    /// How often it was started.
    fn count(&self) -> usize {
        self.started.get()
    }
}

#[async_trait(?Send)]
impl NodeExecutor for Work {
    fn node_type(&self) -> &str {
        "custom:work"
    }
    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.started.set(self.started.get() + 1);
        self.watch.called().await?;
        Ok(StepOutcome::completed_data(JsonObject::default()))
    }
}

/// One daemon over the workspace, with stores and credentials of its own that it opened from disk.
struct Booted {
    app: App,
    engine: Rc<Engine>,
    /// The orchestrator holds it as its live input, and it holds the orchestrator weakly.
    runtime: Rc<DaemonExecutionRuntime>,
    ownership: OwnershipStore,
    watched: Watched,
    continuations: Rc<ContinuationAdmissionModel>,
    daemon: DaemonHandle,
}

impl Booted {
    async fn ok(&self, method: &str, params: &Json, token: &str) -> Json {
        Transport::Http.open(&self.daemon, token).await.ok(method, params).await
    }

    async fn refused(&self, method: &str, params: &Json, token: &str) -> Json {
        let mut calls = Transport::Http.open(&self.daemon, token).await;
        calls.refused(method, params).await
    }

    async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.app.stores().events.read(run_id).await.unwrap()
    }

    async fn recover(&self) -> Result<()> {
        let recover = self.daemon.recover_continuations.as_ref();
        recover.expect("the daemon recovers continuations")().await
    }

    async fn close(&self) {
        self.continuations.drain().await;
        self.runtime.close();
        self.daemon.close().await.unwrap();
    }

    /// How many continuations of the run answered its gate.
    async fn decisions(&self, run_id: &str) -> usize {
        let execution = &*self.app.stores().execution;
        let events = execution_events(self.events(run_id).await, execution).await.unwrap();
        let decided = |event: &&OrreryEvent| matches!(&event.payload, OrreryEventPayload::ContinuationRecorded(recorded) if recorded.decision.is_some());
        events.iter().filter(decided).count()
    }
}

struct Fixture {
    first: Booted,
    directory: Rc<TempDir>,
    /// What the test changes grants through. The daemon reads them from the same file.
    credentials: CredentialStore,
    alice: Issued,
    owner: Issued,
    observer: Issued,
    outsider: Issued,
    control_only: Issued,
    effects: Work,
    run_id: String,
    input_id: String,
    params: Json,
}

fn over(workflow_id: &str, runs: RunScope) -> Option<ResourceScope> {
    Some(ResourceScope {
        workflows: Grant::Only(vec![workflow_id.to_owned()]),
        runs,
        plans: None,
    })
}

fn grants(principal: &str, permissions: &[Permission]) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: over("continuation", RunScope::Owned),
        ..IssueOptions::default()
    }
}

const ALL: [Permission; 4] = [
    Permission::RunsRead,
    Permission::RunsControl,
    Permission::InputsAnswer,
    Permission::RunsStart,
];

fn credentials_file(directory: &TempDir) -> PathBuf {
    directory.path().join("credentials.json")
}

#[derive(Clone, Copy, Default)]
struct Options {
    read_only: bool,
    /// An accepted continuation is attached only when the test asks for it.
    manual: bool,
    /// Serves the operator commands too, and has the identity that they need.
    operator: bool,
}

/// Another daemon over `directory`.
async fn boot(directory: &Rc<TempDir>, effects: &Work, options: Options) -> Booted {
    let executors = Rc::new(builtin_executors());
    executors.register(Rc::new(effects.clone()));
    let watched = Watched::default();
    let around = watched.clone();
    let setup = Setup {
        directory: Some(directory.clone()),
        executors: Some(executors),
        stores: Some(Box::new(move |stores| watch(stores, &around))),
        ..Setup::default()
    };
    let app = app(&[CONTINUATION], setup).await;
    let engine = app.orchestrator.clone();
    let credentials = Rc::new(CredentialStore::open(credentials_file(directory)).unwrap());
    let ownership = OwnershipStore::open(directory.path().join("ownership.json")).unwrap();
    let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: "transport-test".to_owned(),
        workspace_id: None,
        orchestrator: engine.clone(),
        credentials: credentials.clone(),
        ownership: ownership.clone(),
        revalidate_ms: None,
    });
    let runtime = Rc::new(runtime.unwrap());
    engine.live_input.set(Some(runtime.clone()));
    let locators = FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
        store_dir: app.store_dir.clone(),
        execution: app.stores().execution.clone(),
        retries: Rc::new(app.retry_claims.clone()),
        lock_timeout_ms: None,
    });
    let model = ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
        runtime_activity: None,
        claims: app.retries.clone(),
        orchestrator: engine.clone(),
        locators: Rc::new(locators),
        schedule: options.manual.then(|| Rc::new(drop) as _),
        execution_runtime: runtime.clone(),
    });
    let model = model.unwrap();
    let reads = Rc::new(ReadModel::new(engine.clone(), None));
    let mut capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
    if !options.read_only {
        capabilities.push(DaemonCapability::RunsControl);
    }
    let source = EngineSource::new(engine.clone());
    let mut sources = MethodSources::new("test", capabilities);
    sources.control = (!options.read_only).then(|| {
        Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: engine.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        }))
    });
    sources.reads = Some(reads);
    sources.source = Some(source.clone());
    sources.continuation_admissions = Some(model.clone());
    let workspace_id = if options.operator { OPERATED } else { WORKSPACE };
    sources.submission_workspace_id = Some(workspace_id.to_owned());
    if options.operator {
        sources.identity = Some(create_daemon_identity(OPERATED));
    }
    let auth = TokenAuthOptions::new(credentials, ownership.clone(), source);
    let mut daemon = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
    daemon.operator = options.operator.then(|| OperatorSources {
        leases: Some(app.stores().leases.clone()),
        ..OperatorSources::new(app.stores().events.clone())
    });
    Booted {
        app,
        engine,
        runtime,
        ownership,
        watched,
        continuations: model,
        daemon: start_daemon(daemon).await.unwrap(),
    }
}

/// A daemon that attaches nothing before the test asks for it.
async fn fixture() -> Fixture {
    let manual = Options {
        manual: true,
        ..Options::default()
    };
    fixture_with(manual).await
}

async fn fixture_with(options: Options) -> Fixture {
    let directory = Rc::new(TempDir::new().unwrap());
    let credentials = CredentialStore::open(credentials_file(&directory)).unwrap();
    let alice = credentials.issue(grants("alice", &ALL)).await.unwrap();
    let owner = IssueOptions {
        principal: "owner".to_owned(),
        preset: Some(PresetName::Owner),
        ..IssueOptions::default()
    };
    let owner = credentials.issue(owner).await.unwrap();
    let observer = IssueOptions {
        scope: over("continuation", RunScope::All),
        ..grants("observer", &[Permission::RunsRead])
    };
    let observer = credentials.issue(observer).await.unwrap();
    let outsider = credentials.issue(grants("outsider", &ALL)).await.unwrap();
    let limited = grants("alice", &[Permission::RunsRead, Permission::RunsControl]);
    let control_only = credentials.issue(limited).await.unwrap();

    let effects = Work::new();
    let first = boot(&directory, &effects, options).await;
    let launch = LaunchSelection::workflow("continuation");
    let launch = first.app.generations.capture_launch(launch).await.unwrap();
    let actor = MutationActor {
        principal_id: "alice".to_owned(),
        credential_id: Some(alice.credential.id.clone()),
        via: None,
    };
    let started = StartRunOptions {
        actor: Some(actor),
        ..StartRunOptions::default()
    };
    let run_id = launch.start_run(started).await.unwrap();
    first.ownership.record(&run_id, "alice").unwrap();
    first.ownership.flush(&run_id).await.unwrap();
    let paused = first.engine.run(&run_id).await.unwrap();
    assert_eq!(paused.run.status, RunStatus::Paused);
    let inputs = first.engine.pending_inputs(Some(&run_id), None).await.unwrap();
    let input_id = inputs[0].id.clone();
    let read = first.ok("runs.get", &json!({ "runId": run_id }), &alice.token).await;
    let boundary = read["continuation"]["expectedBoundary"].as_str().unwrap();
    assert!(is_boundary(boundary), "{boundary}");
    let params = json!({
        "command": {
            "runId": run_id,
            "expectedBoundary": boundary,
            "decision": { "requestId": input_id, "optionId": "go", "note": "private-note-SECRET" },
        },
        "retry": { "idempotencyKey": "same-intent" },
    });
    Fixture {
        first,
        directory,
        credentials,
        alice,
        owner,
        observer,
        outsider,
        control_only,
        effects,
        run_id,
        input_id,
        params,
    }
}

/// `/^cb1_[A-Za-z0-9_-]{43}$/`
fn is_boundary(text: &str) -> bool {
    let base64url = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    text.strip_prefix("cb1_")
        .is_some_and(|hash| hash.len() == 43 && hash.chars().all(base64url))
}

impl Fixture {
    async fn boot(&self, read_only: bool) -> Booted {
        let options = Options {
            read_only,
            manual: true,
            operator: false,
        };
        boot(&self.directory, &self.effects, options).await
    }

    /// Admit the continuation, which nothing attaches: what `runs.continue` answered, and its lookup.
    async fn admit(&self) -> (Json, Json) {
        let admitted = self.first.ok("runs.continue", &self.params, &self.alice.token).await;
        assert_eq!(admitted["state"], json!("resolved"), "{admitted:?}");
        let inspect = json!({ "continuationId": admitted["result"]["continuationId"] });
        (admitted, inspect)
    }

    async fn unanswered(&self) -> bool {
        let state = self.first.engine.get_state(&self.run_id).await.unwrap();
        state.human_inputs[&self.input_id].answer.is_none()
    }

    /// That nothing went on with the run, in any daemon.
    #[track_caller]
    fn assert_no_effects(&self) {
        assert_eq!(self.effects.count(), 0);
    }
}

#[test]
fn operator_continuation_aliases_preserve_the_real_receipt_and_one_attachment() {
    for transport in BOTH {
        run(async {
            let f = fixture_with(Options {
                operator: true,
                ..Options::default()
            });
            let f = f.await;
            let mut calls = transport.open(&f.first.daemon, &f.alice.token).await;
            let target = calls.ok("operator.discover", &json!({})).await["target"].clone();
            let page = json!({ "target": target, "collection": "runs", "runId": f.run_id });
            let page = calls.ok("operator.page", &page).await;
            assert_eq!(page["restartRequired"], json!(false));
            assert_eq!(page["items"].as_array().unwrap().len(), 1);
            let available = json!({
                "id": f.run_id,
                "continuationState": "available",
                "expectedBoundary": f.params["command"]["expectedBoundary"],
            });
            assert_includes(&page["items"][0], available);
            let mut params = f.params.clone();
            params["target"] = target.clone();
            let receipt = calls.ok("operator.continueRun", &params).await;
            assert_eq!(receipt["state"], json!("resolved"), "{receipt:?}");
            f.effects.held.entered.passed().await;
            assert_eq!(f.effects.count(), 1);
            let mut replayed = receipt.clone();
            replayed["replayed"] = json!(true);
            assert_includes(&calls.ok("operator.continueRun", &params).await, replayed);
            let continuation = &receipt["result"]["continuationId"];
            let lookup = json!({ "target": target, "continuationId": continuation });
            let looked_up = calls.ok("operator.continuation", &lookup).await;
            assert_eq!(looked_up["continuationId"], *continuation);
            let refused = calls.refused("operator.reconcileContinuation", &lookup).await;
            assert_eq!(refused["code"], json!("RUN_LEASED"));
            assert_eq!(f.effects.count(), 1);
            f.effects.held.finish.release();
            f.first.continuations.drain().await;
            let settled = json!({ "continuationId": continuation, "state": "settled" });
            assert_includes(&calls.ok("operator.reconcileContinuation", &lookup).await, settled);
            assert_eq!(f.effects.count(), 1);
            drop(calls);
            f.first.close().await;
        });
    }
}

#[test]
fn authenticates_context_validates_identical_schemas_and_promptly_accepts_once_while_execution_blocks() {
    for transport in BOTH {
        run(async {
            let f = fixture_with(Options::default()).await;
            let mut calls = transport.open(&f.first.daemon, &f.alice.token).await;
            let mut impersonating = f.params.clone();
            impersonating["actor"] = json!({ "principalId": "owner" });
            let refused = calls.refused("runs.continue", &impersonating).await;
            assert_eq!(refused["code"], json!("PROTOCOL_MESSAGE"));
            let admitted = calls.ok("runs.continue", &f.params).await;
            assert_eq!(admitted["state"], json!("resolved"));
            assert_eq!(admitted["result"]["state"], json!("accepted"));
            f.effects.held.entered.passed().await;
            assert_eq!(f.effects.count(), 1);
            let mut other = transport.other().open(&f.first.daemon, &f.alice.token).await;
            for calls in [&mut calls, &mut other] {
                let duplicate = calls.ok("runs.continue", &f.params).await;
                let same = json!({
                    "state": "resolved",
                    "operationId": admitted["operationId"],
                    "replayed": true,
                });
                assert_includes(&duplicate, same);
                let continuation = &admitted["result"]["continuationId"];
                assert_eq!(duplicate["result"]["continuationId"], *continuation);
            }
            let mut different = f.params.clone();
            different["command"]["decision"]["note"] = json!("different");
            let conflict = calls.refused("runs.continue", &different).await;
            assert_eq!(conflict["code"], json!("RETRY_CONFLICT"));
            let inspect = json!({ "continuationId": admitted["result"]["continuationId"] });
            let receipt = f.first.ok("continuations.get", &inspect, &f.observer.token).await;
            assert_eq!(receipt["state"], json!("accepted"));
            let refused = f.first.refused("continuations.reconcile", &inspect, &f.observer.token);
            assert_eq!(refused.await["code"], json!("AUTH_FORBIDDEN"));
            f.first.refused("continuations.get", &inspect, &f.outsider.token).await;
            f.effects.held.finish.release();
            f.first.continuations.drain().await;
            let settled = calls.ok("continuations.get", &inspect).await;
            assert_eq!(settled["state"], json!("settled"));
            let ended = calls.ok("runs.get", &json!({ "runId": f.run_id })).await;
            assert!(ended.get("continuation").is_none(), "{ended:?}");
            assert_eq!(f.first.decisions(&f.run_id).await, 1);
            assert_eq!(f.effects.count(), 1);
            let events = f.first.events(&f.run_id).await;
            let execution = &*f.first.app.stores().execution;
            let private = execution_events(events.clone(), execution).await.unwrap();
            let entry = private.iter().find_map(|event| match &event.payload {
                OrreryEventPayload::ContinuationRecorded(recorded) => recorded.entry.as_ref(),
                _ => None,
            });
            let entry = to_value(&entry);
            let actor = json!({ "principalId": "alice", "credentialId": f.alice.credential.id });
            assert_includes(&entry["actor"], actor);
            assert_eq!(entry["workspaceId"], json!(WORKSPACE));
            assert!(!stringify(&events).contains("private-note-SECRET"));
            drop((calls, other));
            f.first.close().await;
        });
    }
}

#[test]
fn omits_tokens_for_unsupported_runs_and_denied_reads_and_enforces_grants_before_malformed_diagnostics() {
    run(async {
        let f = fixture().await;
        for transport in BOTH {
            let mut calls = transport.open(&f.first.daemon, &f.observer.token).await;
            for method in ["runs.continue", "continuations.reconcile"] {
                let refused = calls.refused(method, &json!({ "nonsense": true })).await;
                assert_eq!(refused["code"], json!("AUTH_FORBIDDEN"), "{method} over {transport:?}");
            }
        }
        let refused = f.first.refused("runs.continue", &f.params, &f.control_only.token).await;
        assert_eq!(refused["code"], json!("AUTH_FORBIDDEN"));
        let this = json!({ "runId": f.run_id });
        let denied = f.first.refused("runs.get", &this, &f.outsider.token).await;
        assert_eq!(denied["code"], json!("RUN_NOT_FOUND"));
        assert!(!stringify(&denied).contains("cb1_"));
        let legacy = StartRunOptions {
            workflow_id: Some("continuation".to_owned()),
            parent_run_id: Some(f.run_id.clone()),
            parent_step_run_id: Some("child".to_owned()),
            ..StartRunOptions::default()
        };
        let legacy = f.first.engine.start_run(legacy, None).await.unwrap();
        f.first.engine.run(&legacy).await.unwrap();
        let read = f
            .first
            .ok("runs.get", &json!({ "runId": legacy }), &f.owner.token)
            .await;
        assert!(read.get("continuation").is_none(), "{read:?}");
        assert!(f.unanswered().await);
        f.assert_no_effects();
        f.first.close().await;
    });
}

#[test]
fn a_read_only_daemon_exposes_inspection_and_boundary_reads_without_continuation_mutations() {
    run(async {
        let f = fixture().await;
        let (admitted, inspect) = f.admit().await;
        let reader = f.boot(true).await;
        let hello = json!({ "client": "continuation-test", "protocol": PROTOCOL_VERSION });
        let hello = reader.ok("hello", &hello, &f.observer.token).await;
        let methods = hello["methods"].as_array().unwrap();
        assert!(methods.contains(&json!("continuations.get")));
        assert!(!methods.contains(&json!("runs.continue")));
        assert!(!methods.contains(&json!("continuations.reconcile")));
        for transport in BOTH {
            let mut calls = transport.open(&reader.daemon, &f.observer.token).await;
            assert_eq!(calls.ok("continuations.get", &inspect).await, admitted["result"]);
        }
        f.assert_no_effects();
        reader.close().await;
        f.first.close().await;
    });
}

#[test]
fn startup_recovers_only_the_stored_original_credential_and_never_falls_back_to_the_owner() {
    for rotated in [false, true] {
        run(async {
            let f = fixture().await;
            let (admitted, inspect) = f.admit().await;
            let replacement = match rotated {
                false => None,
                true => {
                    let rotated = f.credentials.rotate(&f.alice.credential.id, Expiry::default());
                    Some(rotated.await.unwrap())
                }
            };
            let restarted = f.boot(false).await;
            restarted.recover().await.unwrap();
            if let Some(replacement) = replacement {
                let receipt = restarted.ok("continuations.get", &inspect, &f.owner.token).await;
                let blocked = json!({ "state": "blocked", "blockedReason": "authority-unavailable" });
                assert_includes(&receipt, blocked);
                f.assert_no_effects();
                let refused = restarted.refused("runs.continue", &f.params, &f.alice.token).await;
                assert_eq!(refused["code"], json!("AUTH_INVALID"));
                let replay = restarted.ok("runs.continue", &f.params, &replacement.token).await;
                let same = json!({
                    "state": "resolved",
                    "operationId": admitted["operationId"],
                    "replayed": true,
                });
                assert_includes(&replay, same);
                let refused = restarted.refused("continuations.reconcile", &inspect, &f.control_only.token);
                assert_eq!(refused.await["code"], json!("AUTH_FORBIDDEN"));
                let reconciled = restarted.ok("continuations.reconcile", &inspect, &replacement.token);
                assert_eq!(reconciled.await["state"], json!("accepted"));
            }
            f.effects.held.entered.passed().await;
            assert_eq!(f.effects.count(), 1);
            f.effects.held.finish.release();
            restarted.continuations.drain().await;
            let receipt = restarted.ok("continuations.get", &inspect, &f.observer.token).await;
            assert_eq!(receipt["state"], json!("settled"));
            assert_eq!(restarted.decisions(&f.run_id).await, 1);
            assert!(f.credentials.revoke(&f.observer.credential.id).await.unwrap());
            let refused = restarted
                .refused("continuations.get", &inspect, &f.observer.token)
                .await;
            assert_eq!(refused["code"], json!("AUTH_INVALID"));
            restarted.close().await;
            f.first.close().await;
        });
    }
}

#[test]
fn inspection_refuses_uncertain_journal_durability_without_writing_or_executing() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let (_, inspect) = f.admit().await;
            let before = f.first.events(&f.run_id).await;
            let watched = &f.first.watched;
            watched.synchronized.borrow_mut().clear();
            let published = watched.published.get();
            let failing = async || Err(OrreryError::plain("simulated fsync failure"));
            watched.synchronize.set(failing);
            let mut calls = transport.open(&f.first.daemon, &f.observer.token).await;
            let refused = calls.refused("continuations.get", &inspect).await;
            assert_eq!(refused["code"], json!("RUN_STATE"));
            assert_includes(
                &refused["details"],
                json!({ "uncertain": true, "recovery": "reconcile" }),
            );
            let asked = |(run_id, marker): &(String, _)| {
                *run_id == f.run_id && to_value(marker)["kind"] == json!("continuation")
            };
            assert!(watched.synchronized.borrow().iter().any(asked));
            assert_eq!(watched.published.get(), published);
            assert_eq!(f.first.events(&f.run_id).await, before);
            f.assert_no_effects();
            drop(calls);
            f.first.close().await;
        });
    }
}

#[test]
fn rechecks_real_credential_revocation_inside_the_durable_admission_fence() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let mut calls = transport.open(&f.first.daemon, &f.alice.token).await;
            let credentials = CredentialStore::open(credentials_file(&f.directory)).unwrap();
            let (credentials, id) = (Rc::new(credentials), f.alice.credential.id.clone());
            f.first.watched.sensitivity.set(move || {
                let (credentials, id) = (credentials.clone(), id.clone());
                async move { credentials.revoke(&id).await.map(drop) }
            });
            let refused = calls.refused("runs.continue", &f.params).await;
            assert_eq!(refused["code"], json!("AUTH_INVALID"));
            assert!(f.unanswered().await);
            let recorded = EventRange {
                types: Some(vec!["continuation.recorded".to_owned()]),
                limit: Some(10),
                ..EventRange::default()
            };
            let events = &f.first.app.stores().events;
            assert_eq!(events.read_range(&f.run_id, recorded).await.unwrap(), []);
            f.assert_no_effects();
            drop(calls);
            f.first.close().await;
        });
    }
}

#[test]
fn startup_does_not_recover_revoked_original_authority_through_a_valid_owner_credential() {
    run(async {
        let f = fixture().await;
        let (_, inspect) = f.admit().await;
        assert!(f.credentials.revoke(&f.alice.credential.id).await.unwrap());
        let restarted = f.boot(false).await;
        restarted.recover().await.unwrap();
        let receipt = restarted.ok("continuations.get", &inspect, &f.owner.token).await;
        let blocked = json!({ "state": "blocked", "blockedReason": "authority-unavailable" });
        assert_includes(&receipt, blocked);
        f.assert_no_effects();
        assert_eq!(restarted.decisions(&f.run_id).await, 1);
        restarted.close().await;
        f.first.close().await;
    });
}

#[test]
fn startup_after_a_power_loss_clears_the_torn_lock_of_the_retry_journal_and_recovers_the_continuation() {
    let Some(machine) = machine_tag().filter(|_| liveness_domain().is_some()) else {
        return;
    };
    run(async {
        let f = fixture().await;
        let (_, inspect) = f.admit().await;
        // The power went while a tick held the catalog mutex: the directory survived, its owner token's
        // bytes did not (a zero-byte file), and its name records the boot it was taken in.
        let lock = format!("{}/admission-retries/catalog.lock", f.first.app.store_dir);
        let boot = "00000000000040008000000000001197";
        let uuid = "0b5e55ed-0000-4000-8000-000000001197";
        fs::create_dir(&lock).unwrap();
        fs::write(
            format!("{lock}/owner.{}.{boot}-{machine}-{uuid}.json", process::pid()),
            "",
        )
        .unwrap();
        let restarted = f.boot(false).await;
        restarted.recover().await.unwrap();
        f.effects.held.entered.passed().await;
        f.effects.held.finish.release();
        restarted.continuations.drain().await;
        let receipt = restarted.ok("continuations.get", &inspect, &f.owner.token).await;
        assert_eq!(receipt["state"], json!("settled"));
        assert_eq!(f.effects.count(), 1);
        assert!(!fs::exists(&lock).unwrap());
        restarted.close().await;
        f.first.close().await;
    });
}

#[test]
fn startup_leaves_a_torn_lock_that_names_no_earlier_boot_in_place_rather_than_guessing() {
    run(async {
        let f = fixture().await;
        f.admit().await;
        let lock = format!("{}/admission-retries/catalog.lock", f.first.app.store_dir);
        fs::create_dir(&lock).unwrap();
        let pid = process::pid();
        let torn = format!("{lock}/owner.{pid}.0b5e55ed-0000-4000-8000-000000001197.json");
        fs::write(torn, "").unwrap();
        let restarted = f.boot(false).await;
        let refused = restarted.recover().await.unwrap_err();
        assert!(refused.is(ErrorCode::StoreLockTimeout), "{refused:?}");
        f.assert_no_effects();
        restarted.close().await;
        f.first.close().await;
    });
}

#[test]
fn receipt_inspection_never_reconstructs_a_missing_marker_after_journal_rewind() {
    for transport in BOTH {
        run(async {
            let f = fixture().await;
            let path = format!("{}/runs/{}.jsonl", f.first.app.store_dir, f.run_id);
            let before = fs::read_to_string(&path).unwrap();
            let (_, inspect) = f.admit().await;
            fs::write(&path, &before).unwrap();
            let mut calls = transport.open(&f.first.daemon, &f.observer.token).await;
            let refused = calls.refused("continuations.get", &inspect).await;
            assert_eq!(refused["code"], json!("RUN_STATE"));
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
            assert!(f.unanswered().await);
            f.assert_no_effects();
            drop(calls);
            f.first.close().await;
        });
    }
}

#[test]
fn rotated_continuation_control_and_answer_grants_cannot_replace_current_execution_launch_authority() {
    run(async {
        let f = fixture().await;
        let (admitted, inspect) = f.admit().await;
        assert!(f.credentials.revoke(&f.alice.credential.id).await.unwrap());
        let limited = [Permission::RunsRead, Permission::RunsControl, Permission::InputsAnswer];
        let limited = f.credentials.issue(grants("alice", &limited)).await.unwrap();
        let replayed = f.first.ok("runs.continue", &f.params, &limited.token).await;
        let same = json!({
            "state": "resolved",
            "operationId": admitted["operationId"],
            "replayed": true,
        });
        assert_includes(&replayed, same);
        let receipt = f.first.ok("continuations.reconcile", &inspect, &limited.token).await;
        let blocked = json!({ "state": "blocked", "blockedReason": "authority-unavailable" });
        assert_includes(&receipt, blocked);
        f.assert_no_effects();
        f.first.close().await;
    });
}
