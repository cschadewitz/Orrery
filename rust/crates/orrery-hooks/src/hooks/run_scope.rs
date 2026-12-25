//! Hooks (#1950, experimental flag `hooks`): what a run's hooks are, and the context its envelopes
//! carry, for the dispatcher and the gates `orrery serve` wires.
//!
//! A run's hooks are those of the configuration generation it was **admitted** under and of its
//! pinned workflow definition (`run_hooks`), so a hook added to the configuration while it runs is
//! not asked about it, and one removed from it still is. Two sources, in this order:
//!
//! - the run as this process drives it, or is admitting it (`Orchestrator::hook_run`): its definition,
//!   its generation and its own secret redaction;
//! - otherwise its records: `run.created` names the workflow and version (the pinned definition is
//!   read back, checked against its digest), the admitted generation (`provenance.configGeneration`,
//!   restored from the execution store) and whether it stored protected inputs, whose secrets are
//!   redacted as the run's context redacts them.
//!
//! Anything that cannot be read (no generation recorded, a missing input record, a definition that
//! changed, a damaged log) is `None`: the callers count every hook at such an event as failed and
//! never guess a scope. Nothing here is cached: a finished run's scope is read again each time.

use std::rc::Rc;

use orrery_base::Result;
use orrery_core::hooks::{DeclaredHook, run_hooks};
use orrery_model::{OrreryConfig, OrreryEvent, OrreryEventPayload, RunCreated, WorkflowDefinition};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::orchestrator::{HookAdmittingRun, Orchestrator};
use orrery_store::{EventRange, redact_execution_value};

use super::envelope::{HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeStep};

/// A run's hooks and what an envelope about it needs.
#[derive(Clone)]
pub struct HookRunScope {
    /// `run_hooks` of the run's admitted generation and pinned workflow.
    pub hooks: Vec<DeclaredHook>,
    /// The generation the run was admitted under.
    pub generation: Rc<GenerationMaterial>,
    pub run: HookEnvelopeRun,
    pub redaction: HookEnvelopeRedaction,
}

impl HookRunScope {
    /// The configuration the run was admitted under: its `hooks.http.allowedUrls`, limits and roots.
    pub fn config(&self) -> &OrreryConfig {
        &self.generation.snapshot.config
    }
}

/// How far a parent chain is followed to its root; deeper is refused (no scope).
const MAX_DEPTH: usize = 64;

pub struct HookRunScopes {
    orchestrator: Rc<dyn Orchestrator>,
    /// Restores a recorded generation, as recovery does.
    generations: Rc<dyn Generations>,
}

impl HookRunScopes {
    pub fn new(orchestrator: Rc<dyn Orchestrator>, generations: Rc<dyn Generations>) -> Self {
        HookRunScopes {
            orchestrator,
            generations,
        }
    }

    /// The run's scope, or `None` when it cannot be found (every caller fails closed).
    pub async fn run(&self, run_id: &str) -> Option<HookRunScope> {
        match self.orchestrator.hook_run(run_id) {
            Some(live) => self.live_scope(run_id, live).await,
            None => self.recorded_scope(run_id).await,
        }
        .ok()
        .flatten()
    }

    /// The step's context in `run_id`, or `None` when the log does not name it.
    pub async fn step(&self, run_id: &str, step_run_id: &str) -> Option<HookEnvelopeStep> {
        let log = self.orchestrator.stores().events.read(run_id).await.ok()?;
        step_of(&log, step_run_id)
    }

    async fn live_scope(&self, run_id: &str, live: HookAdmittingRun) -> Result<Option<HookRunScope>> {
        let Some(generation) = live.generation else {
            return Ok(None);
        };
        let Some(root) = self.root_of(run_id, live.parent_run_id).await? else {
            return Ok(None);
        };
        let redaction = live.redact_secrets.into();
        Ok(Some(scope(run_id, root, &live.definition, generation, redaction)))
    }

