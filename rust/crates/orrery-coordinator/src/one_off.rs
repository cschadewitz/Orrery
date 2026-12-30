//! One-off workflows for the coordinator (#2442, #2445; incubating flag `one-off-workflows`, which
//! also needs `coordinator`): the check of a graph, the daemon's reading of one it proposes, and the
//! last check before an approved one starts.
//!
//! The two tools are the coordinator's own. They are not in the shared operator registry, so an
//! outside MCP client never sees them, and their schemas name no `daemon`, so neither is ever routed
//! to a linked daemon.
//!
//! - `check_one_off_workflow` is a read. It answers `orrery_core::workflow::check_one_off_workflow`
//!   against the configuration in force, with the guards of a valid graph, and writes nothing.
//! - `run_one_off_workflow` is always a card. An invalid graph is answered to the agent and never
//!   reaches a person, and neither is one the card cannot show whole (`one_off_card_refusal`). A valid
//!   one is proposed with what the graph alone does not say under `checked`:
//!   each prompt's agent, host, model, shell access and template text, where a person is asked, every
//!   published workflow the run can reach with its revision and the same facts, the turn limit, the
//!   graph's digest and the configuration generation. The approval's `argsDigest` covers all of it.
//!   When the approved start is due, the graph is checked and everything is read again; any difference
//!   starts nothing.
//!
//! Both need the person's own authority to write a workflow and start it
//! ([`CoordinatorOneOffAuthority`]), asked afresh at every step. The start itself (#2444) is given
//! as `start`; without one, only the check is offered.
//!
//! From packages/daemon/src/coordinator/one-off.ts.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{Json, JsonObject, LocalBoxFuture, OrreryError, Result};
use orrery_contracts::agents::AgentRegistry;
use orrery_core::template::{TemplateRegistry, template_references};
use orrery_core::workflow::{
    OneOffCheckContext, OneOffExtra, OneOffPart, OneOffPrompt, OneOffReached, ValidationIssue, ValidationResult,
    check_one_off_workflow, one_off_parts, one_off_reach, workflow_revision,
};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy};
use orrery_js::regexp::RegExp;
use orrery_js::{date, json, regexp, string};
use orrery_model::coordinator::CoordinatorAction;
use orrery_model::features::FeatureContext;
use orrery_model::one_off::one_off_workflows_enabled;
use orrery_model::permission::{PermissionPolicy, unverified_execute_allowed};
use orrery_model::{
    AgentDriver, AgentSpec, AgentType, CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA, CHECK_ONE_OFF_WORKFLOW_TOOL,
    COORDINATOR_ACTION_ARGS_MAX, CheckOneOffWorkflowArgs, CoordinatorActionOutcome, CoordinatorVia, MutationActor,
    ONE_OFF_DEFAULT_MAX_TURNS, PermissionDecision, PermissionRuleMatch, RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA,
    RUN_ONE_OFF_WORKFLOW_TOOL, RunOneOffWorkflowArgs, RunTurnLimit, ToolKind,
};
use orrery_protocol::one_off::{
    COORDINATOR_CHECKED_ONE_OFF_KEY, CheckOneOffWorkflowResult, CheckOneOffWorkflowResultGuards, CheckedAgent,
    CheckedQuestion, CheckedQuestionAutomatic, CheckedWorkflow, CheckedWorkflowExtras, CoordinatorCheckedOneOff,
    CoordinatorCheckedOneOffAgents, CoordinatorCheckedOneOffAgentsTemplate, CoordinatorCheckedOneOffRuns,
    CoordinatorOneOffActionArgs, OneOffShell,
};
use orrery_protocol::one_off_card::one_off_card_refusal;
use orrery_protocol::{CoordinatorToolEffect, CoordinatorToolView, ValidationIssueView, ValidationResultView};
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity};
use orrery_schema::{Parse, Schema};

use crate::gateway::Due;
use crate::gateway::helpers::json_bytes;
use crate::one_off_start::{OneOffStartAnswer, OneOffStartInput};
use crate::schemas::input_json_schema;
use crate::value::without;

/// The coordinator's own tools for one-off workflows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoordinatorOneOffTool {
    Check,
    Run,
}

