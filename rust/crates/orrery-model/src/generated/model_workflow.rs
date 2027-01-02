//! Generated from packages/core/src/model/workflow.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::hooks_definition::HookDefinition;
use super::model_agent::AgentSelector;
use super::model_artifact::{ArtifactRef, ArtifactSpec, StepCommand, StepOutput, StepReview};
use super::model_capabilities::{CapabilityScope, CapabilitySelection};
use super::model_revision_input::RevisionCapability;
use super::model_run::GateOption;
use super::model_workflow_inputs::WorkflowInputSchema;
use super::peers_collaboration::NodeCollaboration;

pub const CONTAINER_NODE_TYPES: &[&str] = &["loop", "parallel", "subworkflow"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookDefinition>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
}

impl Serialize for StartNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "start")?;
        map.end()
    }
}

impl StartNode {
    pub const TYPE: &'static str = "start";
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub outcome: EndNodeOutcome,
    pub message: Option<String>,
}

impl Serialize for EndNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "end")?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.message {
            map.serialize_entry("message", value)?;
        }
        map.end()
    }
}

impl EndNode {
    pub const TYPE: &'static str = "end";
}

impl Default for EndNode {
    fn default() -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            outcome: EndNodeOutcome::Success,
            message: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionPolicy {
    /// `turn-end`: the step is done when the agent finishes its prompt turn and
    /// the required artifacts exist (the orchestrator checks after the turn).
    /// `artifact-present`: the step is done as soon as the required artifacts
    /// appear on disk, even mid-turn (the orchestrator then cancels the turn).
    /// Only `required: true` deliverables are watched; with none the mode is
    /// equivalent to `turn-end` (validation warns about that).
    pub mode: CompletionPolicyMode,
    /// If artifacts are missing/invalid after a turn, re-prompt this many times.
    pub max_follow_ups: i64,
    /// Whole-step retry budget (new session each time).
    pub max_attempts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
}

impl Default for CompletionPolicy {
    fn default() -> Self {
        Self {
            mode: CompletionPolicyMode::TurnEnd,
            max_follow_ups: 1,
            max_attempts: 1,
            timeout_ms: None,
        }
    }
}

/// A step's hard caps (#1138); see `AgentNodeSchema.limits`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_budget_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub agent: AgentSelector,
    /// This step's MCP servers and skills (#335), over the workflow's and the agent's. It can
    /// narrow them, or turn on only what the agent's config permits.
    pub capabilities: Option<CapabilityScope>,
    /// Peer collaboration (#373, experimental flag `peer-collaboration`; ADR 0013): the groups this
    /// step's participant joins and what it may do there. Each group must be one the configuration
    /// names (`collaboration.groups`). Refused while the flag is off.
    pub collaboration: Option<NodeCollaboration>,
    /// Environment variables this step's agent session gets from `secret` launch inputs (#363):
    /// variable name -> input name. The input names a configured secret, read on the agent's host
    /// when the session opens, under the run owner's grant. The value never reaches the prompt.
    pub secret_env: Option<IndexMap<String, String>>,
    /// Caps for this step (#1138), enforced by Claude Code itself: `maxTurns` per prompt, and
    /// `maxBudgetUsd`, which stops the step once its estimated spend has passed it (the call that
    /// crosses it is spent, so the spend ends above it; an estimate, not an invoice limit). Only for an agent with
    /// `driver: claude-agent-sdk`; any other agent refuses the step before it starts. Where the
    /// agent's `claudeCode` sets the same cap, the lower one holds. A capped step gets a Claude
    /// Code session of its own, closed with the step, so its budget counts this step alone.
    pub limits: Option<StepLimits>,
    /// Prompt template id (from the template registry) ...
    pub template: Option<String>,
    /// ... or an inline template body. One of the two is required, except on a `review` or `command` step.
    pub prompt: Option<String>,
    pub inputs: Vec<ArtifactRef>,
    pub produces: Vec<ArtifactSpec>,
    /// A typed result (#1172): the agent's final answer must be JSON matching this schema, and is
    /// recorded as an artifact. Only drivers that can ask for a shape take it (`claude-agent-sdk`, #1137; `codex-app-server`).
    pub output: Option<StepOutput>,
    /// A code review step (#1176): the agent runs its own code review, read-only, instead of a
    /// prompt; the findings are recorded as an artifact. Such a step sets no prompt or template,
    /// inputs, deliverables or typed result. Only `codex-app-server` agents run one.
    pub review: Option<StepReview>,
    /// A command step (#1180): the agent's sandbox runs this command, decided by Orrery's policy,
    /// without a model turn; its exit code and output are recorded as an artifact. Such a step sets
    /// no prompt or template, inputs, deliverables, typed result or review. Only `codex-app-server`
    /// agents run one.
    pub command: Option<StepCommand>,
    pub completion: CompletionPolicy,
    /// Extra values exposed to the template as `vars.*` (evaluated as expressions when prefixed with `=`).
    pub vars: IndexMap<String, Value>,
    /// Fork an earlier step's agent session (#1140): this step's session branches the session that
    /// ran the latest completed step of node `from` in this run, with that step's history up to its
    /// `start` (the context it began with: a reviewer from the same point) or its `end` (another
    /// approach from where it finished), and works in a workspace of its own. Only an agent whose
    /// sessions can be forked (`driver: claude-agent-sdk`) takes it, and only with a workspace
    /// provider that gives a fork its own checkout (`git-worktree`).
    pub fork: Option<AgentNodeFork>,
    /// Orrery roles this step's agent may hand work to as its own subagents (#1141): each runs inside
    /// the step's session with its own prompt, tools and model, and every tool call it makes is held
    /// to the rules of the agent that fills the role as well as the step's agent's. Only an agent
    /// on `driver: claude-agent-sdk` takes them.
    pub subagents: Option<Vec<AgentNodeSubagents>>,
}

