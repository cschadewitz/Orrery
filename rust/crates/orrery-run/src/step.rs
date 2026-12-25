//! What an executor gets and gives back, from packages/engine/src/executors/types.ts.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Result};
use orrery_core::expr::{JsObject, JsValue};

use crate::human_input::HumanInputPort;
use crate::model::{
    AgentNodeSubagents, AgentRegistry, AgentSelector, AgentSession, Artifact, ArtifactRef, ArtifactSpec, EventDraft,
    NodeDef, NodeIssue, NodeValidation, OpenSessionSubagent, OrreryEvent, RunOverrides, RunState, StepResult, StepRun,
    Stores, TemplateRegistry, WorkflowDefinition, WorkflowGraph, WorkflowRegistry, Workspace,
};
use crate::orchestrator::{ForkPoint, StepFork};
use crate::run_context::RunContext;
use crate::services::Services;

/// An artifact with its content.
#[derive(Clone, Debug)]
pub struct ResolvedArtifact {
    pub artifact: Artifact,
    /// The body as text; for a binary artifact, what it is and where instead (`binary_artifact`).
    pub content: String,
}

impl ResolvedArtifact {
    /// `{ ...artifact, content }`, as expressions and templates read it.
    pub fn to_json(&self) -> Result<Json> {
        let mut view = orrery_js::json::to_value(&self.artifact);
        view["content"] = Json::String(self.content.clone());
        Ok(view)
    }
}

/// Whether a failed step may have changed something outside the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepEffect {
    None,
    Repeatable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StepError {
    pub code: ErrorCode,
    pub message: String,
    pub details: Option<JsonObject>,
}

impl StepError {
    /// `details` is an object.
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>, details: Json) -> Self {
        StepError {
            code: code.into(),
            message: message.into(),
            details: match details {
                Json::Object(details) => Some(details),
                _ => None,
            },
        }
    }

    /// `new OrreryError(error.code, error.message, error.details)`.
    pub fn into_error(self) -> OrreryError {
        let error = OrreryError::new(self.code, self.message);
        match self.details {
            Some(details) => error.with_details(Json::Object(details)),
            None => error,
        }
    }
}

#[derive(Clone, Debug)]
pub enum StepOutcome {
    Completed {
        result: StepResult,
    },
    Failed {
        error: StepError,
        retryable: bool,
        effect: Option<StepEffect>,
    },
    Paused {
        reason: String,
        details: Option<JsonObject>,
    },
}

impl StepOutcome {
    pub fn completed(result: StepResult) -> Self {
        StepOutcome::Completed { result }
    }

    /// `completed({ data })`, with no artifacts.
    pub fn completed_data(data: JsonObject) -> Self {
        StepOutcome::Completed {
            result: StepResult {
                data: data.into_iter().collect(),
                ..StepResult::default()
            },
        }
    }

    pub fn failed(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        let error = StepError {
            code: code.into(),
            message: message.into(),
            details: None,
        };
        StepOutcome::Failed {
            error,
            retryable: false,
            effect: None,
        }
    }

    pub fn paused(reason: impl Into<String>) -> Self {
        StepOutcome::Paused {
            reason: reason.into(),
            details: None,
        }
    }

    /// Set `details` of a failed or paused outcome.
    #[must_use]
    pub fn with_details(mut self, fields: Json) -> Self {
        let Json::Object(fields) = fields else { return self };
        match &mut self {
            StepOutcome::Failed { error, .. } => error.details = Some(fields),
            StepOutcome::Paused { details, .. } => *details = Some(fields),
            StepOutcome::Completed { .. } => {}
        }
        self
    }

    /// Mark a failed outcome as one a retry may fix.
    #[must_use]
    pub fn retryable(mut self) -> Self {
        if let StepOutcome::Failed { retryable, .. } = &mut self {
            *retryable = true;
        }
        self
    }

    #[must_use]
    pub fn with_effect(mut self, value: StepEffect) -> Self {
        if let StepOutcome::Failed { effect, .. } = &mut self {
            *effect = Some(value);
        }
        self
    }
}

/// Where a produced artifact came from, for its record: the `extra` of `recordBinaryArtifact`.
#[derive(Clone, Debug, Default)]
pub struct ArtifactProvenanceInput {
    pub path: Option<String>,
    pub parents: Option<Vec<String>>,
    pub agent_session_id: Option<String>,
    pub agent_id: Option<String>,
}

/// The `extra` of `recordArtifact`: an [`ArtifactProvenanceInput`] and what only text has.
#[derive(Default)]
pub struct RecordArtifact {
    pub path: Option<String>,
    pub parents: Option<Vec<String>>,
    pub agent_session_id: Option<String>,
    pub agent_id: Option<String>,
    /// Looks at the text as it was stored. A returned message refuses the artifact.
    pub check: Option<Box<dyn Fn(&str) -> Option<String>>>,
    pub json: Option<Json>,
}

impl From<ArtifactProvenanceInput> for RecordArtifact {
    fn from(from: ArtifactProvenanceInput) -> Self {
        RecordArtifact {
            path: from.path,
            parents: from.parents,
            agent_session_id: from.agent_session_id,
            agent_id: from.agent_id,
            ..RecordArtifact::default()
        }
    }
}

#[derive(Clone, Debug)]
pub enum ChildTarget {
    Workflow(String),
    Inline {
        graph: Rc<WorkflowGraph>,
        inline_id: String,
    },
}

#[derive(Clone, Default)]
pub struct RunChildOptions {
    pub vars: Option<JsonObject>,
    /// See `StartRunOptions::undefined_vars`.
    pub undefined_vars: Vec<String>,
    pub branch: Option<String>,
    pub workspace: Option<Workspace>,
    pub work_item_id: Option<String>,
    pub signal: Option<AbortSignal>,
    pub overrides: Option<RunOverrides>,
}