const GRAPH_FORMAT: &str = r#"The graph is { start, nodes, edges, vars?, inputSchema? }.
- nodes maps a step id to a step with a "type": start, end (outcome?: success or failure, message?), agent, decision, gate, set, loop, parallel or subworkflow. start names the start step.
- edges is a list of { from, to, when? }. when is an expression over vars, and over choice after a decision or a gate.
- agent: agent is an agent id or { "role": "<role>" }, with either prompt or template. inputs takes earlier files, produces declares the files it writes.
- decision: options, defaultOption?, and source, whose kind is expression, artifact, agent, human or matrix.
- gate asks the person: question, options?. set assigns vars; a value that starts with "=" is an expression.
- loop: mode, condition or items, maxIterations and body. parallel: branches, a map of names to bodies, or forEach { items, body }.
- A body or branch is { "graph": { start, nodes, edges } } or { "workflow": "<published workflow id>" }. subworkflow runs a published workflow: workflow, vars?.
Command steps, plugin steps, code review steps, hooks and secrets are refused. Name agents, roles and templates from list_launch_choices, and workflows from list_workflows."#;

impl CoordinatorOneOffTool {
    pub const ALL: [CoordinatorOneOffTool; 2] = [Self::Check, Self::Run];

    /// `isCoordinatorOneOffTool`: the tool of this name.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.as_str() == name)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => CHECK_ONE_OFF_WORKFLOW_TOOL,
            Self::Run => RUN_ONE_OFF_WORKFLOW_TOOL,
        }
    }

    fn effect(self) -> CoordinatorToolEffect {
        match self {
            Self::Check => CoordinatorToolEffect::Read,
            Self::Run => CoordinatorToolEffect::Run,
        }
    }

    fn schema(self) -> &'static Schema {
        match self {
            Self::Check => &CHECK_ONE_OFF_WORKFLOW_ARGS_SCHEMA,
            Self::Run => &RUN_ONE_OFF_WORKFLOW_ARGS_SCHEMA,
        }
    }

    fn description(self) -> String {
        match self {
            Self::Check => format!(
                "Check a workflow graph you wrote for one task, and the inputs it would start with. Answers every problem found and where it is, or the guards of a valid graph. Stores nothing and asks nobody.\n{GRAPH_FORMAT}"
            ),
            Self::Run => concat!(
                "Propose to run a workflow graph you wrote for one task, without saving it as a workflow. Always a card: the person sees the whole graph and approves once. ",
                "Use it only when they ask for work that no published workflow fits, and check the graph with check_one_off_workflow first, which describes the format. ",
                "task is one plain line saying what the run is for. maxTurns is the most agent turns the whole run may take; leave it out for the configured limit.",
            )
            .to_owned(),
        }
    }
}

/// Starts an approved graph (#2444). One that fails has not said whether a run started, unless it
/// failed with [`OneOffStartRefused`].
pub type StartOneOff = Rc<dyn Fn(OneOffStartInput) -> LocalBoxFuture<'static, Result<OneOffStartAnswer>>>;

/// Whether the actor's credential is in force and still theirs, and may both write any workflow and
/// start one. Never cached.
pub type CoordinatorOneOffAuthority = Rc<dyn Fn(&MutationActor) -> bool>;

/// What a one-off workflow is checked against and started with, from the daemon's own configuration.
#[derive(Clone)]
pub struct CoordinatorOneOffSource {
    /// The configuration generation in force.
    pub material: Rc<dyn Fn() -> Rc<GenerationMaterial>>,
    /// What a one-off workflow is checked against in that generation
    /// (`ConfigurationGenerations::one_off_context`).
    pub context: Rc<dyn Fn(&Rc<GenerationMaterial>) -> OneOffCheckContext<'static>>,
    /// The saved permission files an agent's session reads beside its configured rules.
    pub permission_files: Vec<String>,
    /// Absent: a graph can be checked and not run.
    pub start: Option<StartOneOff>,
}

/// What `coordinator.approvals` allows now, asked afresh at every check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoordinatorOneOffPolicy {
    pub reads: bool,
    pub runs: bool,
}

/// Why nothing was proposed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OneOffNotProposed {
    pub code: &'static str,
    pub message: String,
}