impl Serialize for AgentNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "agent")?;
        map.serialize_entry("agent", &self.agent)?;
        if let Some(value) = &self.capabilities {
            map.serialize_entry("capabilities", value)?;
        }
        if let Some(value) = &self.collaboration {
            map.serialize_entry("collaboration", value)?;
        }
        if let Some(value) = &self.secret_env {
            map.serialize_entry("secretEnv", value)?;
        }
        if let Some(value) = &self.limits {
            map.serialize_entry("limits", value)?;
        }
        if let Some(value) = &self.template {
            map.serialize_entry("template", value)?;
        }
        if let Some(value) = &self.prompt {
            map.serialize_entry("prompt", value)?;
        }
        map.serialize_entry("inputs", &self.inputs)?;
        map.serialize_entry("produces", &self.produces)?;
        if let Some(value) = &self.output {
            map.serialize_entry("output", value)?;
        }
        if let Some(value) = &self.review {
            map.serialize_entry("review", value)?;
        }
        if let Some(value) = &self.command {
            map.serialize_entry("command", value)?;
        }
        map.serialize_entry("completion", &self.completion)?;
        map.serialize_entry("vars", &self.vars)?;
        if let Some(value) = &self.fork {
            map.serialize_entry("fork", value)?;
        }
        if let Some(value) = &self.subagents {
            map.serialize_entry("subagents", value)?;
        }
        map.end()
    }
}

impl AgentNode {
    pub const TYPE: &'static str = "agent";
}

impl AgentNode {
    /// The fields without a default. The others have theirs.
    pub fn new(agent: AgentSelector, completion: CompletionPolicy) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            agent,
            capabilities: None,
            collaboration: None,
            secret_env: None,
            limits: None,
            template: None,
            prompt: None,
            inputs: Vec::new(),
            produces: Vec::new(),
            output: None,
            review: None,
            command: None,
            completion,
            vars: IndexMap::new(),
            fork: None,
            subagents: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DecisionSource {
    Expression(DecisionSourceExpression),
    Artifact(DecisionSourceArtifact),
    Agent(DecisionSourceAgent),
    Human(DecisionSourceHuman),
    Matrix(DecisionSourceMatrix),
}

impl<'de> Deserialize<'de> for DecisionSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("expression") => types::read(value).map(Self::Expression),
            Some("artifact") => types::read(value).map(Self::Artifact),
            Some("agent") => types::read(value).map(Self::Agent),
            Some("human") => types::read(value).map(Self::Human),
            Some("matrix") => types::read(value).map(Self::Matrix),
            _ => Err(types::unknown_tag("DecisionSource", "kind", &value)),
        }
    }
}

impl DecisionSource {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Expression(_) => "expression",
            Self::Artifact(_) => "artifact",
            Self::Agent(_) => "agent",
            Self::Human(_) => "human",
            Self::Matrix(_) => "matrix",
        }
    }
}

impl From<DecisionSourceExpression> for DecisionSource {
    fn from(value: DecisionSourceExpression) -> Self {
        Self::Expression(value)
    }
}

impl From<DecisionSourceArtifact> for DecisionSource {
    fn from(value: DecisionSourceArtifact) -> Self {
        Self::Artifact(value)
    }
}

