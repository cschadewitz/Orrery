//! Generated from packages/protocol/src/inputs.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::agents::AgentHostType;
use super::live_input::LiveInputView;
use super::revision_input::{
    PendingRevisionTarget, PendingRevisionViewUnavailableReason, RevisionBoundaryView, RevisionState,
};
use super::runs::EvalTrialsFilter;
use super::views::{ArtifactView, WorkItemView};
use orrery_model::generated::model_agent::PermissionRule;
use orrery_model::generated::model_run::GateOption;

pub const INPUTS_LIST_METHOD: &str = "inputs.list";

pub const INPUTS_REVISION_RUN_LIMIT: i64 = 20;

pub const INPUTS_REVISION_ITEM_LIMIT: i64 = 50;

orrery_schema::string_enum! {
    pub enum InputKind {
        Decision = "decision",
        Permission = "permission",
        Question = "question",
    }
}

/// Who is blocked on this question - the agent that asked and the host it runs on (#248).
///
/// Three fields of `AgentView` and not a fourth: a card says "claude-local on build-01 is
/// waiting", and the rest of the agent's state is what the Agents surface is for. Folding one
/// vocabulary matters more here than saving the bytes, so the names are `AgentView`'s.
///
/// `hostType` is absent when the host is no longer configured, for the same reason it is
/// optional on `AgentView`: a config edit between the ask and the read leaves the agent
/// without one, and an invented `local` would be worse than none (RULES.md rule 12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputAgent {
    pub id: String,
    pub host_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_type: Option<AgentHostType>,
}

impl InputAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, host_id: String) -> Self {
        Self {
            id,
            host_id,
            host_type: None,
        }
    }
}

/// What an "always" answer to a permission ask would write, computed before anybody answers
/// (protocol 2.8, #702), so a card can show the exact rule and ask the person to save it
/// rather than describing a rule it has not seen. Either the rules (`derivePermissionRules`'
/// output for this tool call and this run's workspace) or why none can be written, in which
/// case the card offers the one-time answers only. It is a preview, not a reservation: the
/// write re-derives from the same recorded tool call and reports what it actually wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StandingRulePreview {
    Rules(StandingRulePreviewRules),
    Refused(StandingRulePreviewRefused),
}

impl<'de> Deserialize<'de> for StandingRulePreview {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["rules", "ref", "broader"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Rules(inner));
        }
        if types::only(&value, &["refused"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Refused(inner));
        }
        Err(types::no_variant("StandingRulePreview"))
    }
}

impl From<StandingRulePreviewRules> for StandingRulePreview {
    fn from(value: StandingRulePreviewRules) -> Self {
        Self::Rules(value)
    }
}

impl From<StandingRulePreviewRefused> for StandingRulePreview {
    fn from(value: StandingRulePreviewRefused) -> Self {
        Self::Refused(value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenInputView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<RevisionBoundaryView>,
    /// Restriction only: this declared option cannot use inputs.answer, even without a revision capability.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_action_id: Option<String>,
    /// Absent for durable workflow gates; expired permission asks cannot be answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveInputView>,
    /// The server-issued revision of this durable gate as shown (protocol 2.125, #474). Opaque;
    /// `operator.answer` may carry it so that an answer to a question asked again is refused.
    /// Absent on a live ask and from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_revision: Option<String>,
    pub id: String,
    /// `permission` is tier 1 (an agent turn is held open), `decision` and `question` are
    /// tier 2 gates. The tiers are the design's; the kinds are the engine's.
    pub kind: InputKind,
    pub question: String,
    /// The options offered, verbatim. Empty means free text; answer with an option's `id`.
    pub options: Vec<GateOption>,
    /// Whatever the asking step attached (tool call, file path, policy). Rendered as-is or not at all.
    pub context: IndexMap<String, Value>,
    pub run_id: String,
    pub run_name: String,
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// A gate a paired phone may answer (protocol 2.172, #476): its workflow marked it
    /// `phone: continue-or-stop` and the daemon verified, on the definition the run pinned, which of
    /// its two options continues the run and which stops it. Absent on every other input. The desktop
    /// shows it as "Can be answered from your phone"; nothing else changes about the card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_gate: Option<OpenInputViewPhoneGate>,
    /// The agent held open by this ask, when there is one (protocol 1.6, #248). A `permission`
    /// always has one - an `ask` reaches a person only through a live agent session - and a
    /// `decision` or `question` opened by a workflow gate has none, so its absence is the
    /// honest answer and not a field that failed to load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<InputAgent>,
    /// The standing rule each direction of an "always" answer would write (protocol 2.8, #702).
    /// Present on a `permission` ask that recorded its tool call; absent on a gate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standing: Option<OpenInputViewStanding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item: Option<WorkItemView>,
    pub requested_at: String,
    /// How long it has waited, against `asOf` of the result - so a client's own clock never enters into it.
    pub waiting_ms: i64,
    /// The artifacts the step had in hand when it asked: what the decision is about.
    pub artifacts: Vec<ArtifactView>,
}

impl OpenInputView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        kind: InputKind,
        question: String,
        options: Vec<GateOption>,
        context: IndexMap<String, Value>,
        run_id: String,
        run_name: String,
        step_run_id: String,
        requested_at: String,
        waiting_ms: i64,
        artifacts: Vec<ArtifactView>,
    ) -> Self {
        Self {
            revision: None,
            revision_action_id: None,
            live: None,
            presentation_revision: None,
            id,
            kind,
            question,
            options,
            context,
            run_id,
            run_name,
            step_run_id,
            node_id: None,
            phone_gate: None,
            agent: None,
            standing: None,
            work_item: None,
            requested_at,
            waiting_ms,
            artifacts,
        }
    }
}

