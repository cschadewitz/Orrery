//! The engine over a workspace: its stores, agents, workflows and templates, the orchestrator, and the
//! configuration generations that runs are admitted under. From `bootstrap` in
//! packages/cli/src/bootstrap.ts.

use std::cell::RefCell;
use std::path::Path;
use std::process;
use std::rc::{Rc, Weak};

use indexmap::IndexSet;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::capabilities::preflight::capability_checker;
use orrery_admission::checkpoint_admission::CheckpointAdmissionService;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAssets, GenerationOptions, StartProblemCheck,
};
use orrery_admission::configuration_start::{StartInputs, configuration_start_problem};
use orrery_admission::direct_admission::DirectAdmissionService;
use orrery_admission::program::{ProgramOptions, ProgramService, ProgramSubmission};
use orrery_auth::bootstrap::{CREDENTIALS_FILE, OWNERSHIP_FILE};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_base::{ErrorCode, Json, Logger, OrreryError, Result, Subscription, json, node_path as path, system_clock};
use orrery_contracts::agents::registry::{AgentRegistry, AgentRegistryConfig};
use orrery_core::features::{
    FeatureContext, FeatureStage, OptIns, experimental_opt_ins, feature_enabled, feature_enabled_in, feature_warning,
    features_at,
};
use orrery_core::release_assets::release_assets;
use orrery_core::template::{TemplateRegistry, load_templates};
use orrery_core::workflow::{ValidationContext, WorkflowRegistry, load_workflows, validate_workflow};
use orrery_delegation::remote::validate_remotes;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_hooks::hooks::direct_run_hook_refusal;
use orrery_hooks::lifecycle::{
    GateFailure, LifecycleBus, LifecycleBusOptions, LifecycleProblem, LifecycleRegistry, LifecycleRegistryOptions,
    ObserverFailure,
};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{AdmissionRetryFaults, RetryLimits};
use orrery_model::{OrreryConfig, WorkspaceProviderConfig};
use orrery_plan::{AdmissionStore, FileAdmissionStore, PlanDefaults, PlanService, PlanServiceOptions};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot, WorkspaceInputs};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_run::step::NodeExecutorRegistry;
use orrery_run::workspace::WorkspaceProvider;
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions, RetryClosedWork};
use orrery_store::{StoreBackend, Stores, file_stores};
use orrery_store_format::sqlite::database::SqliteOptions;
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_sys::crypto::sha256_hex;
use orrery_sys::{fs, os};

use crate::config_file::{LoadedConfig, parse_config, parse_config_file};
use crate::launch::Launch;
use crate::plugins::{Plugins, Registries, built_in_executors, restore_plugin_executors};
use crate::remote_sessions::RemoteSessions;
use crate::session_factory::{OrrerySessions, SessionLayout, StandingGrants, claude_adapter_program};
use crate::store_opening::StoreOpening;
use crate::update_bootstrap::ObservedWork;
use crate::workspaces::make_workspace_provider;

/// What `serve` makes the daemon's models from.
pub struct App {
    pub config_dir: String,
    pub logger: Rc<dyn Logger>,
    pub orchestrator: Rc<Orchestrator>,
    pub generations: Rc<ConfigurationGenerations>,
    pub plan: PlanService,
    /// Requests, and the runs that carry them out.
    pub program: ProgramService,
    /// What was admitted under an idempotency key, once whatever a client repeats.
    pub retries: Rc<RegisteredRetryClaims>,
    pub direct_admissions: Rc<DirectAdmissionService>,
    pub checkpoint_admissions: Rc<CheckpointAdmissionService>,
    pub retry_claims: FileRetryClaimStore,
    admissions: Rc<dyn AdmissionStore>,
    pub remote_sessions: RemoteSessions,
    /// Hooks (#1932, experimental flag `hooks`).
    pub lifecycle: Option<LifecycleBus>,
    plugins: Option<Plugins>,
    /// This process, to the store's leases.
    pub holder: String,
    /// What `orchestrator.request_run_finished` settles Requests with; it holds it weakly (#2808).
    _settles: Rc<ProgramService>,
    _listening: Vec<Subscription>,
}