impl From<DecisionSourceAgent> for DecisionSource {
    fn from(value: DecisionSourceAgent) -> Self {
        Self::Agent(value)
    }
}

impl From<DecisionSourceHuman> for DecisionSource {
    fn from(value: DecisionSourceHuman) -> Self {
        Self::Human(value)
    }
}

impl From<DecisionSourceMatrix> for DecisionSource {
    fn from(value: DecisionSourceMatrix) -> Self {
        Self::Matrix(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub revision: Option<RevisionCapability>,
    pub source: DecisionSource,
    /// Allowed choices. Either a bare word - which reads as an option that is its own
    /// id and label - or `{ id, label, consequence?, destructive? }`, so a workflow can
    /// say what choosing one *does* and mark the one a UI must not make easy to hit
    /// (docs/design/20-attention-and-gates.md, #247).
    ///
    /// Everything downstream compares the **id**: the source's result is matched
    /// against the ids, `defaultOption` names one, and an outgoing edge's
    /// `when: choice == '\<option>'` is that id too. A label may therefore be reworded
    /// without touching the graph or invalidating an answer already in a log.
    pub options: Vec<GateOption>,
    /// An option's `id`, used when the source yields something outside `options`.
    pub default_option: Option<String>,
}

impl Serialize for DecisionNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        if let Some(value) = &self.revision {
            map.serialize_entry("revision", value)?;
        }
        map.serialize_entry("type", "decision")?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("options", &self.options)?;
        if let Some(value) = &self.default_option {
            map.serialize_entry("defaultOption", value)?;
        }
        map.end()
    }
}

impl DecisionNode {
    pub const TYPE: &'static str = "decision";
}

impl DecisionNode {
    /// The fields without a default. The others have theirs.
    pub fn new(source: DecisionSource, options: Vec<GateOption>) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            revision: None,
            source,
            options,
            default_option: None,
        }
    }
}

/// Sugar for a human decision (approval gate).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub revision: Option<RevisionCapability>,
    pub question: String,
    /// What the person is offered. As on a decision node: a bare word is an option that
    /// is its own id and label, and the object form carries the consequence clause and
    /// the `destructive` flag an attention card needs before it offers a choice (#247).
    /// The answer recorded is the **id**, and that is what `autoOption` and an edge's
    /// `when: choice == '\<option>'` compare against.
    pub options: Vec<GateOption>,
    /// If set, the gate auto-resolves with this option when `autoApproveWhen` is truthy.
    pub auto_approve_when: Option<String>,
    /// An option's `id`. Defaults to the first option's when `autoApproveWhen` fires.
    pub auto_option: Option<String>,
    /// `continue-or-stop` marks a gate a paired phone may answer (#476, protocol 2.172): two options,
    /// one routed past the gate and one to an `end` with outcome `cancelled` or `failure`, which
    /// `validateWorkflow` checks from the graph (`workflow/phone-gate.ts`). Absent: the gate is
    /// answered on the desktop only. A release that does not know the field drops it, so the gate
    /// stays on the desktop there.
    pub phone: Option<String>,
}

impl Serialize for GateNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        if let Some(value) = &self.revision {
            map.serialize_entry("revision", value)?;
        }
        map.serialize_entry("type", "gate")?;
        map.serialize_entry("question", &self.question)?;
        map.serialize_entry("options", &self.options)?;
        if let Some(value) = &self.auto_approve_when {
            map.serialize_entry("autoApproveWhen", value)?;
        }
        if let Some(value) = &self.auto_option {
            map.serialize_entry("autoOption", value)?;
        }
        if let Some(value) = &self.phone {
            map.serialize_entry("phone", value)?;
        }
        map.end()
    }
}

impl GateNode {
    pub const TYPE: &'static str = "gate";
}

impl GateNode {
    /// The fields without a default. The others have theirs.
    pub fn new(question: String, options: Vec<GateOption>) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            revision: None,
            question,
            options,
            auto_approve_when: None,
            auto_option: None,
            phone: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    /// Values may be expressions when prefixed with `=`, e.g. "=iteration + 1".
    pub vars: IndexMap<String, Value>,
}

impl Serialize for SetNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "set")?;
        map.serialize_entry("vars", &self.vars)?;
        map.end()
    }
}

impl SetNode {
    pub const TYPE: &'static str = "set";
}

