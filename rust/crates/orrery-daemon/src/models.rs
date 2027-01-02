//! What the daemon's methods answer from, over the engine: the part of `serveDaemon` in
//! packages/cli/src/commands/index.ts between the start of the engine and the start of the server.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::bootstrap::AuthDirectory;
use orrery_auth::principal::local_principal;
use orrery_auth::resources::ResourceResolver;
use orrery_auth::secret_use::{
    CredentialAuthority, capability_use_authority, loopback_capability_use, loopback_secret_use, secret_use_authority,
};
use orrery_base::{Result, node_path as path, spawn};
use orrery_config::config_model::{ConfigModel, ConfigModelOptions};
use orrery_config::workflow_inputs::WorkflowInputsModel;
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_control::operator_commands::{OperatorCommandModel, OperatorCommandRuns};
use orrery_control::plan_control::{PlanControlModel, PlanControlModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_engine::orchestrator::Orchestrator;
use orrery_guards::permissions::permission_policy_path;
use orrery_model::{OrreryEvent, RunState};
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_reads::agent_model::{AgentModel, AgentModelOptions, LearnedCap};
use orrery_reads::files::WorkspaceFileOptions;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots, workspace_copies_dir};
use orrery_reads::{PlanModel, ReadModel};
use orrery_run::orchestrator::OrchestratorControl;

use crate::bootstrap::App;
use crate::config_file::{LoadedConfig, configured_secret_files, orrery_protected_paths};

/// How long another process may still hold an unfinished dry run before its lease has lapsed.
const DRY_RUN_RETRY: Duration = Duration::from_secs(65);

pub struct Models {
    pub reads: Rc<ReadModel>,
    pub plans: Rc<PlanModel>,
    /// `--read-only` or not: listing health reads memory, and a ping opens an agent, shakes hands and
    /// closes without touching a run, a lease or a log.
    pub agents: Rc<AgentModel>,
    /// `--read-only` or not: `config.get` is a read, and `config.set` is kept out by being in the
    /// control half of the table (#174, #266).
    pub config: Rc<ConfigModel>,
    pub workflow_inputs: Rc<WorkflowInputsModel>,
    /// What writes. A read-only daemon has none of it.
    pub writes: Option<Writes>,
}

pub struct Writes {
    pub control: Rc<ControlModel>,
    /// Keyed answers and cancels (#474), which share the retry journal.
    pub operator_commands: Rc<OperatorCommandModel>,
    pub plan_control: Rc<PlanControlModel>,
}

/// What serving a file of a run's workspace needs (#2539).
fn workspace_files(app: &App, loaded: &LoadedConfig, tls_key: Option<&str>) -> Result<WorkspaceFileOptions> {
    let store_dir = loaded.store_dir();
    let own = orrery_protected_paths(&loaded.config_dir, &store_dir, loaded.config_file.as_deref());
    let cache = std::env::var("XDG_CACHE_HOME").ok();
    let dir = workspace_copies_dir(&store_dir, cache.as_deref())?;
    let copies = Rc::new(Snapshots::new(dir, SnapshotOptions::default()));
    // What an earlier daemon left of the workspace files it sent goes now, whatever the flag is.
    drop(copies.empty());
    let (generations, config_dir) = (app.generations.clone(), loaded.config_dir.clone());
    Ok(WorkspaceFileOptions {
        refuse: own
            .read_only
            .into_iter()
            .chain(own.no_access)
            .chain(tls_key.map(|key| path::resolve(&[key])))
            .collect(),
        named: Some(Rc::new(move || {
            configured_secret_files(&generations.current().snapshot.config, &config_dir)
        })),
        copies,
        delegated: Some(app.remote_sessions.files(app.generations.clone())),
    })
}