impl App {
    /// What a closed update start may say about the store: only that it is empty, or that something in
    /// it waits. Retained runs may carry generations, continuations or protected input.
    pub async fn closed_work_state(&self) -> ObservedWork {
        match self.retry_claims.closed_work_state().await {
            RetryClosedWork::Empty => {}
            RetryClosedWork::Parked => return ObservedWork::Parked,
            RetryClosedWork::UnsupportedGeneration => return ObservedWork::UnsupportedGeneration,
        }
        let empty = async {
            Ok::<_, OrreryError>(
                self.admissions.records().list().await?.is_empty() && self.orchestrator.list_runs().await?.is_empty(),
            )
        };
        match empty.await {
            Ok(true) => ObservedWork::Empty,
            Ok(false) => ObservedWork::Parked,
            Err(_) => ObservedWork::UnsupportedGeneration,
        }
    }

    /// The daemon stops: what is in flight goes on for a moment, in the plugin host too.
    pub fn stopping(&self) {
        if let Some(plugins) = &self.plugins {
            plugins.stopping();
        }
    }

    /// End the plugin host, and give back what the stores hold open.
    pub async fn close(&self) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.close();
        }
        if let Some(plugins) = &self.plugins {
            plugins.close().await;
        }
        if let Some(close) = &self.orchestrator.stores().close {
            close();
        }
    }
}

/// What an [`App`] is made from: what plugins may change, and the rest of what is there before them.
struct Parts {
    registries: Registries,
    inputs: WorkspaceInputs,
    /// The configuration's own provider.
    workspace_provider: Rc<dyn WorkspaceProvider>,
    stores: Stores,
}

impl Parts {
    fn new(loaded: &LoadedConfig, open: impl FnOnce() -> Result<Stores>, logger: &Rc<dyn Logger>) -> Result<Parts> {
        let (config, config_dir) = (&loaded.config, &loaded.config_dir);
        let agents = agent_registry(config, config_dir)?;
        let Assets { workflows, templates } = load_assets(config, config_dir)?;
        let inputs = workspace_inputs(config, config_dir);
        let task_dir = inputs.kepler_task_dir.as_deref();
        let workspace_provider = make_workspace_provider(config, config_dir, &agents, task_dir)?;
        let stores = open()?;
        let plan = plan_service(config, &stores, logger)?;
        Ok(Parts {
            registries: Registries {
                agents,
                workflows,
                templates,
                executors: built_in_executors(),
                // Plugins' `api.lifecycle`, only with the flag on. With it off no gate is asked and no
                // bus is started.
                lifecycle: feature_enabled("hooks").then(|| lifecycle_registry(logger)),
                plan,
            },
            inputs,
            workspace_provider,
            stores,
        })
    }
}

pub async fn bootstrap(
    loaded: &LoadedConfig,
    launch: &Launch,
    store: &StoreOpening,
    logger: Rc<dyn Logger>,
) -> Result<App> {
    let noticed = logger.clone();
    let open = || open_stores(&loaded.store_dir(), store, &noticed);
    bootstrap_on(open, loaded, launch, logger).await
}

/// The engine on the stores that `open` gives, once the configuration is found usable: the workspace's
/// own, or a test's layer over them. `launch` has what plugins need: the program that runs them, and the
/// release a trusted launcher vouches for.
pub async fn bootstrap_on(
    open: impl FnOnce() -> Result<Stores>,
    loaded: &LoadedConfig,
    launch: &Launch,
    logger: Rc<dyn Logger>,
) -> Result<App> {
    let mut parts = Parts::new(loaded, open, &logger)?;
    let plugins = Plugins::load(loaded, launch, &mut parts.registries, &logger).await?;
    let app = compose(loaded, launch, parts, plugins.clone(), logger).await;
    if let (Err(_), Some(plugins)) = (&app, &plugins) {
        plugins.close().await;
    }
    app
}