impl SetNode {
    /// The fields without a default. The others have theirs.
    pub fn new(vars: IndexMap<String, Value>) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            vars,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Edge {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self {
            from,
            to,
            when: None,
            label: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SubworkflowRef {
    Workflow(SubworkflowRefWorkflow),
    Graph(SubworkflowRefGraph),
}

impl<'de> Deserialize<'de> for SubworkflowRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["workflow"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Workflow(inner));
        }
        if types::only(&value, &["graph"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Graph(inner));
        }
        Err(types::no_variant("SubworkflowRef"))
    }
}

impl From<SubworkflowRefWorkflow> for SubworkflowRef {
    fn from(value: SubworkflowRefWorkflow) -> Self {
        Self::Workflow(value)
    }
}

impl From<SubworkflowRefGraph> for SubworkflowRef {
    fn from(value: SubworkflowRefGraph) -> Self {
        Self::Graph(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub mode: LoopNodeMode,
    pub condition: Option<String>,
    pub items: Option<String>,
    pub item_var: String,
    pub index_var: String,
    pub max_iterations: i64,
    pub body: SubworkflowRef,
    pub break_on_failure: bool,
}

impl Serialize for LoopNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "loop")?;
        map.serialize_entry("mode", &self.mode)?;
        if let Some(value) = &self.condition {
            map.serialize_entry("condition", value)?;
        }
        if let Some(value) = &self.items {
            map.serialize_entry("items", value)?;
        }
        map.serialize_entry("itemVar", &self.item_var)?;
        map.serialize_entry("indexVar", &self.index_var)?;
        map.serialize_entry("maxIterations", &self.max_iterations)?;
        map.serialize_entry("body", &self.body)?;
        map.serialize_entry("breakOnFailure", &self.break_on_failure)?;
        map.end()
    }
}

impl LoopNode {
    pub const TYPE: &'static str = "loop";
}

impl LoopNode {
    /// The fields without a default. The others have theirs.
    pub fn new(mode: LoopNodeMode, body: SubworkflowRef) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            mode,
            condition: None,
            items: None,
            item_var: "item".to_owned(),
            index_var: "index".to_owned(),
            max_iterations: 10,
            body,
            break_on_failure: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParallelNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub branches: Option<IndexMap<String, SubworkflowRef>>,
    pub for_each: Option<ParallelNodeForEach>,
    pub concurrency: i64,
    pub join: ParallelNodeJoin,
    pub fail_fast: bool,
}

impl Serialize for ParallelNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "parallel")?;
        if let Some(value) = &self.branches {
            map.serialize_entry("branches", value)?;
        }
        if let Some(value) = &self.for_each {
            map.serialize_entry("forEach", value)?;
        }
        map.serialize_entry("concurrency", &self.concurrency)?;
        map.serialize_entry("join", &self.join)?;
        map.serialize_entry("failFast", &self.fail_fast)?;
        map.end()
    }
}

impl ParallelNode {
    pub const TYPE: &'static str = "parallel";
}

impl Default for ParallelNode {
    fn default() -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            branches: None,
            for_each: None,
            concurrency: 4,
            join: ParallelNodeJoin::All,
            fail_fast: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubworkflowNode {
    pub name: Option<String>,
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    pub hooks: Option<Vec<HookDefinition>>,
    pub workflow: String,
    /// Vars handed to the child run (evaluated as expressions when prefixed with `=`).
    pub vars: IndexMap<String, Value>,
}

impl Serialize for SubworkflowNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(value) = &self.name {
            map.serialize_entry("name", value)?;
        }
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        if let Some(value) = &self.max_attempts {
            map.serialize_entry("maxAttempts", value)?;
        }
        if let Some(value) = &self.meta {
            map.serialize_entry("meta", value)?;
        }
        if let Some(value) = &self.hooks {
            map.serialize_entry("hooks", value)?;
        }
        map.serialize_entry("type", "subworkflow")?;
        map.serialize_entry("workflow", &self.workflow)?;
        map.serialize_entry("vars", &self.vars)?;
        map.end()
    }
}

impl SubworkflowNode {
    pub const TYPE: &'static str = "subworkflow";
}