impl Models {
    /// `tls_key`: the dashboard's own key, when `--dashboard-tls-key` names one.
    pub fn new(app: &App, loaded: &LoadedConfig, read_only: bool, tls_key: Option<&str>) -> Result<Models> {
        let orchestrator: Rc<dyn OrchestratorControl> = app.orchestrator.clone();
        let reads =
            ReadModel::new(orchestrator.clone(), None).with_workspace_files(workspace_files(app, loaded, tls_key)?);
        let reads = Rc::new(reads);
        let plans = Rc::new(PlanModel::new(app.plan.clone(), orchestrator.clone(), None));
        let (pools, capacity) = (app.generations.clone(), app.remote_sessions.capacity.clone());
        let opens = app.orchestrator.clone();
        let agents = Rc::new(AgentModel::new(AgentModelOptions {
            orchestrator: orchestrator.clone(),
            session_factory: Rc::new(move || opens.session_factory.get()),
            session_slots: app.orchestrator.session_slots.clone(),
            logger: Some(app.logger.clone()),
            reads: Some(reads.clone()),
            clock: None,
            // As the active configuration has them, so an applied edit (a member set draining) shows on
            // the next read (#1237).
            pools: Some(Rc::new(move || Rc::new(pools.current().snapshot.config.clone()))),
            remote_cap: Some(Rc::new(move |id| {
                let learned = capacity.learned(id)?;
                Some(LearnedCap { cap: learned.cap })
            })),
        }));
        let permissions_file = permission_policy_path(&loaded.config_dir);
        let config = ConfigModel::new(ConfigModelOptions {
            config_dir: loaded.config_dir.clone(),
            generations: Some(Rc::new(ActiveGenerations(app.generations.clone()))),
            config_file: loaded.config_file.clone(),
            permissions_file: Some(permissions_file.clone()),
            clock: None,
        });
        let writes = if read_only {
            None
        } else {
            Some(Writes {
                control: control(
                    ControlModelOptions {
                        orchestrator: orchestrator.clone(),
                        reads: reads.clone(),
                        generations: Some(app.generations.clone()),
                        permissions_file: Some(permissions_file),
                        // So that the sidecar's write for an "always" answer pushes `config.changed` like
                        // any other.
                        config: Some(config.clone()),
                        clock: None,
                    },
                    app.orchestrator.clone(),
                ),
                operator_commands: Rc::new(OperatorCommandModel::new(
                    app.retries.clone(),
                    Rc::new(Runs(orchestrator.clone())),
                )?),
                plan_control: Rc::new(PlanControlModel::new(PlanControlModelOptions {
                    plan: app.plan.clone(),
                    orchestrator,
                    plans: plans.clone(),
                    actor: None,
                    clock: None,
                })),
            })
        };
        let engine = app.orchestrator.clone();
        Ok(Models {
            reads,
            plans,
            agents,
            config,
            // Exactly the selection that a start is admitted on.
            workflow_inputs: Rc::new(WorkflowInputsModel::new(Rc::new(move |id, version| {
                let engine = engine.clone();
                Box::pin(async move { engine.select_definition(&id, version.as_deref(), None).await })
            }))),
            writes,
        })
    }
}

fn control(options: ControlModelOptions, engine: Rc<Orchestrator>) -> Rc<ControlModel> {
    let control = Rc::new(ControlModel::with_dry_runs(options, engine));
    // A dry run left unfinished by a previous daemon can never finish (#183): end it, in the background,
    // so it never counts as unfinished work.
    let sweep = control.clone();
    spawn(async move { sweep.settle_interrupted_dry_runs(Some(DRY_RUN_RETRY)).await });
    control
}

/// What a keyed answer or cancel looks at.
struct Runs(Rc<dyn OrchestratorControl>);

#[async_trait(?Send)]
impl OperatorCommandRuns for Runs {
    async fn get_state(&self, run_id: &str) -> Result<RunState> {
        self.0.get_state(run_id).await
    }

    async fn events(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.stores().events.read(run_id).await
    }
}

/// Who decides which secret references (#336) and catalog MCP servers (#337) a run is given: its owner's
/// credentials as they stand at each use, or the one local principal where nobody signs in.
pub fn decide_uses(app: &App, auth_dir: Option<&AuthDirectory>, resolver: Rc<dyn ResourceResolver>) -> Result<()> {
    let (secrets, capabilities) = match auth_dir {
        Some(dir) => {
            let owner = CredentialAuthority::new(resolver, dir.ownership.clone(), dir.credentials.clone());
            let audit = || Some(dir.audit.clone() as _);
            (
                secret_use_authority(owner.clone(), audit()),
                capability_use_authority(owner, audit()),
            )
        }
        None => (
            loopback_secret_use(local_principal(), None)?,
            loopback_capability_use(local_principal(), None)?,
        ),
    };
    app.orchestrator.secret_use.set(Some(secrets));
    app.orchestrator.capability_use.set(Some(capabilities));
    Ok(())
}

/// The authority that runs are driven under where callers sign in: each run is its owner's, for as long
/// as the credential that started it holds.
pub fn execution_runtime(
    app: &App,
    auth_dir: &AuthDirectory,
    identity: &HelloResultIdentity,
) -> Result<Rc<DaemonExecutionRuntime>> {
    let runtime = Rc::new(DaemonExecutionRuntime::new(ExecutionRuntimeOptions {
        instance_id: identity.instance_id.clone(),
        workspace_id: Some(identity.workspace_id.clone()),
        orchestrator: app.orchestrator.clone(),
        credentials: auth_dir.credentials.clone(),
        ownership: auth_dir.ownership.clone(),
        revalidate_ms: None,
    })?);
    let engine = &app.orchestrator;
    engine.live_input.set(Some(runtime.clone()));
    engine.runtime_activity.set(Some(Rc::new(runtime.activity().clone())));
    engine.admission_execution.set(Some(runtime.clone()));
    Ok(runtime)
}