async fn compose(
    loaded: &LoadedConfig,
    launch: &Launch,
    parts: Parts,
    plugins: Option<Plugins>,
    logger: Rc<dyn Logger>,
) -> Result<App> {
    let config = Rc::new(loaded.config.clone());
    let config_dir = loaded.config_dir.clone();
    let store_dir = loaded.store_dir();
    // A stable holder, so a run this daemon is already driving is re-acquired rather than blocked on,
    // and so a lease in `orrery leases list` names a process to go and look at instead of an opaque id.
    let holder = format!("orrery-serve@{}:{}", os::hostname(), process::id());
    let Parts {
        registries,
        inputs,
        workspace_provider,
        stores,
    } = parts;
    let Registries { lifecycle, plan, .. } = registries;
    let agents = Rc::new(registries.agents);
    let workflows = Rc::new(registries.workflows);
    let templates = Rc::new(registries.templates);
    let executors = Rc::new(registries.executors);
    if let Some(plugins) = &plugins {
        plugins.booted(&agents, &workflows, &templates);
    }
    if let Some(lifecycle) = &lifecycle {
        lifecycle.seal();
    }
    check_workflows(&workflows, &templates, &agents, &executors, &*logger)?;
    let problems = validate_remotes(&config.remotes);
    if !problems.is_empty() {
        return Err(refused(ErrorCode::ConfigInvalid, "remote validation failed", problems));
    }

    let claude = launch.host.as_ref().map(claude_adapter_program);
    let sessions = OrrerySessions::new(SessionLayout::of(loaded), launch.version(), logger.clone(), claude);
    let sessions = Rc::new(sessions);
    let remote_sessions = RemoteSessions::new(loaded);
    let session_factory = Rc::new(StandingGrants {
        agents: agents.clone(),
        sessions: remote_sessions.over(sessions.clone()),
    });
    let capacity = remote_sessions.capacity.clone();
    let plugin_human_input = plugins.as_ref().and_then(|plugins| plugins.human_input.clone());
    let plugin_provider = plugins.as_ref().and_then(|plugins| plugins.workspace_provider.clone());
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        executors: Some(executors.clone()),
        // Every gate parks to the log, whatever `humanInput.mode` says in the config. A daemon that
        // prompted on a terminal nobody is watching, or auto-answered on a person's behalf, would fail
        // worse than pausing does: parked, the question is on `inputs.list` and `inputs.answer` settles
        // it, from this process or the next one. Only a port that a plugin set goes before that.
        human_input: Some(plugin_human_input.unwrap_or_else(|| Rc::new(PausingHumanInput))),
        workspace_provider: Some(plugin_provider.clone().unwrap_or(workspace_provider)),
        plan: Some(plan.clone()),
        logger: Some(logger.clone()),
        remote_session_cap: Some(Rc::new(move |remote| capacity.cap(remote))),
        // A pool step's earlier attempt went to one member; its receipt says which (#1237).
        delegated_member: Some(remote_sessions.delegated_member()),
        lease: RunLeaseOptions {
            holder: Some(holder.clone()),
            ..RunLeaseOptions::default()
        },
        ..OrchestratorOptions::new(stores, agents, workflows, templates, session_factory)
    });
    let slots = Rc::downgrade(&orchestrator);
    remote_sessions.capacity.on_change(move || pump(&slots));
    // Nobody is asked an owner's gate hooks until `serve_hook_dispatch`, which lifts this (#2600).
    if feature_enabled("hooks") {
        let own = loaded.config.hooks.clone();
        orchestrator.refuse_run.set(Some(Rc::new(move |workflow, generation| {
            let hooks = generation.map_or(own.as_ref(), |generation| generation.snapshot.config.hooks.as_ref());
            direct_run_hook_refusal(hooks, workflow)
        })));
    }

    let lifecycle_bus = match lifecycle {
        Some(lifecycle) => {
            let bus = lifecycle_bus(&orchestrator, &lifecycle, &logger)?;
            orchestrator.lifecycle_gates.set(Some(Rc::new(lifecycle)));
            remote_sessions.tell(&bus);
            Some(bus)
        }
        None => None,
    };

    let generations = Rc::new(boot_generations(loaded, &orchestrator, executors, inputs, plugins.as_ref()).await?);
    orchestrator.generations.set(Some(generations.clone()));
    sessions.read_from(&generations);
    remote_sessions.read_from(&generations);
    // Session caps are read from the current generation (#873): an applied edit that raises one lets
    // the steps queued for it go now rather than at the next release.
    let slots = Rc::downgrade(&orchestrator);
    let listening = vec![
        warn_experimental(&generations, &logger),
        generations.on_change(move |_| pump(&slots)),
    ];
    // Explicit and plugin ports and later facade replacements stay live, so every generation keeps this one.
    let live = Rc::downgrade(&orchestrator);
    orchestrator
        .generation_human_input
        .set(Some(Rc::new(move |_| match live.upgrade() {
            Some(orchestrator) => orchestrator.human_input.get(),
            None => Rc::new(PausingHumanInput),
        })));
    let booted = generations.current().snapshot.clone();
    orchestrator
        .generation_workspace_provider
        .set(Some(Rc::new(move |generation| match &plugin_provider {
            Some(provider) => plugin_workspace_provider(provider, &booted, generation),
            None => recorded_workspace_provider(generation),
        })));
    // Every start reads both, one without sign-in too: who owns a run and who may still use a secret must be
    // legible before the daemon takes anything on.
    let auth_dir = Path::new(&config_dir).join("auth");
    OwnershipStore::open(auth_dir.join(OWNERSHIP_FILE))?;
    CredentialStore::open(auth_dir.join(CREDENTIALS_FILE))?;
    let retry_claims = FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: store_dir.clone(),
        execution: orchestrator.stores().execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: config.admission_retry.as_ref().map(|limits| RetryLimits {
            max_claims_per_workspace: limits.max_claims_per_workspace,
            max_claims_per_principal: limits.max_claims_per_principal,
        }),
        lock_timeout_ms: None,
    })?;
    let retries = Rc::new(RegisteredRetryClaims::new(
        Rc::new(retry_claims.clone()),
        Rc::new(AdmissionRetryFaults),
    ));
    let direct_admissions =
        DirectAdmissionService::new(orchestrator.stores().clone(), retries.clone(), generations.clone())?;
    let checkpoint_admissions = CheckpointAdmissionService::new(orchestrator.clone(), retries.clone())?;
    let admissions: Rc<dyn AdmissionStore> = Rc::new(FileAdmissionStore::new(store_dir));
    let program = ProgramService::new(
        orchestrator.clone(),
        ProgramOptions {
            program_workflow_id: config.program.workflow.clone(),
            item_workflow_id: Some(config.program.item_workflow.clone()),
            submission: Some(ProgramSubmission {
                admissions: admissions.clone(),
                launches: generations.clone(),
                retries: Some(retries.clone()),
                authority: None,
            }),
        },
    )?;
    // However the daemon drives a program run to its end (answered and resumed included), its
    // Request settles (#2808). The app owns the service the hook settles with, and the hook holds it
    // weakly: the service holds the orchestrator, so a strong hook would keep both past the app.
    let settles = Rc::new(program.clone());
    let settling = Rc::downgrade(&settles);
    orchestrator.request_run_finished.set(Some(Rc::new(move |state| {
        let settles = settling.upgrade();
        Box::pin(async move {
            match settles {
                Some(settles) => settles.settle(&state).await.map(drop),
                // The app is gone, and nobody is left to be told.
                None => Ok(()),
            }
        })
    })));
    Ok(App {
        config_dir,
        logger,
        orchestrator,
        program,
        retries,
        direct_admissions: Rc::new(direct_admissions),
        checkpoint_admissions: Rc::new(checkpoint_admissions),
        retry_claims,
        admissions,
        generations,
        plan,
        remote_sessions,
        lifecycle: lifecycle_bus,
        plugins,
        holder,
        _settles: settles,
        _listening: listening,
    })
}

