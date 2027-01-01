//! What a step that forks an earlier step's session opens, and the roles it hands its agent.

use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_model::features::feature_enabled;
use orrery_model::{
    AgentNodeSubagents, AgentSelector, AgentSelectorId, AgentSelectorRole, AgentSessionOpenedContinuityMode,
    AgentTurnStarted, NodeDef, OrreryEvent, OrreryEventPayload, StepStatus,
};
use orrery_run::model::OpenSessionSubagent;
use orrery_run::orchestrator::{ForkPoint, StepFork, StepForkOpen, StepForkRecord};
use orrery_run::run_context::RunContext;
use orrery_run::workspace::ForkWorkspaceInput;

use super::{Orchestrator, given};

/// The session a fork would copy, and how far.
struct ForkSource<'a> {
    session_id: &'a str,
    agent_id: &'a str,
    step_run_id: &'a str,
    at: ForkPoint,
}

impl Orchestrator {
    /// A fork copies its source's transcript, so it may hold only what the fork step itself is
    /// entitled to (#1140 review). Every step whose turns ran on the source session up to the fork
    /// point is checked; the fork is refused when one had secret inputs of its own (`secretEnv`),
    /// other MCP servers or skills than the fork step gets, or a protected (redacted) prompt.
    fn check_fork_authority(
        &self,
        rc: &RunContext,
        step_run_id: &str,
        node_id: &str,
        source: &ForkSource<'_>,
        events: &[OrreryEvent],
    ) -> Result<()> {
        let hold = |why: &str, source_step_run_id: &str| {
            let message =
                format!("step {node_id} cannot fork that session: its history {why}, which this step is not given");
            let details = json!({ "stepRunId": step_run_id, "sourceStepRunId": source_step_run_id });
            Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
        };
        let turns: Vec<&AgentTurnStarted> = events
            .iter()
            .filter_map(|event| match &event.payload {
                OrreryEventPayload::AgentTurnStarted(turn) if turn.session_id == source.session_id => Some(turn),
                _ => None,
            })
            .collect();
        let of_source = |turn: &&AgentTurnStarted| turn.step_run_id == source.step_run_id;
        let end = match source.at {
            ForkPoint::Start => turns.iter().position(of_source),
            ForkPoint::End => turns.iter().rposition(of_source).map(|last| last + 1),
        };
        // The caller found the session by the source step's turns, so one is always there.
        let copied = &turns[..end.unwrap_or(turns.len())];
        let overrides = rc.state.borrow().run.overrides.clone();
        let registry = self.step_registry(rc).with_overrides(overrides.as_ref());
        let selector = AgentSelector::Id(AgentSelectorId {
            id: source.agent_id.to_owned(),
        });
        let agent = registry.resolve(&selector)?.agent;
        let own = self.step_capabilities(rc, node_id, &agent)?.key;
        let earlier: IndexSet<&str> = copied.iter().map(|turn| turn.step_run_id.as_str()).collect();
        for id in earlier {
            let earlier = rc.state.borrow().steps.get(id).map(|step| step.node_id.clone());
            let Some(earlier) = earlier else {
                return hold("comes from a step this run does not hold", id);
            };
            if let Some(NodeDef::Agent(node)) = rc.definition.nodes.get(&earlier)
                && node.secret_env.as_ref().is_some_and(|env| !env.is_empty())
            {
                let why = format!("includes step '{earlier}', which had secret inputs of its own");
                return hold(&why, id);
            }
            if self.step_capabilities(rc, &earlier, &agent)?.key != own {
                let why = format!("includes step '{earlier}', which had other MCP servers or skills");
                return hold(&why, id);
            }
        }
        if copied.iter().any(|turn| turn.prompt_preview == "[REDACTED]") {
            return hold("includes a protected prompt", source.step_run_id);
        }
        Ok(())
    }

