//! Agent step executor - the heart of the hand-off, from
//! packages/engine/src/executors/agent-step.ts.
//!
//!  1. resolve input artifacts and render the prompt template
//!  2. open (or reuse) an ACP session on the agent's host
//!  3. send the prompt; stream updates into the event log
//!  4. when the turn ends, read the promised artifacts from the host's file
//!     system, validate their front matter, and record them
//!  5. if something is missing, send a follow-up prompt (bounded)

mod command;
mod deliverables;
mod live;
mod recorder;
mod review;
mod turn;

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, JsonObject, Result, json};
use orrery_contracts::agents::OpenSessionSubagent;
use orrery_model::{
    AgentNode, AgentNodeForkAt, AgentSelector, Artifact, ArtifactRef, ArtifactSpec, CompletionPolicy, NodeDef,
    RunState, StepOutput, StepResult, StepRun,
};
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::step::{NodeExecutor, StepContext, StepError, StepOutcome};

pub use command::{CommandReceipt, CommandStepSpec, ConfirmGrant, TrustedCommand, run_command_step};
pub use deliverables::{
    ArtifactWatcher, PlannedDeliverable, absolutize, plan_deliverables, validate_artifact, watch_for_artifacts,
};
pub use review::{code_review_target, run_review_turn};
pub use turn::run_agent_turn;

use super::wrong_node;
use crate::pending::evaluate_vars;

/// What one agent turn is asked to do.
#[derive(Clone)]
pub struct AgentTurnSpec {
    pub agent: AgentSelector,
    pub template: Option<String>,
    pub prompt: Option<String>,
    pub inputs: Vec<ArtifactRef>,
    pub produces: Vec<ArtifactSpec>,
    pub completion: CompletionPolicy,
    /// Already-evaluated template vars: callers resolve "="-prefixed expressions with
    /// `evaluate_vars` first.
    pub vars: JsonObject,
    /// The earlier session this step's session branches, and its own checkout (#1140), where the
    /// deliverables are planned and read too.
    pub fork: Option<StepFork>,
    /// A typed result (#1172): the final answer must match this schema and is recorded as an
    /// artifact.
    pub output: Option<StepOutput>,
    /// Orrery roles the step's agent may hand work to as its subagents (#1141).
    pub subagents: Vec<OpenSessionSubagent>,
}

#[derive(Clone, Debug)]
pub enum AgentTurnOutcome {
    Completed {
        artifacts: Vec<Artifact>,
        stop_reason: String,
    },
    Failed {
        error: StepError,
        /// False: the step is not tried again whatever its retry budget (a refused typed turn,
        /// #1137, or a person stopping it at a usage hold, #1179).
        retryable: bool,
    },
}

impl AgentTurnOutcome {
    /// A failure the step's retry budget may repeat.
    fn failed(error: StepError) -> Self {
        AgentTurnOutcome::Failed { error, retryable: true }
    }

    /// A failure that is not tried again.
    fn refused(error: StepError) -> Self {
        AgentTurnOutcome::Failed {
            error,
            retryable: false,
        }
    }
}

fn step_outcome(turn: AgentTurnOutcome) -> StepOutcome {
    match turn {
        AgentTurnOutcome::Completed { artifacts, stop_reason } => StepOutcome::completed(StepResult {
            artifact_ids: artifacts.into_iter().map(|artifact| artifact.id).collect(),
            data: [("stopReason".to_owned(), json!(stop_reason))].into_iter().collect(),
            ..StepResult::default()
        }),
        AgentTurnOutcome::Failed { error, retryable } => StepOutcome::Failed {
            error,
            retryable,
            effect: None,
        },
    }
}

pub struct AgentExecutor;

#[async_trait(?Send)]
impl NodeExecutor for AgentExecutor {
    fn node_type(&self) -> &'static str {
        "agent"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        match &*ctx.node().clone() {
            NodeDef::Agent(node) => run_agent_node(&ctx, node).await,
            node => Err(wrong_node(node, "agent")),
        }
    }
}

async fn run_agent_node(ctx: &Rc<dyn StepContext>, node: &AgentNode) -> Result<StepOutcome> {
    if let Some(command) = &node.command {
        let spec = CommandStepSpec::new(node.agent.clone(), command.clone(), node.completion.clone());
        let mut ran = run_command_step(ctx, spec).await?;
        // A command that ran may have changed the workspace, so a failed command step is not run
        // again.
        if let AgentTurnOutcome::Failed { retryable, .. } = &mut ran {
            *retryable = false;
        }
        return Ok(step_outcome(ran));
    }
    if let Some(review) = &node.review {
        let mut reviewed = run_review_turn(ctx, &node.agent, review, &node.completion).await?;
        if let AgentTurnOutcome::Failed { error, retryable } = &mut reviewed {
            *retryable = *retryable && error.code != ErrorCode::NotSupported;
        }
        return Ok(step_outcome(reviewed));
    }
    let unsupported = |what: &str| {
        let message = format!("step {} cannot {what} here", ctx.node_id());
        StepOutcome::failed(ErrorCode::NotSupported, message).with_details(json!({}))
    };
    // A fork (#1140) works in its own checkout: its deliverables are planned and read there too.
    let fork = match &node.fork {
        None => None,
        Some(fork) => {
            let at = match fork.at {
                AgentNodeForkAt::Start => ForkPoint::Start,
                AgentNodeForkAt::End => ForkPoint::End,
            };
            match ctx.prepare_fork(&fork.from, at).await {
                Some(prepared) => Some(prepared?),
                None => return Ok(unsupported("fork a session")),
            }
        }
    };
    let subagents = match node.subagents.as_deref().filter(|roles| !roles.is_empty()) {
        None => Vec::new(),
        Some(roles) => match ctx.resolve_subagents(roles) {
            Some(resolved) => resolved?,
            None => return Ok(unsupported("give its agent subagents")),
        },
    };
    let spec = AgentTurnSpec {
        agent: node.agent.clone(),
        template: node.template.clone(),
        prompt: node.prompt.clone(),
        inputs: node.inputs.clone(),
        produces: node.produces.clone(),
        completion: node.completion.clone(),
        vars: evaluate_vars(&node.vars, async |expression| ctx.evaluate(expression, None).await).await?,
        fork,
        output: node.output.clone(),
        subagents,
    };
    Ok(step_outcome(run_agent_turn(ctx, &spec).await?))
}

/// The step run of this visit's first attempt: what names one logical delegation (#883) across
/// the step's retries. A visit's attempts are the earlier step runs of the same node with
/// descending attempt numbers; steps of other nodes (parallel branches) may sit between them.
/// A later visit through a back-edge starts again at attempt 1 and so names a new delegation.
pub fn first_attempt_of(state: &RunState, step: &StepRun) -> String {
    let mut first = &step.id;
    let mut wanted = step.attempt - 1;
    let order = &state.step_order;
    let at = order.iter().position(|id| *id == step.id).unwrap_or(0);
    for id in order[..at].iter().rev() {
        if wanted < 1 {
            break;
        }
        let Some(earlier) = state.steps.get(id).filter(|earlier| earlier.node_id == step.node_id) else {
            continue;
        };
        if earlier.attempt != wanted {
            break;
        }
        first = id;
        wanted -= 1;
    }
    first.clone()
}