fn pump(orchestrator: &Weak<Orchestrator>) {
    if let Some(orchestrator) = orchestrator.upgrade() {
        orchestrator.session_slots.pump();
    }
}

fn agent_registry(config: &OrreryConfig, config_dir: &str) -> Result<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    AgentRegistry::from_config(
        config,
        system_clock(),
        Some(config_dir.to_owned()),
        orrery_hosts::create_host,
    )
}

struct Assets {
    workflows: WorkflowRegistry,
    templates: TemplateRegistry,
}

fn load_assets(config: &OrreryConfig, config_dir: &str) -> Result<Assets> {
    let paths = release_assets(&config.templates, &config.workflows)?;
    let templates = load_templates(&paths.templates, config_dir)?;
    let workflows = load_workflows(&paths.workflows, config_dir)?;
    Ok(Assets { workflows, templates })
}

fn workspace_inputs(config: &OrreryConfig, config_dir: &str) -> WorkspaceInputs {
    let kepler_task_dir = match &config.workspace {
        WorkspaceProviderConfig::Kepler(workspace) => {
            let configured = workspace.task_dir.clone();
            let given = configured.or_else(|| std::env::var("KEPLER_TASK_DIR").ok());
            Some(path::resolve(&[config_dir, given.as_deref().unwrap_or(config_dir)]))
        }
        _ => None,
    };
    WorkspaceInputs {
        config_dir: config_dir.to_owned(),
        kepler_task_dir,
    }
}

