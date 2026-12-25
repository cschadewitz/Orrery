//! The engine, the models and an authenticated daemon over one execution runtime; no native updater. From
//! packages/daemon/test/runtime-maintenance-fixture.ts.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, EngineSource};
use orrery_base::{Json, Result, json};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions, never_attached};
use orrery_control::continuation_admission::{ContinuationAdmissionModel, ContinuationAdmissionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::maintenance::{AdmissionOpen, MaintenanceOptions};
use orrery_control::request_submission::{ExecuteRun, RequestSubmissionModel, RequestSubmissionOptions};
use orrery_engine::orchestrator::RunLeaseOptions;
use orrery_js::json::to_value;
use orrery_protocol::{DaemonCapability, HelloResultIdentity, PROTOCOL_VERSION, RuntimeActivityReason};
use orrery_reads::ReadModel;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_server::callers::{Callers, ContinuationRecovery, WorkspaceCallers};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::continuation_admission_store::{
    ContinuationLocatorStore, ContinuationLocatorStoreOptions, FileContinuationLocatorStore,
};
use orrery_store::{ContinuationLocator, Stores};
use orrery_sys::crypto::random_uuid;

use super::attaching_engine::AttachingEngine;
use super::security_harness::issue;
use super::support::{request, rpc_as};
use super::watched_stores::{Watch, Watched, watch};
use super::workspace_app::{App, Setup, app};

const FLOW: &str = "\
id: flow
name: Flow
version: '1'
start: s
nodes: {s: {type: start}, e: {type: end}}
edges: [{from: s, to: e}]
";

const GATED: &str = "\
id: flow
name: Flow
version: '1'
start: s
nodes: {s: {type: start}, g: {type: gate, question: 'Finish?', options: [finish]}, e: {type: end}}
edges: [{from: s, to: g}, {from: g, to: e}]
";

#[derive(Default)]
pub struct Options {
    pub omit_requests: bool,
    pub wrong_control: bool,
    pub wrong_credentials: bool,
    pub invalid_identity: bool,
    pub lease: RunLeaseOptions,
    pub gated: bool,
    pub new_admission_open: Option<AdmissionOpen>,
    pub existing_work_open: Option<AdmissionOpen>,
    /// Put around the stores that everything uses.
    pub stores: Option<Box<dyn FnOnce(&mut Stores)>>,
}

/// What a test may hold of the daemon's work.
#[derive(Clone, Default)]
pub struct Hooks {
    pub stores: Watched,
    /// Before an admitted run is driven.
    pub run: Watch,
    /// Before a Request is settled whose run has ended.
    pub settle: Watch,
    /// Before the locators of the continuations are listed.
    pub locators: Watch,
}

pub struct Fixture {
    pub app: App,
    /// What every model was given. The runtime holds it weakly.
    pub engine: Rc<AttachingEngine>,
    pub credentials: Rc<CredentialStore>,
    pub owner: Issued,
    pub viewer: Issued,
    pub ownership: OwnershipStore,
    pub identity: HelloResultIdentity,
    pub target: Json,
    pub runtime: Rc<DaemonExecutionRuntime>,
    pub admissions: Rc<AdmissionRetryModel>,
    pub continuations: Rc<ContinuationAdmissionModel>,
    pub hooks: Hooks,
    /// How often the locators were listed.
    pub discovered: Rc<Cell<usize>>,
    pub daemon: DaemonHandle,
}

struct Locators {
    own: FileContinuationLocatorStore,
    hook: Watch,
    listed: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl ContinuationLocatorStore for Locators {
    async fn bind(&self, locator: &ContinuationLocator) -> Result<()> {
        self.own.bind(locator).await
    }
    async fn read(&self, continuation_id: &str) -> Result<Option<ContinuationLocator>> {
        self.own.read(continuation_id).await
    }
    async fn batch(&self) -> Result<Vec<ContinuationLocator>> {
        self.listed.set(self.listed.get() + 1);
        self.hook.called().await?;
        self.own.batch().await
    }
}

/// Drive a run under the authority it was admitted or resumed with.
fn execute(runtime: &Rc<DaemonExecutionRuntime>, engine: &Rc<AttachingEngine>, hook: &Watch) -> ExecuteRun {
    let (runtime, engine, hook) = (runtime.clone(), engine.clone(), hook.clone());
    Rc::new(move |run_id, authority| {
        let (runtime, engine, hook) = (runtime.clone(), engine.clone(), hook.clone());
        Box::pin(async move {
            let run = async || {
                hook.called().await?;
                engine.run(&run_id).await
            };
            runtime
                .with_resume_authority(&run_id, authority, Box::new(|| Box::pin(run())))
                .await
                .map(drop)
        })
    })
}

pub async fn runtime_fixture(options: Options) -> Fixture {
    let hooks = Hooks::default();
    let (watched, around) = (hooks.stores.clone(), options.stores);
    let setup = Setup {
        lease: options.lease,
        program: Some("flow"),
        stores: Some(Box::new(move |stores| {
            watch(stores, &watched);
            if let Some(around) = around {
                around(stores);
            }
        })),
        ..Setup::default()
    };
    let app = app(&[if options.gated { GATED } else { FLOW }], setup).await;
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let owner = issue(&credentials, "runtime-owner", PresetName::Owner).await;
    let viewer = issue(&credentials, "viewer", PresetName::Viewer).await;
    let ownership = OwnershipStore::in_memory();
    let workspace_id = if options.invalid_identity {
        "unversioned-workspace".to_owned()
    } else {
        random_uuid()
    };
    let identity = create_daemon_identity(&workspace_id);
    let own = app.orchestrator.clone();
    let engine = AttachingEngine::new(own.clone());
    let runtime = DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: identity.instance_id.clone(),
        workspace_id: Some(workspace_id.clone()),
        orchestrator: engine.clone(),
        credentials: if options.wrong_credentials {
            Rc::new(CredentialStore::in_memory().unwrap())
        } else {
            credentials.clone()
        },
        ownership: ownership.clone(),
        revalidate_ms: None,
    });
    let runtime = Rc::new(runtime.unwrap());
    own.live_input.set(Some(runtime.clone()));
    own.runtime_activity.set(Some(runtime.execution_activity().clone()));
    own.admission_execution.set(Some(runtime.clone()));

    let activity = Some(runtime.activity().clone());
    let drive = execute(&runtime, &engine, &hooks.run);
    let (driving, asked) = (engine.clone(), engine.clone());
    let (driven, program, settle) = (drive.clone(), app.program.clone(), hooks.settle.clone());
    let requests = Rc::new(RequestSubmissionModel::new(RequestSubmissionOptions {
        runtime_activity: activity.clone(),
        orchestrator: Some(engine.clone()),
        service: app.program.submissions().unwrap().clone(),
        retries: Some(app.submissions()),
        should_dispatch: Some(Rc::new(move |run_id| {
            let engine = asked.clone();
            Box::pin(async move { never_attached(&*engine, &run_id).await })
        })),
        execute: Rc::new(move |run_id, authority| {
            let (engine, program, settle) = (driving.clone(), program.clone(), settle.clone());
            let driven = driven(run_id.clone(), authority);
            Box::pin(async move {
                driven.await?;
                settle.called().await?;
                program.settle(&engine.get_state(&run_id).await?).await.map(drop)
            })
        }),
        check_resume_authority: None,
        execution_failed: Rc::new(|_| {}),
    }));
    let admissions = Rc::new(AdmissionRetryModel::new(AdmissionRetryOptions {
        runtime_activity: activity.clone(),
        claims: app.retries.clone(),
        requests: app.submissions(),
        direct: app.direct.clone(),
        checkpoints: None,
        orchestrator: engine.clone(),
        execute: drive,
        check_resume_authority: None,
        execution_failed: Rc::new(|_| {}),
    }));
    let discovered = Rc::new(Cell::new(0));
    let locators = Locators {
        own: FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
            store_dir: app.store_dir.clone(),
            execution: app.stores().execution.clone(),
            retries: Rc::new(app.retry_claims.clone()),
            lock_timeout_ms: None,
        }),
        hook: hooks.locators.clone(),
        listed: discovered.clone(),
    };
    let continuations = ContinuationAdmissionModel::new(ContinuationAdmissionOptions {
        runtime_activity: activity,
        claims: app.retries.clone(),
        orchestrator: engine.clone(),
        locators: Rc::new(locators),
        schedule: None,
        execution_runtime: runtime.clone(),
    });
    let continuations = continuations.unwrap();
    let reads = Rc::new(ReadModel::new(engine.clone(), None));
    let control = ControlModel::new(ControlModelOptions {
        orchestrator: engine.clone(),
        reads: reads.clone(),
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    });

    let capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsControl,
        DaemonCapability::RunsSubscribe,
    ];
    let source = EngineSource::new(engine.clone());
    let mut sources = MethodSources::new("fixture", capabilities);
    sources.identity = Some(identity.clone());
    sources.store_dir = Some(app.store_dir.clone());
    sources.source = Some(source.clone());
    sources.reads = Some(reads);
    sources.control = (!options.wrong_control).then(|| Rc::new(control));
    sources.request_submissions = (!options.omit_requests).then_some(requests);
    sources.admission_retries = Some(admissions.clone());
    sources.continuation_admissions = Some(continuations.clone());
    sources.submission_workspace_id = Some(workspace_id);
    let auth = TokenAuthOptions::new(credentials.clone(), ownership.clone(), source);
    let mut daemon = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
    daemon.runtime_idle = Some(runtime.clone());
    daemon.maintenance = MaintenanceOptions {
        new_admission_open: options.new_admission_open,
        existing_work_open: options.existing_work_open,
        ..MaintenanceOptions::default()
    };
    let mut target = to_value(&identity);
    target["processId"] = json!(std::process::id());
    Fixture {
        daemon: start_daemon(daemon).await.unwrap(),
        app,
        engine,
        credentials,
        owner,
        viewer,
        ownership,
        identity,
        target,
        runtime,
        admissions,
        continuations,
        hooks,
        discovered,
    }
}