    /// What a step that forks an earlier step's session (#1140) opens: the source step's session
    /// (from the run's log), the point to branch at, and a checkout of its own from the run's
    /// workspace provider. Refused before anything starts when the source step never completed, its
    /// session cannot be forked, the history it would copy holds anything the fork step is not
    /// entitled to, or the provider gives a fork no checkout of its own. Incubating (`session-fork`).
    pub(super) async fn forked(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
        from: &str,
        at: ForkPoint,
    ) -> Result<StepFork> {
        let node_id = rc.state.borrow().steps[step_run_id].node_id.clone();
        let refuse = |code: ErrorCode, why: &str| {
            let message = format!("step {node_id} cannot fork the session of '{from}': {why}");
            OrreryError::new(code, message).with_details(json!({ "stepRunId": step_run_id, "from": from }))
        };
        // Dark until a fork is verified against the real Claude Code (#1140 review).
        if !feature_enabled("session-fork") {
            let why = "forking sessions is incubating (ORRERY_INCUBATING=session-fork)";
            return Err(refuse(ErrorCode::NotSupported, why));
        }
        let source_step = {
            let state = rc.state.borrow();
            let latest = state
                .step_order
                .iter()
                .rev()
                .filter_map(|id| state.steps.get(id))
                .find(|s| s.node_id == from && s.status == StepStatus::Completed && s.reused_from.is_none());
            latest.map(|step| step.id.clone())
        };
        let Some(source_step) = source_step else {
            return Err(refuse(ErrorCode::RunState, "that step has not completed in this run"));
        };
        let events = self.stores.events.read(&rc.id).await?;
        let started: Vec<&AgentTurnStarted> = events
            .iter()
            .filter_map(|event| match &event.payload {
                OrreryEventPayload::AgentTurnStarted(turn) if turn.step_run_id == source_step => Some(turn),
                _ => None,
            })
            .collect();
        // One session per step: a step whose turns ran on more than one cannot name one to fork.
        let first = started
            .first()
            .filter(|first| !first.session_id.is_empty() && started.iter().all(|e| e.session_id == first.session_id));
        let Some(first) = first else {
            let why = "that step's turns did not run on one agent session";
            return Err(refuse(ErrorCode::RunState, why));
        };
        let session_id = &first.session_id;
        let opened = events.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::AgentSessionOpened(opened) if opened.session_id == *session_id => Some(opened),
            _ => None,
        });
        let Some((opened, acp_session_id)) = opened.and_then(|o| Some((o, given(&o.acp_session_id)?))) else {
            return Err(refuse(ErrorCode::NotSupported, "its agent's sessions cannot be forked"));
        };
        // `None`: the source step began with no history.
        let point = match at {
            ForkPoint::Start => match &first.fork_point {
                Some(point) => point.clone(),
                None => {
                    let why = "its session did not report where its first turn began";
                    return Err(refuse(ErrorCode::NotSupported, why));
                }
            },
            ForkPoint::End => {
                let last = events.iter().rev().find_map(|event| match &event.payload {
                    OrreryEventPayload::AgentTurnCompleted(turn) if turn.step_run_id == source_step => Some(turn),
                    _ => None,
                });
                match last.and_then(|turn| turn.fork_point.clone()) {
                    Some(point) => Some(point),
                    None => {
                        let why = "its session did not report where its last turn ended";
                        return Err(refuse(ErrorCode::RunState, why));
                    }
                }
            }
        };
        let empty = point.is_none();
        if !empty {
            // A source that was itself forked or loaded an earlier conversation carries turns this run
            // log does not stamp with its id, so its whole history cannot be checked: held (#1140).
            let continued = opened.continuity.as_ref();
            let inherited = opened.fork.as_ref().is_some_and(|fork| !fork.empty)
                || continued.is_some_and(|continued| continued.mode != AgentSessionOpenedContinuityMode::Fresh);
            if inherited {
                let message = format!(
                    "step {node_id} cannot fork that session: it holds history inherited from another session, which cannot be checked for what this step may see"
                );
                let details = json!({ "stepRunId": step_run_id, "sourceStepRunId": source_step });
                return Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details));
            }
            let source = ForkSource {
                session_id,
                agent_id: &opened.agent_id,
                step_run_id: &source_step,
                at,
            };
            self.check_fork_authority(rc, step_run_id, &node_id, &source, &events)?;
        }
        let generation = rc.generation.borrow().clone();
        let provider = self.provider_for(generation.as_ref())?;
        let input = ForkWorkspaceInput {
            base: rc.workspace(),
            run_id: rc.id.clone(),
            step_run_id: step_run_id.to_owned(),
        };
        let Some(workspace) = provider.fork_workspace(input).await else {
            let why = format!(
                "the '{}' workspace gives a fork no checkout of its own",
                provider.name()
            );
            return Err(refuse(ErrorCode::NotSupported, &why));
        };
        let workspace = workspace?;
        if workspace.cwd == opened.cwd || workspace.cwd == rc.workspace().cwd {
            let why = "the workspace provider gave the fork the source's own checkout";
            return Err(refuse(ErrorCode::RunState, why));
        }
        let branch = given(&point).map(str::to_owned);
        Ok(StepFork {
            workspace,
            agent_id: opened.agent_id.clone(),
            host_id: opened.host_id.clone(),
            // A source step that began with no history: the fork starts fresh, in its own checkout.
            open: (!empty).then(|| StepForkOpen {
                session_id: acp_session_id.to_owned(),
                at: branch.clone(),
                source_cwd: opened.cwd.clone(),
                // The engine opens no session with directories beyond its workspace.
                source_additional_directories: Vec::new(),
            }),
            record: StepForkRecord {
                from_step_run_id: source_step.clone(),
                from_session_id: session_id.clone(),
                at: branch,
                point: at,
                empty,
            },
        })
    }

    /// The roles a step hands its agent as subagents (#1141), each with the rules of the agent that
    /// fills it in this run (its overrides included). A role no agent fills refuses the step.
    pub(super) fn resolved_subagents(
        &self,
        rc: &RunContext,
        step_run_id: &str,
        roles: &[AgentNodeSubagents],
    ) -> Result<Vec<OpenSessionSubagent>> {
        let node_id = rc.state.borrow().steps[step_run_id].node_id.clone();
        // Dark until role subagents are verified against the real Claude Code (#1141).
        if !feature_enabled("role-subagents") {
            let message = format!(
                "step {node_id} gives its agent roles as subagents, which is incubating (ORRERY_INCUBATING=role-subagents)"
            );
            let details = json!({ "stepRunId": step_run_id });
            return Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details));
        }
        let overrides = rc.state.borrow().run.overrides.clone();
        let registry = self.step_registry(rc).with_overrides(overrides.as_ref());
        let subagent = |def: &AgentNodeSubagents| {
            let selector = AgentSelector::Role(AgentSelectorRole { role: def.role.clone() });
            let Ok(filled) = registry.resolve(&selector) else {
                let message = format!(
                    "step {node_id} gives role '{}' as a subagent, but no agent fills that role",
                    def.role
                );
                let details = json!({ "stepRunId": step_run_id, "role": def.role });
                return Err(OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(details));
            };
            Ok(OpenSessionSubagent {
                role: def.role.clone(),
                agent_id: filled.agent.id.clone(),
                permissions: filled.agent.permissions.clone(),
                description: def.description.clone(),
                prompt: def.prompt.clone(),
                tools: def.tools.clone(),
                model: given(&def.model).map(str::to_owned),
                background: def.background.filter(|background| *background),
            })
        };
        roles.iter().map(subagent).collect()
    }
}