impl SubworkflowNode {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow: String) -> Self {
        Self {
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            workflow,
            vars: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomNode {
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whole-step retry budget: how many attempts the interpreter gives this node
    /// when its executor reports a retryable failure. Any node type may set it -
    /// agent nodes may instead use `completion.maxAttempts` (this wins if both are
    /// set). Read it with `retryBudget()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<i64>,
    /// Free-form extension data for plugins/UIs (position, colour, owner...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<IndexMap<String, Value>>,
    /// This node's hooks (#1933, experimental flag `hooks`; docs/hooks.md): they see only this node's
    /// steps. Allowed on a workflow's top-level nodes; the workflow then carries
    /// `capabilities: { hooks: true }` (`hooks/older-releases.ts`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookDefinition>>,
    /// The keys the schema does not name.
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl CustomNode {
    /// The fields without a default. The others have theirs.
    pub fn new(r#type: String) -> Self {
        Self {
            r#type,
            name: None,
            description: None,
            max_attempts: None,
            meta: None,
            hooks: None,
            extra: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum NodeDef {
    Start(StartNode),
    End(EndNode),
    Agent(AgentNode),
    Decision(DecisionNode),
    Gate(GateNode),
    Set(SetNode),
    Loop(LoopNode),
    Parallel(ParallelNode),
    Subworkflow(SubworkflowNode),
    Custom(CustomNode),
}

impl<'de> Deserialize<'de> for NodeDef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("start") => types::read(value).map(Self::Start),
            Some("end") => types::read(value).map(Self::End),
            Some("agent") => types::read(value).map(Self::Agent),
            Some("decision") => types::read(value).map(Self::Decision),
            Some("gate") => types::read(value).map(Self::Gate),
            Some("set") => types::read(value).map(Self::Set),
            Some("loop") => types::read(value).map(Self::Loop),
            Some("parallel") => types::read(value).map(Self::Parallel),
            Some("subworkflow") => types::read(value).map(Self::Subworkflow),
            _ => types::read(value).map(Self::Custom),
        }
    }
}

impl NodeDef {
    pub fn r#type(&self) -> &str {
        match self {
            Self::Start(_) => "start",
            Self::End(_) => "end",
            Self::Agent(_) => "agent",
            Self::Decision(_) => "decision",
            Self::Gate(_) => "gate",
            Self::Set(_) => "set",
            Self::Loop(_) => "loop",
            Self::Parallel(_) => "parallel",
            Self::Subworkflow(_) => "subworkflow",
            Self::Custom(inner) => &inner.r#type,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Start(inner) => inner.name.as_deref(),
            Self::End(inner) => inner.name.as_deref(),
            Self::Agent(inner) => inner.name.as_deref(),
            Self::Decision(inner) => inner.name.as_deref(),
            Self::Gate(inner) => inner.name.as_deref(),
            Self::Set(inner) => inner.name.as_deref(),
            Self::Loop(inner) => inner.name.as_deref(),
            Self::Parallel(inner) => inner.name.as_deref(),
            Self::Subworkflow(inner) => inner.name.as_deref(),
            Self::Custom(inner) => inner.name.as_deref(),
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Start(inner) => inner.description.as_deref(),
            Self::End(inner) => inner.description.as_deref(),
            Self::Agent(inner) => inner.description.as_deref(),
            Self::Decision(inner) => inner.description.as_deref(),
            Self::Gate(inner) => inner.description.as_deref(),
            Self::Set(inner) => inner.description.as_deref(),
            Self::Loop(inner) => inner.description.as_deref(),
            Self::Parallel(inner) => inner.description.as_deref(),
            Self::Subworkflow(inner) => inner.description.as_deref(),
            Self::Custom(inner) => inner.description.as_deref(),
        }
    }

    pub fn max_attempts(&self) -> Option<i64> {
        match self {
            Self::Start(inner) => inner.max_attempts,
            Self::End(inner) => inner.max_attempts,
            Self::Agent(inner) => inner.max_attempts,
            Self::Decision(inner) => inner.max_attempts,
            Self::Gate(inner) => inner.max_attempts,
            Self::Set(inner) => inner.max_attempts,
            Self::Loop(inner) => inner.max_attempts,
            Self::Parallel(inner) => inner.max_attempts,
            Self::Subworkflow(inner) => inner.max_attempts,
            Self::Custom(inner) => inner.max_attempts,
        }
    }

    pub fn meta(&self) -> Option<&IndexMap<String, Value>> {
        match self {
            Self::Start(inner) => inner.meta.as_ref(),
            Self::End(inner) => inner.meta.as_ref(),
            Self::Agent(inner) => inner.meta.as_ref(),
            Self::Decision(inner) => inner.meta.as_ref(),
            Self::Gate(inner) => inner.meta.as_ref(),
            Self::Set(inner) => inner.meta.as_ref(),
            Self::Loop(inner) => inner.meta.as_ref(),
            Self::Parallel(inner) => inner.meta.as_ref(),
            Self::Subworkflow(inner) => inner.meta.as_ref(),
            Self::Custom(inner) => inner.meta.as_ref(),
        }
    }

    pub fn hooks(&self) -> Option<&Vec<HookDefinition>> {
        match self {
            Self::Start(inner) => inner.hooks.as_ref(),
            Self::End(inner) => inner.hooks.as_ref(),
            Self::Agent(inner) => inner.hooks.as_ref(),
            Self::Decision(inner) => inner.hooks.as_ref(),
            Self::Gate(inner) => inner.hooks.as_ref(),
            Self::Set(inner) => inner.hooks.as_ref(),
            Self::Loop(inner) => inner.hooks.as_ref(),
            Self::Parallel(inner) => inner.hooks.as_ref(),
            Self::Subworkflow(inner) => inner.hooks.as_ref(),
            Self::Custom(inner) => inner.hooks.as_ref(),
        }
    }
}

impl From<StartNode> for NodeDef {
    fn from(value: StartNode) -> Self {
        Self::Start(value)
    }
}

impl From<EndNode> for NodeDef {
    fn from(value: EndNode) -> Self {
        Self::End(value)
    }
}

impl From<AgentNode> for NodeDef {
    fn from(value: AgentNode) -> Self {
        Self::Agent(value)
    }
}

impl From<DecisionNode> for NodeDef {
    fn from(value: DecisionNode) -> Self {
        Self::Decision(value)
    }
}

impl From<GateNode> for NodeDef {
    fn from(value: GateNode) -> Self {
        Self::Gate(value)
    }
}

impl From<SetNode> for NodeDef {
    fn from(value: SetNode) -> Self {
        Self::Set(value)
    }
}

impl From<LoopNode> for NodeDef {
    fn from(value: LoopNode) -> Self {
        Self::Loop(value)
    }
}

impl From<ParallelNode> for NodeDef {
    fn from(value: ParallelNode) -> Self {
        Self::Parallel(value)
    }
}

impl From<SubworkflowNode> for NodeDef {
    fn from(value: SubworkflowNode) -> Self {
        Self::Subworkflow(value)
    }
}

impl From<CustomNode> for NodeDef {
    fn from(value: CustomNode) -> Self {
        Self::Custom(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowGraph {
    pub start: String,
    pub nodes: IndexMap<String, NodeDef>,
    pub edges: Vec<Edge>,
}

impl WorkflowGraph {
    /// The fields without a default. The others have theirs.
    pub fn new(start: String, nodes: IndexMap<String, NodeDef>) -> Self {
        Self {
            start,
            nodes,
            edges: Vec::new(),
        }
    }
}

/// A workflow's capability scope (#335), plus the hooks marker (#1933): `hooks: true` says the
/// workflow declares hooks. It is here because this object is strict in every release since 0.8.0,
/// so a release without hooks refuses the workflow instead of dropping its hooks; capability
/// resolution never reads it (`hooks/older-releases.ts`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowCapabilityScope {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<CapabilitySelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills: Option<CapabilitySelection>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hooks: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowUsageLimits {
    pub hold_below_percent_left: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinition {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub vars: IndexMap<String, Value>,
    pub inputs: IndexMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<WorkflowInputSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<WorkflowCapabilityScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<HookDefinition>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limits: Option<WorkflowUsageLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<IndexMap<String, Value>>,
    pub start: String,
    pub nodes: IndexMap<String, NodeDef>,
    pub edges: Vec<Edge>,
}

impl WorkflowDefinition {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, start: String, nodes: IndexMap<String, NodeDef>) -> Self {
        Self {
            id,
            name,
            version: "1".to_owned(),
            description: None,
            vars: IndexMap::new(),
            inputs: IndexMap::new(),
            input_schema: None,
            capabilities: None,
            hooks: None,
            usage_limits: None,
            meta: None,
            start,
            nodes,
            edges: Vec::new(),
        }
    }
}

pub type Condition = String;

orrery_schema::string_enum! {
    pub enum EndNodeOutcome {
        Success = "success",
        Failure = "failure",
        Cancelled = "cancelled",
    }
}

orrery_schema::string_enum! {
    /// `turn-end`: the step is done when the agent finishes its prompt turn and
    /// the required artifacts exist (the orchestrator checks after the turn).
    /// `artifact-present`: the step is done as soon as the required artifacts
    /// appear on disk, even mid-turn (the orchestrator then cancels the turn).
    /// Only `required: true` deliverables are watched; with none the mode is
    /// equivalent to `turn-end` (validation warns about that).
    pub enum CompletionPolicyMode {
        TurnEnd = "turn-end",
        ArtifactPresent = "artifact-present",
    }
}

/// Fork an earlier step's agent session (#1140): this step's session branches the session that
/// ran the latest completed step of node `from` in this run, with that step's history up to its
/// `start` (the context it began with: a reviewer from the same point) or its `end` (another
/// approach from where it finished), and works in a workspace of its own. Only an agent whose
/// sessions can be forked (`driver: claude-agent-sdk`) takes it, and only with a workspace
/// provider that gives a fork its own checkout (`git-worktree`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNodeFork {
    pub from: String,
    pub at: AgentNodeForkAt,
}

impl AgentNodeFork {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String) -> Self {
        Self {
            from,
            at: AgentNodeForkAt::Start,
        }
    }
}

orrery_schema::string_enum! {
    pub enum AgentNodeForkAt {
        Start = "start",
        End = "end",
    }
}

/// Orrery roles this step's agent may hand work to as its own subagents (#1141): each runs inside
/// the step's session with its own prompt, tools and model, and every tool call it makes is held
/// to the rules of the agent that fills the role as well as the step's agent's. Only an agent
/// on `driver: claude-agent-sdk` takes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentNodeSubagents {
    pub role: String,
    pub description: String,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
}

impl AgentNodeSubagents {
    /// The fields without a default. The others have theirs.
    pub fn new(role: String, description: String, prompt: String) -> Self {
        Self {
            role,
            description,
            prompt,
            tools: None,
            model: None,
            background: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionSourceExpression {
    pub expr: String,
}

impl Serialize for DecisionSourceExpression {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "expression")?;
        map.serialize_entry("expr", &self.expr)?;
        map.end()
    }
}

impl DecisionSourceExpression {
    pub const KIND: &'static str = "expression";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionSourceArtifact {
    pub artifact: String,
    pub field: String,
}

impl Serialize for DecisionSourceArtifact {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "artifact")?;
        map.serialize_entry("artifact", &self.artifact)?;
        map.serialize_entry("field", &self.field)?;
        map.end()
    }
}

