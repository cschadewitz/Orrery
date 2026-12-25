//! Generated from packages/daemon/src/read-projections.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_protocol::generated::agents::AgentHealthState;
use orrery_protocol::generated::inputs::InputKind;
use orrery_protocol::generated::status::DisplayStatus;

/// What is read of an error: its code. Never the message or the details.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorFacts {
    pub code: String,
}

/// What is read of a run row (`RunSummaryView`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFacts {
    pub id: String,
    /// What `runs.list` calls the run: its work item's or request's title, else its workflow id.
    pub name: String,
    pub workflow_id: String,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunFactsOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorFacts>,
    /// Read only to tell that a run is a simulation. Nothing of it is kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<RunFactsDryRun>,
    /// Present when the read was asked for `operations`: the run's last event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations: Option<RunFactsOperations>,
}

impl RunFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, workflow_id: String, status: DisplayStatus, created_at: String) -> Self {
        Self {
            id,
            name,
            workflow_id,
            status,
            created_at,
            started_at: None,
            finished_at: None,
            waiting_on: None,
            waiting_since: None,
            parent_run_id: None,
            origin: None,
            agent_id: None,
            error: None,
            dry_run: None,
            operations: None,
        }
    }
}

/// What is read of a step attempt (`StepView`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepFacts {
    pub id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<f64>,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    pub scheduled_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorFacts>,
}

impl StepFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        node_id: String,
        node_type: String,
        attempt: f64,
        status: DisplayStatus,
        scheduled_at: String,
    ) -> Self {
        Self {
            id,
            node_id,
            node_type,
            attempt,
            iteration: None,
            status,
            waiting_on: None,
            scheduled_at,
            started_at: None,
            finished_at: None,
            agent_id: None,
            error: None,
        }
    }
}

/// What is read of `runs.get`: the run, its steps in scheduling order, and its position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDetailFacts {
    pub run: RunFacts,
    pub steps: Vec<StepFacts>,
    pub last_seq: f64,
}

/// What is read of an open ask (`OpenInputView`): where it is and who it blocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputFacts {
    pub id: String,
    /// `permission` is tier 1 (an agent turn is held open), `decision` and `question` are
    /// tier 2 gates. The tiers are the design's; the kinds are the engine's.
    pub kind: InputKind,
    pub run_id: String,
    pub run_name: String,
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub requested_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<InputFactsAgent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<InputFactsLive>,
}

impl InputFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        kind: InputKind,
        run_id: String,
        run_name: String,
        step_run_id: String,
        requested_at: String,
    ) -> Self {
        Self {
            id,
            kind,
            run_id,
            run_name,
            step_run_id,
            node_id: None,
            requested_at,
            agent: None,
            live: None,
        }
    }
}

/// What is read of a configured agent (`AgentView`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFacts {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub host_id: String,
    pub roles: Vec<String>,
    pub state: AgentHealthState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_handshake_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ErrorFacts>,
}

impl AgentFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, host_id: String, roles: Vec<String>, state: AgentHealthState) -> Self {
        Self {
            id,
            name: None,
            kind: None,
            host_id,
            roles,
            state,
            last_handshake_at: None,
            last_error: None,
        }
    }
}

/// What is read of `agents.list`'s session slots: use and cap by agent id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSlotFacts {
    pub limits: AgentSlotFactsLimits,
    pub in_use: AgentSlotFactsInUse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFactsOrigin {
    pub workspace_id: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
}

impl RunFactsOrigin {
    /// The fields without a default. The others have theirs.
    pub fn new(workspace_id: String, run_id: String) -> Self {
        Self {
            workspace_id,
            run_id,
            step_run_id: None,
        }
    }
}

/// Read only to tell that a run is a simulation. Nothing of it is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFactsDryRun {}

/// Present when the read was asked for `operations`: the run's last event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunFactsOperations {
    pub last_seq: f64,
    pub last_activity_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputFactsAgent {
    pub id: String,
    pub host_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputFactsLive {
    pub state: InputFactsLiveState,
}

orrery_schema::string_enum! {
    pub enum InputFactsLiveState {
        Pending = "pending",
        Accepting = "accepting",
        Expired = "expired",
        OwnerUnavailable = "owner-unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSlotFactsLimits {
    pub agents: IndexMap<String, f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSlotFactsInUse {
    pub agents: IndexMap<String, f64>,
}

/// `ErrorFacts`
pub static ERROR_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `RunFacts`
pub static RUN_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 12);
/// `StepFacts`
pub static STEP_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
/// `RunDetailFacts`
pub static RUN_DETAIL_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 16);
/// `InputFacts`
pub static INPUT_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 22);
/// `AgentFacts`
pub static AGENT_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 24);
/// `AgentSlotFacts`
pub static AGENT_SLOT_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 27);
orrery_schema::parsed!(ErrorFacts, ERROR_FACTS_SCHEMA);
orrery_schema::parsed!(RunFacts, RUN_FACTS_SCHEMA);
orrery_schema::parsed!(StepFacts, STEP_FACTS_SCHEMA);
orrery_schema::parsed!(RunDetailFacts, RUN_DETAIL_FACTS_SCHEMA);
orrery_schema::parsed!(InputFacts, INPUT_FACTS_SCHEMA);
orrery_schema::parsed!(AgentFacts, AGENT_FACTS_SCHEMA);
orrery_schema::parsed!(AgentSlotFacts, AGENT_SLOT_FACTS_SCHEMA);