    async fn recorded_scope(&self, run_id: &str) -> Result<Option<HookRunScope>> {
        let Some(first) = self.created(run_id).await? else {
            return Ok(None);
        };
        let Some(provenance) = &first.provenance else {
            return Ok(None);
        };
        let stores = self.orchestrator.stores();
        let (definition, generation, inputs) = tokio::try_join!(
            self.orchestrator
                .definition_for(&first.workflow_id, &first.workflow_version, first.workflow_stored),
            self.generations.restore(&provenance.config_generation),
            stores.execution.get_inputs(run_id),
        )?;
        // A run that stored protected inputs must have them back, or nothing could be redacted.
        if first.execution_inputs_stored && inputs.is_none() {
            return Ok(None);
        }
        let Some(root) = self.root_of(run_id, first.parent_run_id).await? else {
            return Ok(None);
        };
        let secrets = inputs.map(|inputs| inputs.secrets).unwrap_or_default();
        let redaction = HookEnvelopeRedaction::new(move |value| {
            if secrets.is_empty() {
                value
            } else {
                redact_execution_value(&value, &secrets, true)
            }
        });
        Ok(Some(scope(run_id, root, &definition, generation, redaction)))
    }

    async fn created(&self, run_id: &str) -> Result<Option<RunCreated>> {
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let events = self.orchestrator.stores().events.read_range(run_id, first).await?;
        Ok(match events.into_iter().next().map(|event| event.payload) {
            Some(OrreryEventPayload::RunCreated(created)) => Some(created),
            _ => None,
        })
    }

    /// The root of the chain `run_id` is in, or `None` when a link cannot be read.
    async fn root_of(&self, run_id: &str, parent: Option<String>) -> Result<Option<String>> {
        let Some(mut at) = parent else {
            return Ok(Some(run_id.to_owned()));
        };
        for _ in 0..MAX_DEPTH {
            let parent = match self.orchestrator.hook_run(&at) {
                Some(live) => live.parent_run_id,
                None => match self.created(&at).await? {
                    Some(first) => first.parent_run_id,
                    None => return Ok(None),
                },
            };
            match parent {
                Some(parent) => at = parent,
                None => return Ok(Some(at)),
            }
        }
        Ok(None)
    }
}

fn scope(
    run_id: &str,
    root_run_id: String,
    definition: &WorkflowDefinition,
    generation: Rc<GenerationMaterial>,
    redaction: HookEnvelopeRedaction,
) -> HookRunScope {
    HookRunScope {
        hooks: run_hooks(generation.snapshot.config.hooks.as_ref(), definition),
        generation,
        run: HookEnvelopeRun {
            id: run_id.to_owned(),
            root_run_id,
            workflow_id: definition.id.clone(),
            workflow_version: definition.version.clone(),
        },
        redaction,
    }
}

/// A step's context from its run's log: as it was scheduled, and the session that opened for it.
pub fn step_of(log: &[OrreryEvent], step_run_id: &str) -> Option<HookEnvelopeStep> {
    let mut step = None;
    let mut session = None;
    for event in log {
        match &event.payload {
            OrreryEventPayload::StepScheduled(scheduled) if scheduled.step_run_id == step_run_id => {
                step = Some(HookEnvelopeStep {
                    id: step_run_id.to_owned(),
                    node_id: scheduled.node_id.clone(),
                    node_type: scheduled.node_type.clone(),
                    attempt: scheduled.attempt,
                    agent_id: None,
                    host_id: None,
                });
            }
            OrreryEventPayload::AgentSessionOpened(opened) if opened.step_run_id == step_run_id => {
                session = Some((opened.agent_id.clone(), opened.host_id.clone()));
            }
            _ => {}
        }
    }
    let mut step = step?;
    if let Some((agent_id, host_id)) = session {
        step.agent_id = Some(agent_id);
        step.host_id = Some(host_id);
    }
    Some(step)
}
