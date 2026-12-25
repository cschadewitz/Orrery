//! Generated from packages/core/src/model/one-off.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

pub const ONE_OFF_WORKFLOWS_FLAG: &str = "one-off-workflows";

/// The coordinator-only read that says what is wrong with a graph (#2442). Stores nothing.
pub const CHECK_ONE_OFF_WORKFLOW_TOOL: &str = "check_one_off_workflow";

/// The coordinator-only action that proposes a graph and its start (#2445). Always a card.
pub const RUN_ONE_OFF_WORKFLOW_TOOL: &str = "run_one_off_workflow";

/// The turn limit when nothing names one: a starting guess, to adjust after real runs.
pub const ONE_OFF_DEFAULT_MAX_TURNS: i64 = 30;

/// The most agent turns any run's limit may allow.
pub const RUN_TURN_LIMIT_MAX: i64 = 1_000;

/// The most issues one check lists.
pub const ONE_OFF_MAX_ISSUES: i64 = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOneOffWorkflowArgs {
    pub graph: IndexMap<String, Value>,
    pub inputs: IndexMap<String, Value>,
}

impl CheckOneOffWorkflowArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(graph: IndexMap<String, Value>) -> Self {
        Self {
            graph,
            inputs: IndexMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOneOffWorkflowArgs {
    pub task: String,
    pub graph: IndexMap<String, Value>,
    pub inputs: IndexMap<String, Value>,
    /// The turn limit to propose. Absent: the configured one, else `ONE_OFF_DEFAULT_MAX_TURNS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<i64>,
}

impl RunOneOffWorkflowArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(task: String, graph: IndexMap<String, Value>) -> Self {
        Self {
            task,
            graph,
            inputs: IndexMap::new(),
            max_turns: None,
        }
    }
}

/// What marks a run as one-off (#2444), on the root run's `run.created` only. Set by the daemon's own
/// start path for an approved action, never taken from a caller. Which thread and action it was is
/// the run's `coordinator` record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOneOff {
    pub task: String,
    pub graph_revision: String,
}

/// The most agent turns a run may take, counted over it and every run below it (#2443). Recorded on
/// the root run's `run.created` only; absent means no limit. Every prompt sent to an agent is a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTurnLimit {
    pub max: i64,
}

/// What a one-off graph is for, in one line: the card's heading, the definition's name and the run's
/// name. The agent's words, shown inert.
pub type OneOffTask = String;

/// `oneOffRevision` of a graph: the digest of the graph as Orrery reads it.
pub type OneOffRevision = String;

/// `OneOffTaskSchema`
pub static ONE_OFF_TASK_SCHEMA: Schema = Schema::at(&super::GRAPH, 625);
/// `CheckOneOffWorkflowArgsSchema`
pub static CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 626);
/// `RunOneOffWorkflowArgsSchema`
pub static RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 629);
/// `OneOffRevisionSchema`
pub static ONE_OFF_REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 630);
/// `RunOneOffSchema`
pub static RUN_ONE_OFF_SCHEMA: Schema = Schema::at(&super::GRAPH, 631);
/// `RunTurnLimitSchema`
pub static RUN_TURN_LIMIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 632);
orrery_schema::parsed!(CheckOneOffWorkflowArgs, CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA);
orrery_schema::parsed!(RunOneOffWorkflowArgs, RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA);
orrery_schema::parsed!(RunOneOff, RUN_ONE_OFF_SCHEMA);
orrery_schema::parsed!(RunTurnLimit, RUN_TURN_LIMIT_SCHEMA);
