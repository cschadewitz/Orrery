//! Generated from packages/protocol/src/one-off.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::workflow_inputs::ValidationResultView;
use orrery_model::generated::model_one_off::RunTurnLimit;

/// The key of a `run_one_off_workflow` action's arguments that holds the daemon's reading of them.
pub const COORDINATOR_CHECKED_ONE_OFF_KEY: &str = "checked";

/// What a check answers. An issue's path is where it is in the arguments:
/// `graph.nodes.fix.body.graph.nodes.build.prompt`. `guards` is there exactly when
/// `validation.ok` is: the graph's digest, and the configuration generation it was checked against.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckOneOffWorkflowResult {
    pub validation: ValidationResultView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guards: Option<CheckOneOffWorkflowResultGuards>,
    pub as_of: String,
}

impl CheckOneOffWorkflowResult {
    /// The fields without a default. The others have theirs.
    pub fn new(validation: ValidationResultView, as_of: String) -> Self {
        Self {
            validation,
            guards: None,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    /// Whether an agent may run shell commands without asking a person, under the rules in force when
    /// the graph was proposed: `any` command, `some` (a rule allows certain ones), `none`, or `unknown`,
    /// which a card shows as something to be careful about and never as `none`.
    pub enum OneOffShell {
        Any = "any",
        Some = "some",
        None = "none",
        Unknown = "unknown",
    }
}

/// One for every prompt an agent is sent: an agent step, or a decision an agent makes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedAgent {
    pub path: String,
    pub agent_id: String,
    pub host_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub shell: OneOffShell,
}

impl CheckedAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, agent_id: String, host_id: String, shell: OneOffShell) -> Self {
        Self {
            path,
            agent_id,
            host_id,
            model: None,
            shell,
        }
    }
}

/// One for every gate and every decision a person makes. `automatic` is null when only a person can
/// answer. Otherwise the gate answers itself with `option` (an option's id) whenever the expression
/// `when` holds, and nobody is asked: a card shows both, and never counts it as a stop for a person.
/// Either kind may also sit on a route the run does not take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedQuestion {
    pub path: String,
    pub automatic: Option<CheckedQuestionAutomatic>,
}

impl CheckedQuestion {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String) -> Self {
        Self { path, automatic: None }
    }
}

/// A published workflow the run can reach. What a one-off graph may not hold, this may: `extras`
/// names each such thing by its field (`command`, `hooks`, `secretEnv`, `capabilities`, `fork`,
/// `subagents`, ...), or `plugin` for a plugin step and `secretInput` for an input. It is an open
/// list, so a card shows a name it does not know as it is. Paths begin `workflow(\<id>)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedWorkflow {
    pub id: String,
    pub name: String,
    pub version: String,
    pub revision: String,
    pub agents: Vec<CheckedAgent>,
    pub questions: Vec<CheckedQuestion>,
    /// The published workflows it runs in turn. Each has an entry of its own.
    pub runs: Vec<String>,
    pub extras: Vec<CheckedWorkflowExtras>,
}

/// What the graph alone does not say, as the daemon read it when the action was proposed. The card
/// draws this beside the graph. The start is refused if the graph's digest, the configuration
/// generation or the revision of any workflow in `workflows` is no longer this. `path` is where in
/// the graph, as the check's issues name places.
///
/// A card must not say that no command or hook is involved because the graph has none:
///
/// - `workflows` may, and says so in `extras`.
/// - Hooks set in the configuration, not in a workflow, run for one-off runs as for any other, and
/// are not listed here.
/// - An agent runs its own shell commands, as far as `shell` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCheckedOneOff {
    pub graph_revision: String,
    pub config_generation: String,
    /// The limit the run starts with: the proposed one, or the configured default.
    pub turn_limit: RunTurnLimit,
    pub agents: Vec<CoordinatorCheckedOneOffAgents>,
    pub questions: Vec<CheckedQuestion>,
    /// One for every place the graph itself runs a published workflow, by its id.
    pub runs: Vec<CoordinatorCheckedOneOffRuns>,
    /// Every published workflow the run can reach, through others too, once each.
    pub workflows: Vec<CheckedWorkflow>,
}

/// The whole arguments of a proposed `run_one_off_workflow` action, as its card reads them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorOneOffActionArgs {
    pub task: String,
    pub graph: IndexMap<String, Value>,
    pub inputs: IndexMap<String, Value>,
    /// The turn limit to propose. Absent: the configured one, else `ONE_OFF_DEFAULT_MAX_TURNS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<i64>,
    pub checked: CoordinatorCheckedOneOff,
}

impl CoordinatorOneOffActionArgs {
    /// The fields without a default. The others have theirs.
    pub fn new(task: String, graph: IndexMap<String, Value>, checked: CoordinatorCheckedOneOff) -> Self {
        Self {
            task,
            graph,
            inputs: IndexMap::new(),
            max_turns: None,
            checked,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckOneOffWorkflowResultGuards {
    pub graph_revision: String,
    pub config_generation: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedQuestionAutomatic {
    pub when: String,
    pub option: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedWorkflowExtras {
    pub path: String,
    pub what: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoordinatorCheckedOneOffAgents {
    pub path: String,
    pub agent_id: String,
    pub host_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub shell: OneOffShell,
    /// The template's whole text, for a step that names one instead of a prompt of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<CoordinatorCheckedOneOffAgentsTemplate>,
}

impl CoordinatorCheckedOneOffAgents {
    /// The fields without a default. The others have theirs.
    pub fn new(path: String, agent_id: String, host_id: String, shell: OneOffShell) -> Self {
        Self {
            path,
            agent_id,
            host_id,
            model: None,
            shell,
            template: None,
        }
    }
}

/// The template's whole text, for a step that names one instead of a prompt of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorCheckedOneOffAgentsTemplate {
    pub id: String,
    pub text: String,
}

/// One for every place the graph itself runs a published workflow, by its id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoordinatorCheckedOneOffRuns {
    pub path: String,
    pub id: String,
}

/// `CheckOneOffWorkflowResultSchema`
pub static CHECK_ONE_OFF_WORKFLOW_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2117);
/// `OneOffShellSchema`
pub static ONE_OFF_SHELL_SCHEMA: Schema = Schema::at(&super::GRAPH, 2118);
/// `CheckedAgentSchema`
pub static CHECKED_AGENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2119);
/// `CheckedQuestionSchema`
pub static CHECKED_QUESTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2122);
/// `CheckedWorkflowSchema`
pub static CHECKED_WORKFLOW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2127);
/// `CoordinatorCheckedOneOffSchema`
pub static COORDINATOR_CHECKED_ONE_OFF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2135);
/// `CoordinatorOneOffActionArgsSchema`
pub static COORDINATOR_ONE_OFF_ACTION_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2136);
orrery_schema::parsed!(CheckOneOffWorkflowResult, CHECK_ONE_OFF_WORKFLOW_RESULT_SCHEMA);
orrery_schema::parsed!(CheckedAgent, CHECKED_AGENT_SCHEMA);
orrery_schema::parsed!(CheckedQuestion, CHECKED_QUESTION_SCHEMA);
orrery_schema::parsed!(CheckedWorkflow, CHECKED_WORKFLOW_SCHEMA);
orrery_schema::parsed!(CoordinatorCheckedOneOff, COORDINATOR_CHECKED_ONE_OFF_SCHEMA);
orrery_schema::parsed!(CoordinatorOneOffActionArgs, COORDINATOR_ONE_OFF_ACTION_ARGS_SCHEMA);