#[derive(Clone, Default)]
pub struct StepSessionOptions {
    pub workspace: Option<Workspace>,
    pub fork: Option<StepFork>,
    pub subagents: Option<Vec<OpenSessionSubagent>>,
    pub read_only: Option<bool>,
}

/// An open session and what gives its slot back. Call `release` on every path.
pub struct StepSession {
    pub session: Rc<dyn AgentSession>,
    pub release: Box<dyn FnOnce() -> LocalBoxFuture<'static, Result<()>>>,
}

/// What an executor can do while its step runs.
///
/// The TypeScript also puts the plan service, the peer delivery, the prompt and completion gates,
/// the memory brief and the revision input here. Those reach an executor through `services`, so
/// that this crate need not know them.
#[async_trait(?Send)]
pub trait StepContext {
    fn run(&self) -> &Rc<RunContext>;
    /// The step as it is now. It changes as events are recorded, so read it again after an
    /// `.await` where the TypeScript reads `ctx.step` again.
    fn step(&self) -> StepRun;
    fn step_id(&self) -> &str;
    fn node_id(&self) -> &str;
    fn node(&self) -> &Rc<NodeDef>;
    fn definition(&self) -> &Arc<WorkflowDefinition>;
    fn workspace(&self) -> &Workspace;
    fn signal(&self) -> &AbortSignal;
    fn logger(&self) -> &Rc<dyn Logger>;
    fn clock(&self) -> &Rc<dyn Clock>;
    fn artifact_watch_poll_ms(&self) -> Option<i64>;
    fn stores(&self) -> &Rc<Stores>;
    fn agents(&self) -> &Rc<AgentRegistry>;
    fn templates(&self) -> &Rc<TemplateRegistry>;
    fn workflows(&self) -> &Rc<WorkflowRegistry>;
    fn human_input(&self) -> &Rc<dyn HumanInputPort>;
    fn services(&self) -> &Services;

    /// Append an event of this run; the store gives it its id, seq and time.
    async fn emit(&self, event: EventDraft) -> Result<OrreryEvent>;
    async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject>;
    async fn evaluate(&self, expression: &str, extra: Option<JsonObject>) -> Result<JsValue>;
    /// Render a template body. `extra`'s fields go over the step's own; its objects keep their
    /// identity, so one that is shown twice is written as TypeScript writes it.
    async fn render(&self, body: &str, extra: Option<JsObject>) -> Result<String>;
    async fn resolve_inputs(&self, refs: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>>;
    async fn record_artifact(&self, spec: &ArtifactSpec, content: &str, extra: RecordArtifact) -> Result<Artifact>;
    /// Record a produced artifact whose body is not text (#2535): stored byte for byte, with no
    /// structured data. Fails with [`BinaryHoldsSecret`](crate::binary_artifact::BinaryHoldsSecret),
    /// and nothing stored, when the bytes hold a secret value of this run. `media_type` is a binary
    /// one, and is used in place of the spec's.
    async fn record_binary_artifact(
        &self,
        spec: &ArtifactSpec,
        media_type: &str,
        bytes: Vec<u8>,
        extra: ArtifactProvenanceInput,
    ) -> Result<Artifact>;
    async fn run_child(&self, target: ChildTarget, options: RunChildOptions) -> Result<RunState>;
    async fn open_session(&self, selector: &AgentSelector, options: StepSessionOptions) -> Result<StepSession>;
    /// `None`: this context cannot fork a session.
    async fn prepare_fork(&self, _from: &str, _at: ForkPoint) -> Option<Result<StepFork>> {
        None
    }
    /// `None`: this context has no subagents.
    fn resolve_subagents(&self, _defs: &[AgentNodeSubagents]) -> Option<Result<Vec<OpenSessionSubagent>>> {
        None
    }
}

#[async_trait(?Send)]
pub trait NodeExecutor {
    /// The node type it runs: `agent`, `command`, `custom:plan-dispatch`.
    fn node_type(&self) -> &str;
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome>;
    /// Checks a node before it runs. `None`: this executor does not check.
    fn validate(&self, _node: &NodeDef) -> Option<NodeValidation> {
        None
    }
}

/// Executors by node type, in the order they were registered. A later one replaces an earlier one.
#[derive(Default)]
pub struct NodeExecutorRegistry {
    executors: RefCell<IndexMap<String, Rc<dyn NodeExecutor>>>,
}

impl NodeExecutorRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, executor: Rc<dyn NodeExecutor>) -> &Self {
        self.executors
            .borrow_mut()
            .insert(executor.node_type().to_owned(), executor);
        self
    }

    pub fn get(&self, node_type: &str) -> Option<Rc<dyn NodeExecutor>> {
        self.executors.borrow().get(node_type).cloned()
    }

    pub fn types(&self) -> Vec<String> {
        self.executors.borrow().keys().cloned().collect()
    }

    /// Checks a node's fields with its executor, for `ValidationContext::validate_custom_node`. A
    /// type nobody registered is a warning, not an error: the run would fail at that node with
    /// `NOT_SUPPORTED`, but a validation pass without the plugin loaded (`orrery validate <file>`
    /// against another config) should say what it could not check rather than refuse.
    pub fn validate_node(&self, node: &NodeDef) -> Option<NodeValidation> {
        let node_type = node.r#type();
        let Some(executor) = self.get(node_type) else {
            let message = format!("no executor is registered for '{node_type}'; its fields were not checked");
            return Some(NodeValidation {
                warnings: vec![NodeIssue { path: None, message }],
                ..NodeValidation::default()
            });
        };
        executor.validate(node)
    }
}