const ISSUES_TOLD: usize = 20;

/// A check's issues as one bounded line.
fn issues_line(issues: &[ValidationIssue]) -> String {
    let told: Vec<_> = issues
        .iter()
        .take(ISSUES_TOLD)
        .map(|issue| {
            let message = regexp!(r"\s+", "g").replace(&issue.message, " ");
            format!("{}: {}", issue.path, string::slice(&message, 0, Some(160)))
        })
        .collect();
    let more = match issues.len().checked_sub(ISSUES_TOLD) {
        None | Some(0) => String::new(),
        Some(more) => format!("; and {more} more"),
    };
    format!("{}{more}", told.join("; "))
}

/// The agent's call a stored action was made for: its arguments without the daemon's reading.
pub fn agent_one_off_args(args: &JsonObject) -> JsonObject {
    without(args, COORDINATOR_CHECKED_ONE_OFF_KEY)
}

/// Two titles no rule is written for: an allow whose pattern matches both allows any command.
const ANY_TITLES: [&str; 2] = ["zq7-orrery-probe --one", "Xw9 orrery probe two"];

/// Which commands `policy` allows without a person. The first rule that matches a call decides it, so
/// a rule for every command ends the search. A place (`scope`, `path`) says where a command runs and
/// not what it does, so only a title pattern makes an allow a narrow one. A judged rule never allows a
/// command, so none is read here.
fn commands_allowed(policy: &PermissionPolicy) -> OneOffShell {
    if !unverified_execute_allowed(policy) {
        return OneOffShell::None;
    }
    let mut some = false;
    // A call the agent left unclassified (`other`) may be a command too.
    for kind in [ToolKind::Execute, ToolKind::Other] {
        let mut decided = false;
        for rule in &policy.rules {
            let given = &rule.r#match;
            if given.kind.is_some_and(|of| of != kind) {
                continue;
            }
            if rule.decision != PermissionDecision::Allow {
                let every_call = PermissionRuleMatch {
                    kind: given.kind,
                    ..PermissionRuleMatch::default()
                };
                if *given != every_call {
                    continue;
                }
                decided = true;
                break;
            }
            let Some(pattern) = &given.title_pattern else {
                return OneOffShell::Any;
            };
            // A pattern that is not a regular expression never allows.
            if let Ok(pattern) = RegExp::new(pattern, "") {
                if ANY_TITLES.iter().all(|title| pattern.test(title)) {
                    return OneOffShell::Any;
                }
                some = true;
            }
        }
        if !decided && policy.default == PermissionDecision::Allow {
            return OneOffShell::Any;
        }
    }
    if some { OneOffShell::Some } else { OneOffShell::None }
}

/// Whether `agent` may run shell commands without asking a person, under the rules in force now.
/// `Some` and `None` are answered only for the Claude Agent SDK route, where the daemon itself decides
/// every call in process and a failure denies (`docs/agent-hook-coverage.md`). On an ACP route the
/// agent's own settings may allow more than Orrery's rules say, which is `Unknown`. Opting into
/// `nativeToolHook: experimental` does not change that: it is a setting, not proof of coverage.
pub async fn one_off_shell(agent: &AgentSpec, permission_files: &[String]) -> Result<OneOffShell> {
    // Its steps run under another daemon's rules.
    if agent.r#type == AgentType::OrreryDaemon {
        return Ok(OneOffShell::Unknown);
    }
    // Codex runs commands inside its own sandbox and asks only to leave it.
    if agent.driver == Some(AgentDriver::CodexAppServer) {
        return Ok(OneOffShell::Any);
    }
    let readable = Cell::new(true);
    let unreadable = |_: &str, _: &OrreryError| readable.set(false);
    let load = PolicyLoad {
        on_unreadable: Some(&unreadable),
        ..PolicyLoad::default()
    };
    let policy = load_effective_permission_policy(&agent.id, &agent.permissions, permission_files, load).await?;
    if !readable.get() {
        return Ok(OneOffShell::Unknown);
    }
    Ok(match commands_allowed(&policy) {
        OneOffShell::Any => OneOffShell::Any,
        allowed if agent.driver == Some(AgentDriver::ClaudeAgentSdk) => allowed,
        _ => OneOffShell::Unknown,
    })
}