impl Fixture {
    pub async fn call_as(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }

    pub async fn call(&self, method: &str, params: Json) -> Json {
        self.call_as(&self.owner.token, method, params).await
    }

    pub async fn hello(&self) -> Json {
        let hello = json!({ "client": "runtime-fixture", "protocol": PROTOCOL_VERSION });
        self.call("hello", hello).await
    }

    pub async fn prepare_for(&self, token: &str, target: &Json) -> Json {
        let prepare = json!({ "action": "prepare", "token": token, "target": target });
        self.call("maintenance.runtime", prepare).await
    }

    pub async fn prepare(&self) -> Json {
        self.prepare_for("update-owner", &self.target).await
    }

    pub async fn resume_for(&self, token: &str) -> Json {
        let resume = json!({ "action": "resume", "token": token, "target": self.target });
        self.call("maintenance.runtime", resume).await
    }

    pub async fn resume(&self) -> Json {
        self.resume_for("update-owner").await
    }

    /// What the daemon counts as work now.
    pub fn active(&self) -> Vec<RuntimeActivityReason> {
        self.runtime.activity().snapshot().active
    }

    /// `recoverContinuations` of the daemon's handle. It asks the runtime's activity whether existing work
    /// is closed, which the daemon bound to its maintenance.
    pub fn recovery(&self) -> ContinuationRecovery {
        let source = EngineSource::new(self.app.orchestrator.clone());
        let callers = Callers {
            credentials: self.credentials.clone(),
            authorizer: Authorizer::new(AuthorizerOptions::new(source, self.ownership.clone())),
        };
        let activity = self.runtime.activity().clone();
        ContinuationRecovery {
            model: self.continuations.clone(),
            callers: WorkspaceCallers {
                callers: Rc::new(callers),
                workspace_id: self.identity.workspace_id.clone(),
            },
            closed: Rc::new(move || Ok(activity.enter(RuntimeActivityReason::Recovery, false).is_err())),
        }
    }

    pub async fn close(&self) {
        self.daemon.close().await.unwrap();
        self.runtime.close();
    }
}
