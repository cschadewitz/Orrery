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

/// What a model is told a one-off graph is: the format, and nothing a one-off graph may not use. It is
/// the description of `check_one_off_workflow`, and what a real model's graphs were tested with (#2441,
/// `docs/one-off-graphs.md`), so run that test again after changing it.
pub const ONE_OFF_GRAPH_FORMAT: &str = "The whole graph, as one JSON object: { \"start\", \"nodes\", \"edges\", \"vars\"? }. A field not listed here is refused.\n\n\"nodes\" maps a step id (letters, digits, - and _) to a step. Every step has \"type\", and may have \"name\" and \"description\". The types:\n- start: exactly one in each graph, named by \"start\". No edge leads to it.\n- end: \"outcome\" is success (the default), failure or cancelled; \"message\"?. No edge leaves it. Each graph needs at least one.\n- agent: an agent does a piece of work. \"agent\": {\"id\": \"...\"} or {\"role\": \"...\"}; \"prompt\": the full instructions. \"produces\"?: files it must hand on to later steps, each {\"kind\", \"name\", \"path\", \"validate\"?: {\"requiredFields\"?: [...], \"fieldValues\"?: {\"field\": [\"allowed\", ...]}}}. Orrery keeps these files with the run, not at \"path\" in the workspace: when the person wants a file in the workspace, say where in the prompt and leave it out of \"produces\". \"inputs\"?: files earlier steps produce, each {\"name\", \"required\"?}, with exactly the \"name\" that step's \"produces\" gives; use \"required\": false when it may not exist yet. Listing a file does not show it to the agent: put {{ inputs['NAME'].content }} in the prompt, and never the file's \"path\". Agents share the workspace but not their conversations, so pass findings on as files. A field to route on goes in the file's YAML front matter: list it in \"validate\" and ask for it in the prompt. \"kind\" is one of plan, implementation, test-report, review, decision, generic.\n- decision: picks a branch. \"options\": [ids]; \"defaultOption\"?; \"source\": {\"kind\": \"artifact\", \"artifact\": file name, \"field\"}, or {\"kind\": \"expression\", \"expr\"}, or {\"kind\": \"human\", \"question\"}.\n- gate: waits for the person's answer. \"question\"; \"options\"? (default [\"approve\", \"reject\"]).\n- set: \"vars\": {\"round\": \"=vars.round + 1\"}. A text value starting with = is an expression. First values go in the graph's \"vars\".\n- loop: repeats \"body\". \"mode\": \"until\" or \"while\" with \"condition\", or \"forEach\" with \"items\" (an expression giving a list; the body reads vars.item). \"maxIterations\" (default 10). Reaching it is not a failure: check the result after the loop.\n- parallel: runs every one of \"branches\": {\"name\": body, ...} at the same time and waits for all, or runs \"forEach\": {\"items\", \"body\"} once per item. \"concurrency\"? (default 4).\n- subworkflow: runs a published workflow. \"workflow\": its id; \"vars\"?.\nA body is {\"graph\": {\"start\", \"nodes\", \"edges\"}}, a complete graph with its own start and end, or {\"workflow\": published id}.\n\n\"edges\" is a list of {\"from\", \"to\", \"when\"?, \"label\"?}. Every step except end needs an edge out. A step's edges are tried in order: the first whose \"when\" is true is taken, else the one without \"when\", and a step has at most one without. After a decision or gate, test its answer: \"choice == 'approve'\". An edge may lead back to an earlier step; bound that with a set step and a variable.\n\nExpressions read vars.x and artifacts.NAME.data.FIELD (a file's front matter; write artifacts['test-report'].data.passed when a name has a hyphen), with == != < <= > >= + - && || ! and 'single quoted' text. A prompt, question or path may hold {{ expression }}. {{ artifacts.NAME.content }} puts a file's whole text there: use it when a question should show the person a file and not only name it.\n\nNot allowed: custom or plugin steps, command or review steps, hooks, secrets.\n\nExample:\n{\"start\": \"start\", \"nodes\": {\"start\": {\"type\": \"start\"}, \"tidy\": {\"type\": \"agent\", \"agent\": {\"role\": \"builder\"}, \"prompt\": \"Sort CHANGELOG.md by date and list what you moved.\", \"produces\": [{\"kind\": \"generic\", \"name\": \"moved\", \"path\": \".orrery/work/moved.md\"}]}, \"check\": {\"type\": \"agent\", \"agent\": {\"role\": \"reviewer\"}, \"prompt\": \"Check that CHANGELOG.md is in order and fix what is not. What was moved:\\n\\n{{ inputs['moved'].content }}\", \"inputs\": [{\"name\": \"moved\"}]}, \"done\": {\"type\": \"end\"}}, \"edges\": [{\"from\": \"start\", \"to\": \"tidy\"}, {\"from\": \"tidy\", \"to\": \"check\"}, {\"from\": \"check\", \"to\": \"done\"}]}";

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
pub static ONE_OFF_TASK_SCHEMA: Schema = Schema::at(&super::GRAPH, 432);
/// `CheckOneOffWorkflowArgsSchema`
pub static CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 433);
/// `RunOneOffWorkflowArgsSchema`
pub static RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA: Schema = Schema::at(&super::GRAPH, 436);
/// `OneOffRevisionSchema`
pub static ONE_OFF_REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 437);
/// `RunOneOffSchema`
pub static RUN_ONE_OFF_SCHEMA: Schema = Schema::at(&super::GRAPH, 438);
/// `RunTurnLimitSchema`
pub static RUN_TURN_LIMIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 439);
orrery_schema::parsed!(CheckOneOffWorkflowArgs, CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA);
orrery_schema::parsed!(RunOneOffWorkflowArgs, RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA);
orrery_schema::parsed!(RunOneOff, RUN_ONE_OFF_SCHEMA);
orrery_schema::parsed!(RunTurnLimit, RUN_TURN_LIMIT_SCHEMA);