/// A template's body, then the body of each template it includes, once each, under its id.
fn template_text(templates: &TemplateRegistry, id: &str) -> Result<String> {
    let body = &templates.get(id)?.body;
    let mut parts = vec![body.clone()];
    let mut seen = IndexSet::from([id.to_owned()]);
    // The templates being read, innermost last: what each still includes.
    let mut reading = vec![template_references(body)?.into_iter()];
    while let Some(includes) = reading.last_mut() {
        let Some(name) = includes.next() else {
            reading.pop();
            continue;
        };
        if seen.contains(&name) {
            continue;
        }
        let Some(partial) = templates.find(&name) else {
            continue;
        };
        parts.push(format!("--- included template: {name} ---\n{}", partial.body));
        seen.insert(name);
        reading.push(template_references(&partial.body)?.into_iter());
    }
    Ok(parts.join("\n\n"))
}

/// What a graph's own check and the reading of what it would run came to.
enum Reading {
    Invalid(ValidationResult),
    Checked(CoordinatorCheckedOneOff),
}

type Shells = HashMap<String, OneOffShell>;

/// The facts of every prompt in `parts`, each with the step or the decision that sends it.
fn prompts<'a>(
    agents: &AgentRegistry,
    shells: &Shells,
    parts: &'a [OneOffPart],
) -> Result<Vec<(CheckedAgent, &'a OneOffPrompt)>> {
    let mut found = Vec::new();
    for part in parts {
        let OneOffPart::Agent { path, agent, step, .. } = part else {
            continue;
        };
        let agent = agents.resolve(agent)?.agent;
        // A remote daemon's agent runs on the remote or pool it names, not on its own `host_id`.
        let named = (agent.r#type == AgentType::OrreryDaemon)
            .then(|| agent.profile.as_ref().or(agent.pool.as_ref()))
            .flatten();
        let shell = shells.get(&agent.id).copied().unwrap_or(OneOffShell::Unknown);
        let host_id = named.unwrap_or(&agent.host_id).clone();
        let mut fact = CheckedAgent::new(path.clone(), agent.id.clone(), host_id, shell);
        fact.model = agent.default_model.clone().filter(|model| !model.is_empty());
        found.push((fact, step));
    }
    Ok(found)
}

fn questions(parts: &[OneOffPart]) -> Vec<CheckedQuestion> {
    let question = |part: &OneOffPart| match part {
        OneOffPart::Question { path, automatic, .. } => Some(CheckedQuestion {
            path: path.clone(),
            automatic: automatic.as_ref().map(|automatic| CheckedQuestionAutomatic {
                when: automatic.when.clone(),
                option: automatic.option.clone(),
            }),
        }),
        _ => None,
    };
    parts.iter().filter_map(question).collect()
}

fn runs(parts: &[OneOffPart]) -> Vec<CoordinatorCheckedOneOffRuns> {
    let run = |part: &OneOffPart| match part {
        OneOffPart::Workflow { path, workflow_id, .. } => Some(CoordinatorCheckedOneOffRuns {
            path: path.clone(),
            id: workflow_id.clone(),
        }),
        _ => None,
    };
    parts.iter().filter_map(run).collect()
}

/// A published workflow the graph can reach, as the card shows it.
fn checked_workflow(agents: &AgentRegistry, shells: &Shells, reached: &OneOffReached) -> Result<CheckedWorkflow> {
    let definition = &reached.definition;
    let agents = prompts(agents, shells, &reached.parts)?;
    let next: IndexSet<String> = runs(&reached.parts).into_iter().map(|run| run.id).collect();
    let extra = |extra: &OneOffExtra| CheckedWorkflowExtras {
        path: extra.path.clone(),
        what: extra.what.clone(),
    };
    Ok(CheckedWorkflow {
        id: definition.id.clone(),
        name: definition.name.clone(),
        version: definition.version.clone(),
        revision: workflow_revision(definition),
        agents: agents.into_iter().map(|(fact, _)| fact).collect(),
        questions: questions(&reached.parts),
        runs: next.into_iter().collect(),
        extras: reached.extras.iter().map(extra).collect(),
    })
}

/// An approved start, as the gateway asks for it.
pub struct ApprovedOneOff<'a> {
    pub approver: &'a MutationActor,
    /// The arguments the action stores: the agent's call with what the card showed under `checked`.
    pub stored: &'a JsonObject,
    pub via: &'a CoordinatorVia,
    pub due: &'a Due,
    /// Whether the approver may start one-off workflows now.
    pub may_run: Rc<dyn Fn() -> bool>,
}