/// Metadata only. Protected correction text still requires inputs.revisionPending.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevisionSummary {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub state: RevisionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<PendingRevisionViewUnavailableReason>,
}

impl PendingRevisionSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(target: PendingRevisionTarget, expected_revision: String, state: RevisionState) -> Self {
        Self {
            target,
            expected_revision,
            state,
            unavailable_reason: None,
        }
    }
}

/// Current revisions in an explicit run batch, never a complete historical/global index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PendingRevisionsDiscovery {
    NotIncomplete(PendingRevisionsDiscoveryNotIncomplete),
    Incomplete(PendingRevisionsDiscoveryIncomplete),
}

impl<'de> Deserialize<'de> for PendingRevisionsDiscovery {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("incomplete").and_then(Value::as_bool) {
            Some(false) => types::read(value).map(Self::NotIncomplete),
            Some(true) => types::read(value).map(Self::Incomplete),
            _ => Err(types::unknown_tag("PendingRevisionsDiscovery", "incomplete", &value)),
        }
    }
}

impl PendingRevisionsDiscovery {
    pub fn items(&self) -> &Vec<PendingRevisionSummary> {
        match self {
            Self::NotIncomplete(inner) => &inner.items,
            Self::Incomplete(inner) => &inner.items,
        }
    }
}

impl From<PendingRevisionsDiscoveryNotIncomplete> for PendingRevisionsDiscovery {
    fn from(value: PendingRevisionsDiscoveryNotIncomplete) -> Self {
        Self::NotIncomplete(value)
    }
}