/// The store's own marker says which metadata backend it runs on (#339): files, or SQLite once
/// `orrery store sqlite switch` has moved it. A closed update start opens a SQLite store read-only, as
/// it opens everything else.
fn open_stores(store_dir: &str, store: &StoreOpening, logger: &Rc<dyn Logger>) -> Result<Stores> {
    let logger = Some(component(logger, "store"));
    match store.backend {
        StoreBackend::File => file_stores(store_dir, None, logger),
        StoreBackend::Sqlite => sqlite_stores(
            store_dir,
            SqliteStoresOptions {
                database: SqliteOptions {
                    read_only: store.read_only,
                    ..SqliteOptions::default()
                },
                logger,
                ..SqliteStoresOptions::default()
            },
        ),
    }
}

pub(crate) fn component(logger: &Rc<dyn Logger>, name: &str) -> Rc<dyn Logger> {
    logger.child(orrery_base::JsonObject::from_iter([(
        "component".to_owned(),
        name.into(),
    )]))
}

fn plan_service(config: &OrreryConfig, stores: &Stores, logger: &Rc<dyn Logger>) -> Result<PlanService> {
    let planning = &config.planning;
    Ok(PlanService::new(PlanServiceOptions {
        logger: Some(component(logger, "plan")),
        defaults: PlanDefaults {
            plan_key: planning.plan.clone(),
            plan_name: planning.plan_name.clone(),
            policy: from_value(to_value(&planning.policy)).map_err(OrreryError::foreign)?,
            risk_matrix: planning.risk_matrix.clone(),
        },
        ..PlanServiceOptions::new(Rc::new(stores.clone()))
    }))
}