pub struct CoordinatorOneOff {
    source: CoordinatorOneOffSource,
    holds: CoordinatorOneOffAuthority,
}

impl CoordinatorOneOff {
    pub fn new(source: CoordinatorOneOffSource, holds: CoordinatorOneOffAuthority) -> Self {
        CoordinatorOneOff { source, holds }
    }

    /// Whether `tool` is offered to `actor` now, under the `coordinator.approvals` in force.
    pub fn offers(&self, actor: &MutationActor, tool: CoordinatorOneOffTool, policy: CoordinatorOneOffPolicy) -> bool {
        let runs = || policy.runs && self.source.start.is_some();
        policy.reads && (tool == CoordinatorOneOffTool::Check || runs()) && self.holds(actor)
    }

    /// Whether `actor` may still write and start a one-off workflow.
    pub fn holds(&self, actor: &MutationActor) -> bool {
        one_off_workflows_enabled(&FeatureContext::default()) && (self.holds)(actor)
    }

    pub fn tools(&self, actor: &MutationActor, policy: CoordinatorOneOffPolicy) -> Vec<CoordinatorToolView> {
        CoordinatorOneOffTool::ALL
            .into_iter()
            .filter(|tool| self.offers(actor, *tool, policy))
            .map(|tool| CoordinatorToolView {
                name: tool.as_str().to_owned(),
                description: tool.description(),
                effect: tool.effect(),
                input_schema: input_json_schema(tool.schema()),
            })
            .collect()
    }

    /// What `check_one_off_workflow` answers, or `None` when `args` do not fit its schema.
    pub fn check(&self, args: &Json) -> Option<CheckOneOffWorkflowResult> {
        let args = CheckOneOffWorkflowArgs::parse(args).ok()?;
        let material = (self.source.material)();
        let check = check_one_off_workflow(&args, &(self.source.context)(&material));
        let view = |issue: ValidationIssue| ValidationIssueView {
            path: issue.path,
            message: issue.message,
        };
        Some(CheckOneOffWorkflowResult {
            validation: ValidationResultView {
                ok: check.validation.ok,
                errors: check.validation.errors.into_iter().map(view).collect(),
                warnings: check.validation.warnings.into_iter().map(view).collect(),
            },
            guards: check.checked.map(|checked| CheckOneOffWorkflowResultGuards {
                graph_revision: checked.revision,
                config_generation: material.snapshot.id.clone(),
            }),
            as_of: date::now_iso(),
        })
    }

    /// Check the graph `args` propose and read what its card needs: the arguments the action stores, or
    /// why nothing was proposed. Writes nothing.
    pub async fn propose(
        &self,
        args: &Json,
        default_max_turns: Option<i64>,
    ) -> Result<std::result::Result<JsonObject, OneOffNotProposed>> {
        let refuse = |code, message: String| Ok(Err(OneOffNotProposed { code, message }));
        let (Ok(parsed), Some(asked)) = (RunOneOffWorkflowArgs::parse(args), args.as_object()) else {
            return refuse(
                "PROTOCOL_MESSAGE",
                "invalid arguments; consult this tool's input schema. Nothing was proposed.".to_owned(),
            );
        };
        let max_turns = parsed
            .max_turns
            .or(default_max_turns)
            .unwrap_or(ONE_OFF_DEFAULT_MAX_TURNS);
        let checked = match self.read(&parsed, max_turns).await? {
            Reading::Checked(checked) => checked,
            Reading::Invalid(validation) => {
                return refuse(
                    "WORKFLOW_INVALID",
                    format!(
                        "the graph cannot run as it is, so nothing was proposed. Fix every problem (check_one_off_workflow lists them whole) and propose it again: {}",
                        issues_line(&validation.errors)
                    ),
                );
            }
        };
        let mut stored = asked.clone();
        stored.insert(COORDINATOR_CHECKED_ONE_OFF_KEY.to_owned(), json::to_value(&checked));
        if json_bytes(&stored) > COORDINATOR_ACTION_ARGS_MAX as usize {
            return refuse(
                "PROTOCOL_MESSAGE",
                format!(
                    "this graph, with the templates and published workflows its card has to show, is over the {} KiB an action holds. Make it smaller (shorter prompts, fewer steps, shorter templates, fewer published workflows) and propose it again. Nothing was proposed.",
                    COORDINATOR_ACTION_ARGS_MAX / 1024
                ),
            );
        }
        // The reading both clients draw. They offer no approval for a graph it cannot show whole.
        if let Some(reason) = one_off_card_refusal(&Json::Object(stored.clone())) {
            return refuse(
                "WORKFLOW_INVALID",
                format!(
                    "the approval card cannot show this graph whole, so nothing was proposed: {reason}. Write that part another way and propose it again."
                ),
            );
        }
        Ok(Ok(stored))
    }