impl DecisionSourceArtifact {
    pub const KIND: &'static str = "artifact";
}

impl DecisionSourceArtifact {
    /// The fields without a default. The others have theirs.
    pub fn new(artifact: String) -> Self {
        Self {
            artifact,
            field: "choice".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionSourceAgent {
    pub agent: AgentSelector,
    /// As on an agent node (#335).
    pub capabilities: Option<CapabilityScope>,
    pub template: Option<String>,
    pub prompt: Option<String>,
    pub inputs: Vec<ArtifactRef>,
    pub produces: Option<ArtifactSpec>,
    pub field: String,
}

impl Serialize for DecisionSourceAgent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "agent")?;
        map.serialize_entry("agent", &self.agent)?;
        if let Some(value) = &self.capabilities {
            map.serialize_entry("capabilities", value)?;
        }
        if let Some(value) = &self.template {
            map.serialize_entry("template", value)?;
        }
        if let Some(value) = &self.prompt {
            map.serialize_entry("prompt", value)?;
        }
        map.serialize_entry("inputs", &self.inputs)?;
        if let Some(value) = &self.produces {
            map.serialize_entry("produces", value)?;
        }
        map.serialize_entry("field", &self.field)?;
        map.end()
    }
}

impl DecisionSourceAgent {
    pub const KIND: &'static str = "agent";
}

