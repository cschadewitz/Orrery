//! Immutable launch generations, from packages/engine/src/configuration-generation.ts. Persistence
//! uses the existing protected execution store.

mod changes;
mod launch;
mod runtime;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, Listeners, LocalBoxFuture, OrreryError, Result, Subscription};
use orrery_contracts::agents::AgentRegistry;
use orrery_core::template::PromptTemplate;
use orrery_core::workflow::{NodeValidation, OneOffCheckContext, ValidationContext};
use orrery_hooks::generated::plugin::PluginRestorationRecord;
use orrery_js::json::{from_value, to_value};
use orrery_js::string::compare;
use orrery_model::generated::config::ORRERY_CONFIG_SCHEMA;
use orrery_model::{EVAL_GIVEN_NODE, NodeDef, OrreryConfig, WorkflowDefinition};
use orrery_protocol::generated::config::{
    ConfigApplyResult, ConfigApplyResultOutcome, ConfigApplyResultValidation, ConfigApplyResultValidationErrors,
    ConfigGenerationStatus, ConfigGenerationStatusState, ConfigValidationError,
};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot, Generations, WorkspaceInputs};
use orrery_run::orchestrator::{Orchestrator, StartRunOptions};
use orrery_run::step::NodeExecutorRegistry;
use orrery_schema::{Segment, ZodError};
use orrery_store::{ExecutionStore, WorkflowVersionStore};

pub use changes::{RELOADABLE_CONFIG_FIELDS, WorkflowChange, restart_required};
use changes::{candidate_invalid, candidate_issue, unknown_fields, workflow_changes};
use launch::GenerationLaunch;
use runtime::{Runtime, read_snapshot};

use crate::launch::{CapturedLaunch, LaunchCheck, LaunchPurpose, LaunchSelection, Launches, RecordedLaunch};

/// Where generations are kept: the protected execution store.
#[async_trait(?Send)]
pub trait GenerationStore {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>>;
    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()>;
}

#[async_trait(?Send)]
impl GenerationStore for Rc<dyn ExecutionStore> {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        (**self).get_generation(id).await
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        (**self).put_generation(id, snapshot).await
    }
}

/// What a configuration names, loaded.
#[derive(Clone, Default)]
pub struct GenerationAssets {
    pub executors: Option<Rc<NodeExecutorRegistry>>,
    pub plugin_restoration: Option<Vec<PluginRestorationRecord>>,
    /// Resolved built-in provider inputs, kept only in the protected generation.
    pub workspace_inputs: Option<WorkspaceInputs>,
    /// Executable plugin hosts are held by this provider, never written to the snapshot.
    pub agents: Option<Rc<AgentRegistry>>,
    /// The trusted loader's digest of the executable runtime behind `agents` (plugin modules,
    /// plugin-supplied ports). A later provider stands in for this one's hosts only when its own
    /// boot reports the same digest; absent, plugin-bound material never outlives this provider.
    pub runtime_fingerprint: Option<String>,
    /// Current executable mutations must also reject older unbound generations.
    pub runtime_bootstrap_bound: bool,
    pub workflows: Vec<WorkflowDefinition>,
    pub templates: Vec<PromptTemplate>,
}

/// The integration binds these operations to the existing orchestrator, never to an RPC caller.
#[async_trait(?Send)]
pub trait GenerationAdmission {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck>;
    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String>;
}

/// The orchestrator holds the generations, so they hold it weakly.
#[async_trait(?Send)]
impl GenerationAdmission for Weak<dyn Orchestrator> {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        let orchestrator = self.upgrade().ok_or_else(unavailable)?;
        let checked = orchestrator.validate_start_run(&options, Some(generation)).await?;
        Ok(LaunchCheck {
            git_ref_object: checked.git_ref_object,
        })
    }

    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        let orchestrator = self.upgrade().ok_or_else(unavailable)?;
        orchestrator.start_run(options, Some(generation)).await
    }
}

pub type LoadAssets = Rc<dyn Fn(OrreryConfig) -> LocalBoxFuture<'static, Result<GenerationAssets>>>;
pub type ValidateCustomNode = Rc<dyn Fn(&NodeDef) -> Option<NodeValidation>>;
pub type RestorePluginExecutors =
    Rc<dyn Fn(Rc<GenerationSnapshot>) -> LocalBoxFuture<'static, Result<Rc<NodeExecutorRegistry>>>>;