fn check_workflows(
    workflows: &WorkflowRegistry,
    templates: &TemplateRegistry,
    agents: &AgentRegistry,
    executors: &NodeExecutorRegistry,
    logger: &dyn Logger,
) -> Result<()> {
    let context = ValidationContext {
        has_template: Some(Rc::new(|id| templates.has(id))),
        has_workflow: Some(Rc::new(|id| workflows.has(id))),
        has_agent: Some(Rc::new(|selector| agents.can_resolve(selector))),
        check_capabilities: Some(Rc::new(capability_checker(agents))),
        validate_custom_node: Some(Rc::new(|node| executors.validate_node(node))),
        ..ValidationContext::default()
    };
    let mut problems = Vec::new();
    for definition in workflows.list() {
        let checked = validate_workflow(definition, &context);
        let id = &definition.id;
        for error in checked.errors {
            problems.push(format!("{id}: {}: {}", error.path, error.message));
        }
        for warning in checked.warnings {
            logger.warn(
                &format!("workflow {id}: {}: {}", warning.path, warning.message),
                json!({}),
            );
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    Err(refused(
        ErrorCode::WorkflowInvalid,
        "workflow validation failed",
        problems,
    ))
}

fn refused(code: ErrorCode, what: &str, problems: Vec<String>) -> OrreryError {
    let lines: Vec<String> = problems.iter().map(|problem| format!("  - {problem}")).collect();
    OrreryError::new(code, format!("{what}:\n{}", lines.join("\n"))).with_details(json!({ "problems": problems }))
}

fn lifecycle_registry(logger: &Rc<dyn Logger>) -> LifecycleRegistry {
    let (gates, observers) = (logger.clone(), logger.clone());
    LifecycleRegistry::new(LifecycleRegistryOptions {
        gate_failed: Some(Rc::new(move |failure: &GateFailure| {
            let mut fields = json!({
                "gateId": failure.gate_id,
                "event": failure.event.as_str(),
                "runId": failure.run_id,
                "stepRunId": failure.step_run_id,
                "reason": failure.reason.as_str(),
                "code": failure.code,
                "message": failure.message,
                "counted": failure.counted.as_str(),
            });
            if let Json::Object(fields) = &mut fields {
                fields.retain(|_, value| !value.is_null());
            }
            gates.warn("lifecycle gate failed", fields);
        })),
        observer_failed: Some(Rc::new(move |failure: ObserverFailure| {
            observers.warn(
                "lifecycle observer failed",
                json!({
                    "event": failure.event.as_str(),
                    "cursor": to_value(&failure.cursor),
                    "reason": failure.reason.as_str(),
                    "message": failure.message,
                }),
            );
        })),
        ..LifecycleRegistryOptions::default()
    })
}

/// The lifecycle bus over the public run log and the plan journal, after durability (#1932).
fn lifecycle_bus(
    orchestrator: &Orchestrator,
    lifecycle: &LifecycleRegistry,
    logger: &Rc<dyn Logger>,
) -> Result<LifecycleBus> {
    let stores = orchestrator.stores();
    let logger = logger.clone();
    let bus = LifecycleBus::new(LifecycleBusOptions {
        plans: Some(stores.plan.journal.clone()),
        problem: Some(Rc::new(move |problem: LifecycleProblem| {
            let mut fields = json!({ "message": problem.message });
            if let Some(log) = &problem.log {
                fields["source"] = to_value(&log.source);
                fields["key"] = log.key.as_str().into();
            }
            if let Some(cause) = &problem.cause {
                fields["cause"] = cause.message().into();
            }
            logger.warn("lifecycle bus", fields);
        })),
        ..LifecycleBusOptions::new(stores.events.clone())
    });
    bus.start();
    if lifecycle.observing() {
        bus.subscribe(lifecycle.consumer(), None)?;
    }
    Ok(bus)
}

async fn boot_generations(
    loaded: &LoadedConfig,
    orchestrator: &Rc<Orchestrator>,
    executors: Rc<NodeExecutorRegistry>,
    workspace_inputs: WorkspaceInputs,
    plugins: Option<&Plugins>,
) -> Result<ConfigurationGenerations> {
    let stores = orchestrator.stores();
    let admission: Weak<Orchestrator> = Rc::downgrade(orchestrator);
    let admission: Weak<dyn orrery_run::orchestrator::Orchestrator> = admission;
    let config_dir = loaded.config_dir.clone();
    let inputs = workspace_inputs.clone();
    let (node_types, validating) = (executors.clone(), executors.clone());
    let options = GenerationOptions {
        store: Rc::new(stores.execution.clone()),
        workflows: stores.workflows.clone(),
        load_assets: Rc::new(move |candidate: OrreryConfig| {
            let assets = applied_assets(&candidate, &config_dir, inputs.clone());
            Box::pin(async move { assets })
        }),
        admission: Rc::new(admission),
        validate_custom_node: Some(Rc::new(move |node| validating.validate_node(node))),
        node_types: Some(Rc::new(move || node_types.types())),
        restore_plugin_executors: Some(restore_plugin_executors(plugins.cloned())),
    };
    // The bytes must still say what this process loaded before they are labelled active.
    let saved = match &loaded.config_file {
        Some(file) => Some(saved_revision(file, &loaded.config).await?),
        None => None,
    };
    let supplied = !loaded.config.plugins.is_empty();
    let assets = GenerationAssets {
        // What plugins supplied is held by this process, and a generation says that it was.
        agents: supplied.then(|| orchestrator.agents.clone()),
        executors: supplied.then_some(executors),
        plugin_restoration: plugins.and_then(|plugins| plugins.restoration.clone()),
        runtime_fingerprint: plugins.and_then(|plugins| plugins.runtime_fingerprint.clone()),
        runtime_bootstrap_bound: plugins.is_some_and(|plugins| plugins.bootstrap_bound),
        workspace_inputs: Some(workspace_inputs),
        workflows: orchestrator
            .workflows
            .list()
            .map(|workflow| (**workflow).clone())
            .collect(),
        templates: orchestrator.templates.list().cloned().collect(),
    };
    let generations =
        ConfigurationGenerations::boot(options, &loaded.config, &saved.unwrap_or_default(), Some(assets)).await?;
    Ok(generations.with_start_problem(start_problem(loaded.config_dir.clone())))
}

/// What a start with another configuration would refuse it for (#2603).
fn start_problem(config_dir: String) -> StartProblemCheck {
    // What such a start would run a workflow with: no plugin's executor.
    let executors = Rc::new(built_in_executors());
    Rc::new(move |candidate: OrreryConfig| {
        let executors = executors.clone();
        let inputs = StartInputs {
            kepler_task_dir: workspace_inputs(&candidate, &config_dir).kepler_task_dir,
            config_dir: config_dir.clone(),
            validate_remotes: Some(validate_remotes),
            validate_custom_node: Some(Rc::new(move |node| executors.validate_node(node))),
        };
        Box::pin(async move { configuration_start_problem(&candidate, &inputs).await })
    })
}

/// What an edited configuration names, when it is applied.
fn applied_assets(
    candidate: &OrreryConfig,
    config_dir: &str,
    workspace_inputs: WorkspaceInputs,
) -> Result<GenerationAssets> {
    if !candidate.plugins.is_empty() {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            "plugin asset refresh requires restart",
        ));
    }
    let paths = release_assets(&candidate.templates, &candidate.workflows)?;
    // The other way round than at the start: of a broken workflow and a broken template, this is said first.
    let workflows = load_workflows(&paths.workflows, config_dir)?;
    let templates = load_templates(&paths.templates, config_dir)?;
    Ok(GenerationAssets {
        workspace_inputs: Some(workspace_inputs),
        workflows: workflows.list().map(|workflow| (**workflow).clone()).collect(),
        templates: templates.list().cloned().collect(),
        ..GenerationAssets::default()
    })
}