impl DecisionSourceAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(agent: AgentSelector) -> Self {
        Self {
            agent,
            capabilities: None,
            template: None,
            prompt: None,
            inputs: Vec::new(),
            produces: None,
            field: "choice".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionSourceHuman {
    pub question: String,
}

impl Serialize for DecisionSourceHuman {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "human")?;
        map.serialize_entry("question", &self.question)?;
        map.end()
    }
}

impl DecisionSourceHuman {
    pub const KIND: &'static str = "human";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DecisionSourceMatrix {
    pub artifact: String,
    pub decision: Option<String>,
}

impl Serialize for DecisionSourceMatrix {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "matrix")?;
        map.serialize_entry("artifact", &self.artifact)?;
        if let Some(value) = &self.decision {
            map.serialize_entry("decision", value)?;
        }
        map.end()
    }
}

impl DecisionSourceMatrix {
    pub const KIND: &'static str = "matrix";
}

impl Default for DecisionSourceMatrix {
    fn default() -> Self {
        Self {
            artifact: "decisionMatrix".to_owned(),
            decision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubworkflowRefWorkflow {
    pub workflow: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubworkflowRefGraph {
    pub graph: WorkflowGraph,
}

orrery_schema::string_enum! {
    pub enum LoopNodeMode {
        While = "while",
        Until = "until",
        ForEach = "forEach",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParallelNodeForEach {
    pub items: String,
    pub item_var: String,
    pub index_var: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<SubworkflowRef>,
}

impl ParallelNodeForEach {
    /// The fields without a default. The others have theirs.
    pub fn new(items: String) -> Self {
        Self {
            items,
            item_var: "item".to_owned(),
            index_var: "index".to_owned(),
            key: None,
            depends_on: None,
            workflow: None,
            work_item_id: None,
            body: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum ParallelNodeJoin {
        All = "all",
        Any = "any",
    }
}

/// `ConditionSchema`
pub static CONDITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1678);
/// `hookListField`
pub static HOOK_LIST_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1680);
/// `NodeBaseSchema`
pub static NODE_BASE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1681);
/// `StartNodeSchema`
pub static START_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1683);
/// `EndNodeSchema`
pub static END_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1685);
/// `CompletionPolicySchema`
pub static COMPLETION_POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1690);
/// `StepLimitsSchema`
pub static STEP_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1691);
/// `AgentNodeSchema`
pub static AGENT_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1712);
/// `DecisionSourceSchema`
pub static DECISION_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1724);
/// `DecisionNodeSchema`
pub static DECISION_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1727);
/// `GateNodeSchema`
pub static GATE_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1732);
/// `SetNodeSchema`
pub static SET_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1734);
/// `EdgeSchema`
pub static EDGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1735);
/// `SubworkflowRefSchema`
pub static SUBWORKFLOW_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1736);
/// `LoopNodeSchema`
pub static LOOP_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1737);
/// `ParallelNodeSchema`
pub static PARALLEL_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1738);
/// `SubworkflowNodeSchema`
pub static SUBWORKFLOW_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1740);
/// `CustomNodeSchema`
pub static CUSTOM_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1743);
/// `NodeDefSchema`
pub static NODE_DEF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1744);
/// `WorkflowGraphSchema`
pub static WORKFLOW_GRAPH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1745);
/// `WorkflowCapabilityScopeSchema`
pub static WORKFLOW_CAPABILITY_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1746);
/// `WorkflowUsageLimitsSchema`
pub static WORKFLOW_USAGE_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1747);
/// `WorkflowDefinitionSchema`
pub static WORKFLOW_DEFINITION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1748);
orrery_schema::parsed!(NodeBase, NODE_BASE_SCHEMA);
orrery_schema::parsed!(StartNode, START_NODE_SCHEMA);
orrery_schema::parsed!(EndNode, END_NODE_SCHEMA);
orrery_schema::parsed!(CompletionPolicy, COMPLETION_POLICY_SCHEMA);
orrery_schema::parsed!(StepLimits, STEP_LIMITS_SCHEMA);
orrery_schema::parsed!(AgentNode, AGENT_NODE_SCHEMA);
orrery_schema::parsed!(DecisionSource, DECISION_SOURCE_SCHEMA);
orrery_schema::parsed!(DecisionNode, DECISION_NODE_SCHEMA);
orrery_schema::parsed!(GateNode, GATE_NODE_SCHEMA);
orrery_schema::parsed!(SetNode, SET_NODE_SCHEMA);
orrery_schema::parsed!(Edge, EDGE_SCHEMA);
orrery_schema::parsed!(SubworkflowRef, SUBWORKFLOW_REF_SCHEMA);
orrery_schema::parsed!(LoopNode, LOOP_NODE_SCHEMA);
orrery_schema::parsed!(ParallelNode, PARALLEL_NODE_SCHEMA);
orrery_schema::parsed!(SubworkflowNode, SUBWORKFLOW_NODE_SCHEMA);
orrery_schema::parsed!(CustomNode, CUSTOM_NODE_SCHEMA);
orrery_schema::parsed!(NodeDef, NODE_DEF_SCHEMA);
orrery_schema::parsed!(WorkflowGraph, WORKFLOW_GRAPH_SCHEMA);
orrery_schema::parsed!(WorkflowCapabilityScope, WORKFLOW_CAPABILITY_SCOPE_SCHEMA);
orrery_schema::parsed!(WorkflowUsageLimits, WORKFLOW_USAGE_LIMITS_SCHEMA);
orrery_schema::parsed!(WorkflowDefinition, WORKFLOW_DEFINITION_SCHEMA);