/// What would stop a daemon from starting with a configuration (#2603).
pub type StartProblemCheck = Rc<dyn Fn(OrreryConfig) -> LocalBoxFuture<'static, Result<Option<ConfigValidationError>>>>;

#[derive(Clone)]
pub struct GenerationOptions {
    pub store: Rc<dyn GenerationStore>,
    pub workflows: Rc<dyn WorkflowVersionStore>,
    pub load_assets: LoadAssets,
    pub admission: Rc<dyn GenerationAdmission>,
    pub validate_custom_node: Option<ValidateCustomNode>,
    /// The node types the runtime has executors for when a generation carries none of its own (no
    /// plugins), as `validate_custom_node` stands in for its checks (#1376).
    pub node_types: Option<Rc<dyn Fn() -> Vec<String>>>,
    /// Trusted loader: isolated candidate, only recorded non-secret inputs, never current
    /// registrations.
    pub restore_plugin_executors: Option<RestorePluginExecutors>,
}

/// An activation, as its listeners hear of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationChange {
    pub status: ConfigGenerationStatus,
    pub workflows: Vec<WorkflowChange>,
}

fn unavailable() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "recorded configuration generation is missing or invalid",
    )
}

fn stale(next: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigStale,
        format!("active configuration changed; refresh before {next}"),
    )
}

/// A saved document, read as a configuration.
struct Candidate {
    config: Result<Json, ZodError>,
    /// The fields that the schema strips. An apply must not silently accept them.
    unknown: Vec<String>,
}

impl Candidate {
    fn read(raw: Option<&Json>) -> Self {
        match ORRERY_CONFIG_SCHEMA.safe_parse_optional(raw) {
            Ok(first) => Candidate {
                unknown: raw.map(|raw| unknown_fields(raw, &first)).unwrap_or_default(),
                config: ORRERY_CONFIG_SCHEMA.safe_parse(&first),
            },
            Err(error) => Candidate {
                config: Err(error),
                unknown: Vec::new(),
            },
        }
    }
}

pub struct ConfigurationGenerations {
    runtime: Runtime,
    active: RefCell<Rc<GenerationMaterial>>,
    /// Absent, nothing is checked.
    start_problem: Option<StartProblemCheck>,
    listeners: Listeners<GenerationChange>,
}

impl ConfigurationGenerations {
    /// Boot adopts the saved config. Old runs restore their own recorded generation, never this one.
    pub async fn boot(
        options: GenerationOptions,
        config: &OrreryConfig,
        saved_revision: &str,
        assets: Option<GenerationAssets>,
    ) -> Result<Self> {
        let mut runtime = Runtime::new(options);
        let config = ORRERY_CONFIG_SCHEMA.parse(&to_value(config))?;
        let config = ORRERY_CONFIG_SCHEMA.parse(&config)?;
        let config = from_value(config).map_err(OrreryError::foreign)?;
        let material = runtime.prepare(config, saved_revision, assets, None).await?;
        runtime.persist(&material).await?;
        runtime.booted(material.snapshot.clone());
        Ok(ConfigurationGenerations {
            runtime,
            active: RefCell::new(material),
            start_problem: None,
            listeners: Listeners::new(),
        })
    }

    /// The TypeScript's `startProblem` option: only the daemon gives one.
    #[must_use]
    pub fn with_start_problem(self, check: StartProblemCheck) -> Self {
        ConfigurationGenerations {
            start_problem: Some(check),
            ..self
        }
    }

    /// The generation that new runs are admitted under.
    pub fn current(&self) -> Rc<GenerationMaterial> {
        self.active.borrow().clone()
    }

    pub fn effective_config(&self) -> Json {
        to_value(&self.current().snapshot.config)
    }