    /// Start the graph an approved action holds, once. Everything the card showed is read again first
    /// and must be the same. Never fails: a start that fails without an answer is `Unknown`.
    pub async fn start(&self, approved: ApprovedOneOff<'_>) -> OneOffStartAnswer {
        let refused = |code: &str, message: &str| OneOffStartAnswer::Refused {
            code: code.to_owned(),
            message: message.to_owned(),
        };
        let may_run = approved.may_run;
        let Some(start) = self.source.start.as_ref().filter(|_| may_run()) else {
            return refused(
                "AUTH_FORBIDDEN",
                "the approver may no longer start one-off workflows, or they are turned off",
            );
        };
        let Ok(action) = CoordinatorOneOffActionArgs::parse(&Json::Object(approved.stored.clone())) else {
            return refused("NOT_EXECUTABLE", "the approved action does not hold a checked graph");
        };
        let shown = action.checked;
        let args = RunOneOffWorkflowArgs {
            task: action.task,
            graph: action.graph,
            inputs: action.inputs,
            max_turns: action.max_turns,
        };
        match self.read(&args, shown.turn_limit.max).await {
            Ok(Reading::Checked(now)) if now == shown => {}
            Ok(_) => {
                return refused(
                    "ONE_OFF_CHANGED",
                    "what would run is no longer what the card showed; nothing was started",
                );
            }
            Err(error) => {
                let code = if error.is_orrery() {
                    error.code().as_str()
                } else {
                    "INTERNAL"
                };
                return refused(code, "Orrery could not check the graph again; nothing was started");
            }
        }
        let due = approved.due.clone();
        let check = move || {
            if !due() {
                return Err(OneOffStartRefused::error(
                    "lapsed",
                    "the approval lapsed before the run was started",
                ));
            }
            if !may_run() {
                return Err(OneOffStartRefused::error(
                    "AUTH_FORBIDDEN",
                    "the approver may no longer start one-off workflows",
                ));
            }
            Ok(())
        };
        let started = match check() {
            Ok(()) => {
                let workflow = |workflow: CheckedWorkflow| WorkflowIdentity {
                    id: workflow.id,
                    version: workflow.version,
                    revision: workflow.revision,
                };
                start(OneOffStartInput {
                    task: args.task,
                    graph: args.graph,
                    inputs: args.inputs,
                    turn_limit: shown.turn_limit,
                    graph_revision: shown.graph_revision,
                    config_generation: shown.config_generation,
                    workflows: shown.workflows.into_iter().map(workflow).collect(),
                    approver: approved.approver.clone(),
                    via: approved.via.clone(),
                    check: Rc::new(check),
                })
                .await
            }
            Err(error) => Err(error),
        };
        started.unwrap_or_else(|error| match error.downcast_ref::<OneOffStartRefused>() {
            // The start's own last check, failed through it: nothing was written.
            Some(refusal) => refused(refusal.code, refusal.message),
            None => OneOffStartAnswer::Unknown {
                message: "the start failed before it answered; whether a run started is not known".to_owned(),
                operation_id: None,
                run_id: None,
            },
        })
    }

