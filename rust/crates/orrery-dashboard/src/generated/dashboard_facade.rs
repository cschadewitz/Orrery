//! Generated from packages/daemon/src/dashboard/facade.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_protocol::generated::agents::{AgentHealthState, SessionSlotsSummary};
use orrery_protocol::generated::version::ProtocolVersion;
use orrery_reads::generated::read_projections::{AgentFacts, AgentSlotFacts, InputFacts, RunFacts};

/// What is kept of `hello`: which daemon this is, and the session slots it tells every caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloFacts {
    pub protocol: ProtocolVersion,
    pub orrery_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_slots: Option<SessionSlotsSummary>,
}

impl HelloFacts {
    /// The fields without a default. The others have theirs.
    pub fn new(protocol: ProtocolVersion, orrery_version: String) -> Self {
        Self {
            protocol,
            orrery_version,
            session_slots: None,
        }
    }
}

/// What is kept of `runs.list`: the filter's total, and no row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunsTotal {
    /// The eight added up, so the numbers on one packet always agree with each other. It is their
    /// sum as read, so it carries the same run twice or not at all when a count does.
    pub total: i64,
}

/// What is kept of `agents.list`: each agent's health state, and nothing that names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStates {
    pub agents: Vec<AgentStatesAgents>,
}

/// What is kept of `runs.list` for rows: each row's facts, and where the read's next page starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsListed {
    pub runs: Vec<RunFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl RunsListed {
    /// The fields without a default. The others have theirs.
    pub fn new(runs: Vec<RunFacts>) -> Self {
        Self {
            runs,
            next_cursor: None,
        }
    }
}

/// What is kept of `inputs.list` for rows: where each open ask is, and the one waiting count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputsListed {
    pub inputs: Vec<InputFacts>,
    /// The daemon's one count of what waits on a person. Never tallied from `items`.
    pub waiting: i64,
}

/// What is kept of `agents.list` for rows: each agent's facts, and session use by agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsListed {
    pub agents: Vec<AgentFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_slots: Option<AgentSlotFacts>,
}

impl AgentsListed {
    /// The fields without a default. The others have theirs.
    pub fn new(agents: Vec<AgentFacts>) -> Self {
        Self {
            agents,
            session_slots: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatesAgents {
    pub state: AgentHealthState,
}

/// `HelloFacts`
pub static HELLO_FACTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 3);
/// `RunsTotal`
pub static RUNS_TOTAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 4);
/// `InputsWaiting`
pub static INPUTS_WAITING_SCHEMA: Schema = Schema::at(&super::GRAPH, 5);
/// `AgentStates`
pub static AGENT_STATES_SCHEMA: Schema = Schema::at(&super::GRAPH, 8);
/// `RunsListed`
pub static RUNS_LISTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 22);
/// `InputsListed`
pub static INPUTS_LISTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 30);
/// `AgentsListed`
pub static AGENTS_LISTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 38);
orrery_schema::parsed!(HelloFacts, HELLO_FACTS_SCHEMA);
orrery_schema::parsed!(RunsTotal, RUNS_TOTAL_SCHEMA);
orrery_schema::parsed!(AgentStates, AGENT_STATES_SCHEMA);
orrery_schema::parsed!(RunsListed, RUNS_LISTED_SCHEMA);
orrery_schema::parsed!(InputsListed, INPUTS_LISTED_SCHEMA);
orrery_schema::parsed!(AgentsListed, AGENTS_LISTED_SCHEMA);