async fn saved_revision(file: &str, config: &OrreryConfig) -> Result<String> {
    let saved = fs::read_text(file).await?;
    let parsed = parse_config(&parse_config_file(file, &saved)?).map_err(OrreryError::foreign)?;
    // As text, for the order of agents' roles, secrets and the like counts too.
    if stringify(&parsed) != stringify(config) {
        return Err(OrreryError::new(
            ErrorCode::ConfigStale,
            "configuration changed during startup; restart bootstrap",
        ));
    }
    Ok(sha256_hex(&saved))
}

/// The experimental features of the active configuration.
fn opt_ins(generations: &ConfigurationGenerations) -> OptIns {
    experimental_opt_ins(&generations.effective_config())
}

/// A flag that carries a warning (the Claude Agent SDK route) is named in the log whenever a
/// configuration with it on becomes active, at start and after an applied edit.
fn warn_experimental(generations: &Rc<ConfigurationGenerations>, logger: &Rc<dyn Logger>) -> Subscription {
    let (active, logger) = (Rc::downgrade(generations), logger.clone());
    let warned = RefCell::new(IndexSet::new());
    let warn = move || {
        let Some(generations) = active.upgrade() else { return };
        let opt_ins = opt_ins(&generations);
        let context = FeatureContext {
            opt_ins: Some(&opt_ins),
            ..FeatureContext::default()
        };
        let on: IndexSet<&str> = features_at(FeatureStage::Experimental)
            .into_iter()
            .filter(|flag| flag.warning.is_some() && feature_enabled_in(flag.name, &context))
            .map(|flag| flag.name)
            .collect();
        for name in on.difference(&warned.borrow()) {
            logger.warn(feature_warning(name), json!({ "feature": name }));
        }
        warned.replace(on);
    };
    warn();
    generations.on_change(move |_| warn())
}

/// A plugin's provider, for a run of the generation this process booted with. It is code that may hold
/// anything, so it stands in for another generation's only when that one ran on the same plugin runtime,
/// whose fingerprint includes the lifetime of the process.
fn plugin_workspace_provider(
    provider: &Rc<dyn WorkspaceProvider>,
    booted: &GenerationSnapshot,
    generation: &GenerationMaterial,
) -> Result<Rc<dyn WorkspaceProvider>> {
    let snapshot = &generation.snapshot;
    let fingerprint = &booted.runtime_fingerprint;
    if snapshot.id != booted.id && (fingerprint.is_none() || snapshot.runtime_fingerprint != *fingerprint) {
        return Err(OrreryError::new(
            ErrorCode::RunState,
            "plugin workspace provider cannot be restored for a different plugin runtime",
        ));
    }
    Ok(provider.clone())
}

/// The workspace provider of the configuration a run was admitted under.
fn recorded_workspace_provider(generation: &GenerationMaterial) -> Result<Rc<dyn WorkspaceProvider>> {
    let unavailable = |what: &str| OrreryError::new(ErrorCode::RunState, what);
    let snapshot = &generation.snapshot;
    let inputs = snapshot
        .workspace_inputs
        .as_ref()
        .filter(|inputs| !inputs.config_dir.is_empty())
        .ok_or_else(|| unavailable("recorded workspace configuration directory is unavailable"))?;
    let kepler = matches!(snapshot.config.workspace, WorkspaceProviderConfig::Kepler(_));
    if kepler && inputs.kepler_task_dir.as_deref().is_none_or(str::is_empty) {
        return Err(unavailable("recorded Kepler workspace inputs are unavailable"));
    }
    make_workspace_provider(
        &snapshot.config,
        &inputs.config_dir,
        &generation.agents,
        inputs.kepler_task_dir.as_deref(),
    )
}