impl From<PendingRevisionsDiscoveryIncomplete> for PendingRevisionsDiscovery {
    fn from(value: PendingRevisionsDiscoveryIncomplete) -> Self {
        Self::Incomplete(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputsListParams {
    /// One run and its descendants. Absent: every run in the store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Vec<InputKind>>,
    /// Protocol 2.173 (#2465): whether what eval trials ask is listed and counted. `exclude`, or
    /// `include` when the call names a run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trials: Option<EvalTrialsFilter>,
    /// Explicit exact-run batch for current revision metadata. Defaults to \[runId], never descendants/global history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_run_ids: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputsListResult {
    /// Longest-waiting first: the order the attention list works through them.
    pub inputs: Vec<OpenInputView>,
    /// The title bar's one number - `inputs.length`, sent so a client never recounts it.
    pub waiting: i64,
    /// Separate from unanswered inputs and waiting. Absent when production revision discovery is unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_revisions: Option<PendingRevisionsDiscovery>,
    pub as_of: String,
}

impl InputsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(inputs: Vec<OpenInputView>, waiting: i64, as_of: String) -> Self {
        Self {
            inputs,
            waiting,
            pending_revisions: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingRulePreviewRules {
    pub rules: Vec<PermissionRule>,
    /// Binds a save to this preview: `inputs.answer`'s `always.previewRef` must echo it, and
    /// the daemon refuses (`CONFIG_STALE`) when the rule it would now write differs from the
    /// one shown. Opaque to clients.
    pub r#ref: String,
    /// Wider rules the person may save instead, for a single shell command: `npm run *`, then
    /// `npm *` (#702). Each carries its own `ref`; the save names the one chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broader: Option<Vec<StandingRulePreviewRulesBroader>>,
}

impl StandingRulePreviewRules {
    /// The fields without a default. The others have theirs.
    pub fn new(rules: Vec<PermissionRule>, r#ref: String) -> Self {
        Self {
            rules,
            r#ref,
            broader: None,
        }
    }
}

/// Wider rules the person may save instead, for a single shell command: `npm run *`, then
/// `npm *` (#702). Each carries its own `ref`; the save names the one chosen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingRulePreviewRulesBroader {
    pub rules: Vec<PermissionRule>,
    pub r#ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingRulePreviewRefused {
    pub refused: StandingRulePreviewRefusedRefused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingRulePreviewRefusedRefused {
    pub reason: String,
    pub detail: String,
}

/// A gate a paired phone may answer (protocol 2.172, #476): its workflow marked it
/// `phone: continue-or-stop` and the daemon verified, on the definition the run pinned, which of
/// its two options continues the run and which stops it. Absent on every other input. The desktop
/// shows it as "Can be answered from your phone"; nothing else changes about the card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenInputViewPhoneGate {
    pub shape: String,
    /// The run's root workflow id.
    pub workflow_id: String,
    pub step_name: String,
    pub continue_option_id: String,
    pub stop_option_id: String,
}

/// The standing rule each direction of an "always" answer would write (protocol 2.8, #702).
/// Present on a `permission` ask that recorded its tool call; absent on a gate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenInputViewStanding {
    pub allow: StandingRulePreview,
    pub deny: StandingRulePreview,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PendingRevisionsDiscoveryNotIncomplete {
    pub items: Vec<PendingRevisionSummary>,
}

impl Serialize for PendingRevisionsDiscoveryNotIncomplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("items", &self.items)?;
        map.serialize_entry("incomplete", &false)?;
        map.end()
    }
}

impl PendingRevisionsDiscoveryNotIncomplete {
    pub const INCOMPLETE: bool = false;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PendingRevisionsDiscoveryIncomplete {
    pub items: Vec<PendingRevisionSummary>,
    pub reason: PendingRevisionsDiscoveryIncompleteReason,
}

impl Serialize for PendingRevisionsDiscoveryIncomplete {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("items", &self.items)?;
        map.serialize_entry("incomplete", &true)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl PendingRevisionsDiscoveryIncomplete {
    pub const INCOMPLETE: bool = true;
}

orrery_schema::string_enum! {
    pub enum PendingRevisionsDiscoveryIncompleteReason {
        RunScopeRequired = "run-scope-required",
        Limit = "limit",
        BoundaryUnavailable = "boundary-unavailable",
    }
}

/// `InputKindSchema`
pub static INPUT_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 286);
/// `InputAgentSchema`
pub static INPUT_AGENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 287);
/// `StandingRulePreviewSchema`
pub static STANDING_RULE_PREVIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 294);
/// `OpenInputViewSchema`
pub static OPEN_INPUT_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 303);
/// `PendingRevisionSummarySchema`
pub static PENDING_REVISION_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 304);
/// `revisionItems`
pub static REVISION_ITEMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 305);
/// `PendingRevisionsDiscoverySchema`
pub static PENDING_REVISIONS_DISCOVERY_SCHEMA: Schema = Schema::at(&super::GRAPH, 310);
/// `InputsListParamsSchema`
pub static INPUTS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 316);
/// `InputsListResultSchema`
pub static INPUTS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 319);
orrery_schema::parsed!(InputAgent, INPUT_AGENT_SCHEMA);
orrery_schema::parsed!(StandingRulePreview, STANDING_RULE_PREVIEW_SCHEMA);
orrery_schema::parsed!(OpenInputView, OPEN_INPUT_VIEW_SCHEMA);
orrery_schema::parsed!(PendingRevisionSummary, PENDING_REVISION_SUMMARY_SCHEMA);
orrery_schema::parsed!(PendingRevisionsDiscovery, PENDING_REVISIONS_DISCOVERY_SCHEMA);
orrery_schema::parsed!(InputsListParams, INPUTS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(InputsListResult, INPUTS_LIST_RESULT_SCHEMA);