    /// What a workflow draft is validated against (#180): the active generation's templates,
    /// workflows and agents, and the node executors that validate custom node types - the same
    /// checks a generation passes before it is activated, so a draft that validates clean here is
    /// one publication will accept.
    pub fn validation_context(&self) -> ValidationContext<'static> {
        let material = self.current();
        runtime::validation_context(&material, self.custom_node_check(&material))
    }

    /// The same checks for a one-off workflow (#2442), which needs the published workflows
    /// themselves.
    pub fn one_off_context(&self, material: &Rc<GenerationMaterial>) -> OneOffCheckContext<'static> {
        runtime::one_off_context(material, self.custom_node_check(material))
    }

    fn custom_node_check(&self, material: &GenerationMaterial) -> Option<ValidateCustomNode> {
        self.runtime.options.validate_custom_node.clone().or_else(|| {
            let executors = material.executors.clone()?;
            Some(Rc::new(move |node: &NodeDef| executors.validate_node(node)) as ValidateCustomNode)
        })
    }

    /// The `custom:*` node types the active generation can run (#1376): what the workflow editor
    /// offers beside the built-in nine. A generation's own executors (its plugins') when it has
    /// them, else the runtime's, the same fallback a step's executor takes.
    pub fn custom_node_types(&self) -> Vec<String> {
        let mut types = match (&self.current().executors, &self.runtime.options.node_types) {
            (Some(executors), _) => executors.types(),
            (None, Some(types)) => types(),
            (None, None) => Vec::new(),
        };
        // One is Orrery's own, and refused in any workflow a person writes (#2472).
        types.retain(|node_type| node_type.starts_with("custom:") && node_type != EVAL_GIVEN_NODE);
        types.sort_by(|a, b| compare(a, b));
        types
    }

    pub fn on_change(&self, listener: impl Fn(&GenerationChange) + 'static) -> Subscription {
        self.listeners.subscribe(listener)
    }

    /// `raw` is the saved document, `None` when it could not be read.
    pub fn status(&self, raw: Option<&Json>, saved_revision: &str) -> ConfigGenerationStatus {
        self.status_of(&Candidate::read(raw), saved_revision)
    }

    fn status_of(&self, candidate: &Candidate, saved_revision: &str) -> ConfigGenerationStatus {
        let active = self.current().snapshot.clone();
        let mut restart = Vec::new();
        if let Ok(config) = &candidate.config {
            restart = restart_required(&to_value(&active.config), config);
            restart.extend(candidate.unknown.iter().cloned());
            restart.sort_by(|a, b| compare(a, b));
        }
        let state = if candidate.config.is_err() {
            ConfigGenerationStatusState::Invalid
        } else if !restart.is_empty() {
            ConfigGenerationStatusState::RestartRequired
        } else if saved_revision == active.saved_revision {
            ConfigGenerationStatusState::Active
        } else {
            ConfigGenerationStatusState::Pending
        };
        ConfigGenerationStatus {
            saved_revision: saved_revision.to_owned(),
            active_generation: active.id.clone(),
            active_revision: active.saved_revision.clone(),
            state,
            restart_required: restart,
        }
    }

    /// Why a daemon could not start with this candidate, for a save that waits for a restart (#2603). A
    /// change that applies without one is checked by `apply`, and `None` here.
    pub async fn restart_problem(&self, raw: Option<&Json>) -> Result<Option<ConfigValidationError>> {
        let candidate = Candidate::read(raw);
        let status = self.status_of(&candidate, "");
        let (Ok(config), Some(check)) = (candidate.config, &self.start_problem) else {
            return Ok(None);
        };
        let config = from_value::<OrreryConfig>(config).map_err(OrreryError::foreign)?;
        if status.restart_required.is_empty() && config.plugins.is_empty() {
            return Ok(None);
        }
        check(config).await
    }

    /// Called under the config file writer's lock; `recheck` also detects noncooperating external
    /// edits.
    pub async fn apply(
        &self,
        raw: Option<&Json>,
        saved_revision: &str,
        expected_generation: &str,
        validate_only: bool,
        recheck: &dyn Fn() -> LocalBoxFuture<'static, Result<()>>,
    ) -> Result<ConfigApplyResult> {
        let previous = self.current();
        if previous.snapshot.id != expected_generation {
            return Err(stale("applying"));
        }
        let candidate = Candidate::read(raw);
        let mut status = self.status_of(&candidate, saved_revision);
        let result = |outcome, status, errors| ConfigApplyResult {
            outcome,
            status,
            validation: ConfigApplyResultValidation { errors },
        };
        let invalid = |status, errors| Ok(result(ConfigApplyResultOutcome::Invalid, status, errors));
        let config = match candidate.config {
            Ok(config) => from_value::<OrreryConfig>(config).map_err(OrreryError::foreign)?,
            Err(error) => {
                let errors = error.issues.iter().map(|issue| ConfigApplyResultValidationErrors {
                    path: dotted(&issue.path),
                    message: "invalid configuration value".to_owned(),
                });
                return invalid(status, errors.collect());
            }
        };
        if !config.plugins.is_empty() && status.restart_required.is_empty() {
            status.state = ConfigGenerationStatusState::RestartRequired;
            status.restart_required = vec!["plugins".to_owned()];
        }
        if !status.restart_required.is_empty() {
            let problem = match &self.start_problem {
                Some(check) => check(config).await?,
                None => None,
            };
            if let Some(ConfigValidationError { path, message }) = problem {
                return invalid(status, vec![ConfigApplyResultValidationErrors { path, message }]);
            }
            return Ok(result(ConfigApplyResultOutcome::RestartRequired, status, Vec::new()));
        }
        let candidate = match self.candidate(config, saved_revision, &previous).await {
            Ok(candidate) => candidate,
            // Parsers and plugins can include source bytes in errors. Never send those over apply.
            Err(error) => {
                let issue = candidate_issue(&error).unwrap_or_else(|| ConfigApplyResultValidationErrors {
                    path: "workflows".to_owned(),
                    message: "candidate assets could not be loaded; inspect their syntax and references".to_owned(),
                });
                return invalid(status, vec![issue]);
            }
        };
        let unchanged = || {
            let same = Rc::ptr_eq(&self.active.borrow(), &previous);
            if same { Ok(()) } else { Err(stale("applying")) }
        };
        recheck().await?;
        unchanged()?;
        if validate_only {
            return Ok(result(ConfigApplyResultOutcome::Validated, status, Vec::new()));
        }
        let alike = GenerationSnapshot {
            id: previous.snapshot.id.clone(),
            ..(*candidate.snapshot).clone()
        };
        if alike == *previous.snapshot {
            return Ok(result(ConfigApplyResultOutcome::Unchanged, status, Vec::new()));
        }
        self.runtime.persist(&candidate).await?;
        recheck().await?;
        unchanged()?;
        // The only activation point; no await between compare and swap.
        self.active.replace(candidate.clone());
        let status = self.status(raw, saved_revision);
        self.listeners.emit(&GenerationChange {
            status: status.clone(),
            workflows: workflow_changes(&previous.snapshot, &candidate.snapshot),
        });
        Ok(result(ConfigApplyResultOutcome::Applied, status, Vec::new()))
    }

    async fn candidate(
        &self,
        config: OrreryConfig,
        saved_revision: &str,
        previous: &Rc<GenerationMaterial>,
    ) -> Result<Rc<GenerationMaterial>> {
        let candidate = self.runtime.prepare(config, saved_revision, None, Some(self)).await?;
        let program = |material: &GenerationMaterial| {
            let program = &material.snapshot.config.program;
            [
                ("workflow", program.workflow.clone()),
                ("itemWorkflow", program.item_workflow.clone()),
            ]
        };
        for ((field, value), (_, before)) in program(&candidate).into_iter().zip(program(previous)) {
            if (value != before || previous.workflows.has(&value)) && !candidate.workflows.has(&value) {
                let path = format!("program.{field}");
                return Err(candidate_invalid(&path, "selected workflow is not registered"));
            }
        }
        Ok(candidate)
    }

    /// No fallback to the current one. Validates protected definitions, or legacy version-store
    /// pins, on each restore.
    pub async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        self.runtime.restore(id).await
    }

    /// Whether `material` is the recorded generation `id` under another id (#2677): every start of the
    /// daemon makes a new generation, so a start proposed before a restart names one that is gone while the
    /// configuration is the same. Everything recorded has to match but the ids this process drew, and a
    /// runtime it did not draw itself has to have been reported as the same one. The launch is captured from
    /// `material` either way: the old generation is only compared, never run.
    async fn unchanged_since(&self, id: &str, material: &GenerationMaterial) -> bool {
        let recorded = self.runtime.options.store.get_generation(id).await;
        let Some(before) = recorded.ok().flatten().as_ref().and_then(read_snapshot) else {
            return false;
        };
        // As a store returns it, so that what JSON drops is absent from both.
        let Some(now) = read_snapshot(&to_value(&*material.snapshot)) else {
            return false;
        };
        let reported = before.runtime_binding.is_some() && before.runtime_fingerprint.is_some();
        if before.id != id || (before.runtime_binding != now.runtime_binding && !reported) {
            return false;
        }
        let same = |snapshot: GenerationSnapshot| GenerationSnapshot {
            id: String::new(),
            runtime_binding: None,
            ..snapshot
        };
        same(before) == same(now)
    }

    async fn capture_material(
        &self,
        selection: LaunchSelection,
        material: Rc<GenerationMaterial>,
        recorded_request_id: Option<String>,
    ) -> Result<Rc<dyn CapturedLaunch>> {
        let options = &self.runtime.options;
        let launch = GenerationLaunch::capture(options, selection, material, recorded_request_id, None);
        Ok(Rc::new(launch.await?))
    }

    /// Capture a launch of a workflow Orrery itself writes and no configuration lists (#2472), from
    /// the configuration in use. Nothing is recorded, so this launch only checks: record the
    /// definition in the workflow-version store, then start it by its identity with
    /// `restore_direct_launch`.
    pub async fn capture_unlisted(
        &self,
        write: impl FnOnce(&Rc<GenerationMaterial>) -> Result<WorkflowDefinition>,
    ) -> Result<(Arc<WorkflowDefinition>, Rc<dyn CapturedLaunch>)> {
        // Capture before the first await.
        let material = self.current();
        let definition = Arc::new(write(&material)?);
        let selection = LaunchSelection {
            workflow_version: Some(definition.version.clone()),
            ..LaunchSelection::workflow(&definition.id)
        };
        let options = &self.runtime.options;
        let launch = GenerationLaunch::capture(options, selection, material, None, Some(definition.clone())).await?;
        Ok((definition, Rc::new(launch)))
    }
}