    /// The daemon's reading of a graph, all of it from one configuration generation.
    async fn read(&self, args: &RunOneOffWorkflowArgs, max_turns: i64) -> Result<Reading> {
        let material = (self.source.material)();
        let context = (self.source.context)(&material);
        let asked = CheckOneOffWorkflowArgs {
            graph: args.graph.clone(),
            inputs: args.inputs.clone(),
        };
        let check = check_one_off_workflow(&asked, &context);
        let Some(checked) = check.checked else {
            return Ok(Reading::Invalid(check.validation));
        };
        let reached = one_off_reach(&checked.graph, &*context.workflow).reached;
        let parts = one_off_parts(&checked.graph, "graph");
        let agents = &material.agents;
        let every = parts.iter().chain(reached.iter().flat_map(|reached| &reached.parts));
        let shells = self.shells(agents, every).await?;

        let mut own = Vec::new();
        for (fact, step) in prompts(agents, &shells, &parts)? {
            let template = match step {
                OneOffPrompt::Step(step) => &step.template,
                OneOffPrompt::Decision(source) => &source.template,
            };
            let template = match template.as_ref().filter(|id| !id.is_empty()) {
                Some(id) => Some(CoordinatorCheckedOneOffAgentsTemplate {
                    id: id.clone(),
                    text: template_text(&material.templates, id)?,
                }),
                None => None,
            };
            own.push(CoordinatorCheckedOneOffAgents {
                path: fact.path,
                agent_id: fact.agent_id,
                host_id: fact.host_id,
                model: fact.model,
                shell: fact.shell,
                template,
            });
        }
        let workflows: Result<_> = reached
            .iter()
            .map(|reached| checked_workflow(agents, &shells, reached))
            .collect();
        let checked = CoordinatorCheckedOneOff {
            graph_revision: checked.revision,
            config_generation: material.snapshot.id.clone(),
            turn_limit: RunTurnLimit { max: max_turns },
            agents: own,
            questions: questions(&parts),
            runs: runs(&parts),
            workflows: workflows?,
        };
        Ok(Reading::Checked(CoordinatorCheckedOneOff::parse(&json::to_value(
            &checked,
        ))?))
    }

    /// [`one_off_shell`] of every agent `parts` prompt, by agent id.
    async fn shells(&self, agents: &AgentRegistry, parts: impl Iterator<Item = &OneOffPart>) -> Result<Shells> {
        let mut shells = Shells::new();
        for part in parts {
            let OneOffPart::Agent { agent, .. } = part else {
                continue;
            };
            let agent = agents.resolve(agent)?.agent;
            if !shells.contains_key(&agent.id) {
                let shell = one_off_shell(&agent, &self.source.permission_files).await?;
                shells.insert(agent.id.clone(), shell);
            }
        }
        Ok(shells)
    }
}

/// The last check before a start's first write refused it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OneOffStartRefused {
    pub code: &'static str,
    pub message: &'static str,
}

impl fmt::Display for OneOffStartRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for OneOffStartRefused {}

impl OneOffStartRefused {
    pub fn error(code: &'static str, message: &'static str) -> OrreryError {
        OrreryError::foreign(OneOffStartRefused { code, message })
    }
}

/// How an approved start came out, for the agent's next turn; `None` for what every action is told alike.
pub fn one_off_notice(action: &CoordinatorAction) -> Option<String> {
    if action.tool != RUN_ONE_OFF_WORKFLOW_TOOL {
        return None;
    }
    match action.outcome {
        Some(CoordinatorActionOutcome::Ok) => Some(format!(
            "approved and started as the person: run {}. The graph was not saved as a workflow.",
            action.receipt.as_deref().unwrap_or("(not named)")
        )),
        Some(CoordinatorActionOutcome::Unknown) => Some(
            "approved, but Orrery could not confirm whether the run started. It was not repeated; look for it with list_runs before you propose it again.".to_owned(),
        ),
        _ if action.code.as_deref() == Some("ONE_OFF_CHANGED") => Some(
            "approved, but not started: the configuration, an agent's rules, a template or a published workflow changed since the card was made. Check the graph and propose it again.".to_owned(),
        ),
        _ => None,
    }
}