fn dotted(path: &[Segment]) -> String {
    let parts: Vec<String> = path
        .iter()
        .map(|part| match part {
            Segment::Key(key) => key.clone(),
            Segment::Index(index) => index.to_string(),
        })
        .collect();
    parts.join(".")
}

#[async_trait(?Send)]
impl Generations for ConfigurationGenerations {
    fn current(&self) -> Rc<GenerationMaterial> {
        ConfigurationGenerations::current(self)
    }

    async fn restore(&self, id: &str) -> Result<Rc<GenerationMaterial>> {
        ConfigurationGenerations::restore(self, id).await
    }
}

fn recorded(purpose: LaunchPurpose, recorded: RecordedLaunch) -> LaunchSelection {
    LaunchSelection {
        purpose,
        workflow_id: Some(recorded.workflow.id),
        workflow_version: Some(recorded.workflow.version),
        expected_workflow_revision: Some(recorded.workflow.revision),
        expected_config_generation: None,
        across_restart: false,
    }
}

#[async_trait(?Send)]
impl Launches for ConfigurationGenerations {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        // Capture before the first await.
        let material = self.current();
        if let Some(expected) = &selection.expected_config_generation
            && *expected != material.snapshot.id
            && !(selection.across_restart && self.unchanged_since(expected, &material).await)
        {
            return Err(stale("launching"));
        }
        self.capture_material(selection, material, None).await
    }

    /// Distinct from fresh capture: never expose historical selection directly to RPC callers.
    async fn restore_launch(&self, launch: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        if request_id.is_empty() {
            return Err(unavailable());
        }
        let material = self.restore(&launch.generation_id).await?;
        let selection = recorded(LaunchPurpose::Request, launch);
        self.capture_material(selection, material, Some(request_id.to_owned()))
            .await
    }

    async fn restore_direct_launch(&self, launch: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        let material = self.restore(&launch.generation_id).await?;
        self.capture_material(recorded(LaunchPurpose::Workflow, launch), material, None)
            .await
    }
}

/// `{ generationValidation }` of a refused candidate, whose text is safe to send.
fn validation_details(path: &str, message: &str) -> JsonObject {
    let issue = JsonObject::from_iter([("path".to_owned(), path.into()), ("message".to_owned(), message.into())]);
    JsonObject::from_iter([("generationValidation".to_owned(), issue.into())])
}
