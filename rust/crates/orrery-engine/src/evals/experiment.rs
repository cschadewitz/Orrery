//! Creating an experiment and running it (#2471, incubating flag `evals`; docs/adr/0017-evals.md).
//!
//! [`prepare_experiment`] checks everything that can be checked for free and pins what the trials run:
//! the configuration, each variant's workflow revision and the commit each case starts from. It writes
//! nothing, and says which agents its judges are, for a person to see before they agree.
//! [`create_experiment`] records exactly that, and starts nothing. [`run_eval_experiment`] takes an
//! experiment as far as it goes from what its journal holds, so the same call starts it and continues
//! it after a restart. One process at a time runs an experiment, under a lease.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::capabilities::agent_instructions;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches};
use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Result, finish, json};
use orrery_core::evals::{
    EvalEventInput, EvalJudgeAsk, EvalJudgeBeforeSend, EvalPatternProgram, EvalValidationContext, eval_prompt_workflow,
    eval_suite_revision, plan_eval_trials, validate_eval_suite,
};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_model::evals::ExperimentState;
use orrery_model::workflow::ValidationIssue;
use orrery_model::{
    AgentSelector, DAEMON_AGENT_TYPE, EvalEvent, EvalGrader, EvalPins, EvalPinsCommits, EvalPinsWorkflows, EvalSuite,
    EvalSuiteWorkspace, EvalTarget, EvalVariant, MutationActor, WorkflowDefinition,
};
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::{
    ExperimentAppend, ExperimentJournal, KeepLeaseOptions, Lease, LeaseRequest, LeaseStore, keep_lease, owns_lease,
    with_ownership,
};

use super::grading::{EvalGradingOptions, eval_grading};
use super::runner::{ExperimentRunnerOptions, GradeTrial, TrialJournal, TrialSignals, regrade_trial, run_experiment};
use super::trial_runs::{EvalTrialRuns, OnTrialRun};
use crate::orchestrator::Orchestrator;

/// Writes a workflow from the configuration in use.
pub type WriteWorkflow<'a> = Box<dyn FnOnce(&Rc<GenerationMaterial>) -> Result<WorkflowDefinition> + 'a>;

/// Where a trial's configuration and launches come from: the daemon's [`ConfigurationGenerations`].
#[async_trait(?Send)]
pub trait EvalGenerations: Generations + Launches {
    async fn capture_unlisted(
        &self,
        write: WriteWorkflow<'_>,
    ) -> Result<(Arc<WorkflowDefinition>, Rc<dyn CapturedLaunch>)>;
}

#[async_trait(?Send)]
impl EvalGenerations for ConfigurationGenerations {
    async fn capture_unlisted(
        &self,
        write: WriteWorkflow<'_>,
    ) -> Result<(Arc<WorkflowDefinition>, Rc<dyn CapturedLaunch>)> {
        ConfigurationGenerations::capture_unlisted(self, write).await
    }
}

/// Asks a judge's agent, from the experiment's own configuration.
pub type EvalJudges = Rc<dyn Fn(Rc<GenerationMaterial>) -> EvalJudgeAsk>;

#[derive(Clone)]
pub struct EvalEngine {
    pub orchestrator: Rc<Orchestrator>,
    pub generations: Rc<dyn EvalGenerations>,
    pub journal: Rc<dyn ExperimentJournal>,
    pub judge: EvalJudges,
    /// The program that tries the patterns of `text` graders: the daemon itself.
    pub patterns: Option<EvalPatternProgram>,
    /// Called with each trial's run once it exists and before any of it executes, for the host to
    /// record who owns it, as it does for a run it admits itself. Called again when a trial is
    /// continued. If it fails, the run is cancelled, and the trial is `not-run` when none of it had
    /// executed: it may be tried once more. To have that wait, abort `stop` before failing.
    pub on_trial_run: Option<OnTrialRun>,
}

fn refuse(message: &str, issues: Vec<ValidationIssue>) -> OrreryError {
    OrreryError::new(ErrorCode::EvalInvalid, message).with_details(json!({ "issues": issues }))
}

/// Who a judge grader asks, by the pinned configuration, and which artifacts it is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedJudge {
    pub grader_id: String,
    /// The case whose own grader it is; absent for one of the suite's.
    pub case_id: Option<String>,
    pub agent_id: String,
    /// The model the agent is configured with. Absent: the agent chooses.
    pub model: Option<String>,
    pub artifacts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedExperiment {
    pub suite: EvalSuite,
    /// The person starting it. Every trial is their run.
    pub actor: MutationActor,
    pub pins: EvalPins,
    /// Each judge there is. It is also sent its rubric and the case's description, inputs and expected
    /// result. A person must have seen this list before the experiment is created: their start is what
    /// allows the sending.
    pub judges: Vec<PreparedJudge>,
    /// For a suite that tests a prompt template: the one-step workflow its trials run (#2472), not yet
    /// recorded.
    pub prompt_workflow: Option<Arc<WorkflowDefinition>>,
}

/// Check `suite` against the configuration in use and pin it. Nothing is written.
pub async fn prepare_experiment(
    engine: &EvalEngine,
    suite: EvalSuite,
    actor: MutationActor,
) -> Result<PreparedExperiment> {
    // The first launch settles the configuration, and the others are held to it.
    let mut config_generation: Option<String> = None;
    let mut workflows = IndexMap::new();
    let mut launches: Vec<Rc<dyn CapturedLaunch>> = Vec::new();
    let mut prompt_workflow = None;
    let mut pin = |variant: &EvalVariant, launch: Rc<dyn CapturedLaunch>| {
        let workflow = launch.workflow();
        let pinned = EvalPinsWorkflows {
            id: workflow.id.clone(),
            version: workflow.version.clone(),
            revision: workflow.revision.clone(),
        };
        workflows.insert(variant.id.clone(), pinned);
        launches.push(launch);
    };
    match &suite.target {
        EvalTarget::Template(target) => {
            // Its variants are overrides only, so one definition is every trial's.
            let write = |material: &Rc<GenerationMaterial>| eval_prompt_workflow(target, &suite, &material.templates);
            let (definition, launch) = engine.generations.capture_unlisted(Box::new(write)).await?;
            prompt_workflow = Some(definition);
            config_generation = Some(launch.generation_id().to_owned());
            for variant in &suite.variants {
                pin(variant, launch.clone());
            }
        }
        EvalTarget::Workflow(target) => {
            for variant in &suite.variants {
                let (id, version) = match &variant.workflow {
                    Some(own) => (&own.id, &own.version),
                    None => (&target.workflow, &target.version),
                };
                let launch = engine.generations.capture_launch(LaunchSelection {
                    workflow_version: version.clone(),
                    expected_config_generation: config_generation.clone(),
                    ..LaunchSelection::workflow(id)
                });
                let launch = launch.await?;
                config_generation.get_or_insert_with(|| launch.generation_id().to_owned());
                pin(variant, launch);
            }
        }
    }
    let mut pins = EvalPins::new(eval_suite_revision(&suite), workflows);
    let material = engine
        .generations
        .restore(config_generation.as_deref().unwrap_or_default())
        .await?;
    pins.config_generation = config_generation;

    let definitions = Definitions::read(engine, &material, &pins).await?;
    let mut errors = check_suite(&suite, &material, &definitions)?;
    // Such a step is refused while a trial runs (#2465). Said here, it costs nobody a trial.
    for (i, variant) in suite.variants.iter().enumerate() {
        let pinned = pins.workflows.get(&variant.id);
        let kept = || pinned.and_then(|pinned| definitions.get(&pinned.id, Some(&pinned.version)));
        let definition = prompt_workflow.as_ref().or_else(kept);
        let agents = material.agents.with_overrides(variant.overrides.as_ref());
        for step in definition.map(AsRef::as_ref).into_iter().flat_map(agent_instructions) {
            if agents
                .resolve(step.agent)
                .is_ok_and(|found| found.agent.r#type == DAEMON_AGENT_TYPE)
            {
                let step = step.node_id;
                let message = format!("step \"{step}\" runs on another Orrery daemon, which a trial cannot use");
                errors.push(ValidationIssue::new(format!("variants.{i}"), message));
            }
        }
    }
    if !errors.is_empty() {
        return Err(refuse(&format!("suite \"{}\" cannot run", suite.id), errors));
    }

    if suite.workspace == EvalSuiteWorkspace::Isolated {
        pins.commits = Some(EvalPinsCommits {
            base: Some(isolated_base(&engine.orchestrator, &material).await?),
            cases: IndexMap::new(),
        });
    }
    check_starts(&suite, &actor, &launches, &mut pins).await?;
    let mut judges = judges_in(&suite.graders, None, &material)?;
    for case in &suite.cases {
        judges.extend(judges_in(&case.graders, Some(&case.id), &material)?);
    }
    Ok(PreparedExperiment {
        suite,
        actor,
        pins,
        judges,
        prompt_workflow,
    })
}

/// The definitions a launch would run: the configuration's own, and stored versions that are pinned.
struct Definitions<'a> {
    material: &'a GenerationMaterial,
    stored: IndexMap<(String, String), Arc<WorkflowDefinition>>,
}

impl<'a> Definitions<'a> {
    async fn read(engine: &EvalEngine, material: &'a GenerationMaterial, pins: &EvalPins) -> Result<Self> {
        let mut stored = IndexMap::new();
        for EvalPinsWorkflows { id, version, .. } in pins.workflows.values() {
            if let Some(found) = engine.orchestrator.stores().workflows.get(id, version).await? {
                stored.insert((id.clone(), version.clone()), Arc::new(found));
            }
        }
        Ok(Definitions { material, stored })
    }

    fn get(&self, id: &str, version: Option<&str>) -> Option<&Arc<WorkflowDefinition>> {
        let live = self.material.workflows.get(id).ok();
        match version {
            None => live,
            Some(version) => live
                .filter(|live| live.version == version)
                .or_else(|| self.stored.get(&(id.to_owned(), version.to_owned()))),
        }
    }
}

fn check_suite(
    suite: &EvalSuite,
    material: &GenerationMaterial,
    definitions: &Definitions,
) -> Result<Vec<ValidationIssue>> {
    let context = EvalValidationContext {
        workflow: Some(Rc::new(|id: &str, version: Option<&str>| {
            definitions.get(id, version).cloned()
        })),
        templates: Some(&material.templates),
        has_agent: Some(Rc::new(|selector: &AgentSelector| {
            material.agents.can_resolve(selector)
        })),
        ..EvalValidationContext::default()
    };
    Ok(validate_eval_suite(suite, &context)?.errors)
}

/// Each case with each variant, as a launch checks it, and the object each case's ref names.
async fn check_starts(
    suite: &EvalSuite,
    actor: &MutationActor,
    launches: &[Rc<dyn CapturedLaunch>],
    pins: &mut EvalPins,
) -> Result<()> {
    for (i, case) in suite.cases.iter().enumerate() {
        for (variant, launch) in suite.variants.iter().zip(launches) {
            // The ref is the case's, so it is looked up once and every variant starts from one object.
            let looked = pins
                .commits
                .as_ref()
                .is_some_and(|commits| commits.cases.contains_key(&case.id));
            let checked = launch.validate_start_run(StartRunOptions {
                actor: Some(actor.clone()),
                vars: Some(case.vars.clone().into_iter().collect()),
                overrides: variant.overrides.clone(),
                git_ref: case.git_ref.clone().filter(|git_ref| !git_ref.is_empty() && !looked),
                ..Default::default()
            });
            match checked.await {
                Ok(checked) => {
                    if let (Some(object), Some(commits)) = (checked.git_ref_object, &mut pins.commits) {
                        commits.cases.insert(case.id.clone(), object);
                    }
                }
                Err(error) if !error.is_orrery() => return Err(error),
                Err(error) => {
                    let message = format!("case \"{}\" cannot start with \"{}\"", case.id, variant.id);
                    let issue = ValidationIssue::new(format!("cases.{i}"), error.message());
                    return Err(refuse(&message, vec![issue]));
                }
            }
        }
    }
    Ok(())
}

fn judges_in(
    graders: &[EvalGrader],
    case_id: Option<&str>,
    material: &GenerationMaterial,
) -> Result<Vec<PreparedJudge>> {
    let judges = graders.iter().filter_map(|grader| match grader {
        EvalGrader::Judge(judge) => Some(judge),
        _ => None,
    });
    let judges = judges.map(|judge| {
        let agent = material.agents.resolve(&judge.agent)?.agent;
        Ok(PreparedJudge {
            grader_id: judge.id.clone(),
            case_id: case_id.map(str::to_owned),
            agent_id: agent.id.clone(),
            model: agent.default_model.clone(),
            artifacts: judge.artifacts.clone(),
        })
    });
    judges.collect()
}

/// Record a prepared experiment, as the person who saw it agreed to it. Nothing runs yet. A caller
/// that may ask twice chooses the id: the same experiment under it is recorded once, and another is
/// refused.
pub async fn create_experiment(
    engine: &EvalEngine,
    prepared: PreparedExperiment,
    experiment_id: Option<String>,
) -> Result<ExperimentState> {
    let experiment_id = experiment_id.unwrap_or_else(|| new_id(IdPrefix::Experiment));
    // First, so an experiment never names a workflow that is nowhere. Alone it is inert.
    if let Some(workflow) = &prepared.prompt_workflow {
        engine.orchestrator.stores().workflows.put(workflow).await?;
    }
    let trials = plan_eval_trials(&prepared.suite);
    let created = EvalEventInput::ExperimentCreated {
        actor: Some(prepared.actor),
        suite: prepared.suite,
        pins: prepared.pins,
        trials,
    };
    Ok(engine.journal.append(&experiment_id, created).await?.state)
}

/// The commit trials start from, or why they cannot each have a checkout.
async fn isolated_base(orchestrator: &Orchestrator, material: &GenerationMaterial) -> Result<String> {
    let provider = match orchestrator.generation_workspace_provider.get() {
        Some(provider) => provider(material)?,
        None => orchestrator.workspace_provider.get(),
    };
    // Whichever part is missing, the remedy is the same.
    if let Some(Ok(base)) = provider.base_commit().await {
        return Ok(base);
    }
    let remedy = "needs a `git-worktree` workspace on this computer with `isolateRoots: true`, which works on \
                  Linux only; or say `workspace: shared` to run the trials one at a time in the workspace itself";
    let issue = ValidationIssue::new("workspace", remedy);
    Err(refuse(
        "its trials cannot each have a checkout of their own",
        vec![issue],
    ))
}

/// Record that somebody wants the experiment to stop. From then on no trial starts, whichever process
/// runs it and also after a restart. Its runner notices at its next record; one in this process is told
/// at once through [`TrialSignals::cancel`]. The experiment ends when [`run_eval_experiment`] has
/// stopped what was running, so an experiment nobody runs is ended by calling that.
pub async fn cancel_eval_experiment(
    journal: &Rc<dyn ExperimentJournal>,
    experiment_id: &str,
    actor: MutationActor,
) -> Result<ExperimentState> {
    let Opened {
        experiment, journal, ..
    } = open(journal, experiment_id, None).await?;
    if experiment.ended.is_some() || experiment.cancelling.is_some() {
        return Ok(experiment);
    }
    Ok(journal
        .append(EvalEventInput::ExperimentCancelling { actor })
        .await?
        .state)
}

/// Start or continue an experiment, until it ends or Orrery stops. `RUN_LEASED` when another process
/// runs it, or took it over meanwhile: from then on this one sends and records nothing.
///
/// `cancel` is aborted right after [`cancel_eval_experiment`], by the process that runs the experiment;
/// `stop` when Orrery stops, and then trials are left as they are, for the next call.
pub async fn run_eval_experiment(
    engine: &EvalEngine,
    experiment_id: &str,
    signals: TrialSignals,
) -> Result<ExperimentState> {
    let id = experiment_id.to_owned();
    owned(engine.clone(), id.clone(), async move |engine, tenure| {
        let opened = open(&engine.journal, &id, Some(&tenure)).await?;
        if opened.experiment.ended.is_some() {
            return Ok(opened.experiment);
        }
        let experiment = Rc::new(opened.experiment);
        let state = run_experiment(ExperimentRunnerOptions {
            journal: Rc::new(opened.journal),
            grade: grading(&engine, &experiment, &tenure).await?,
            runs: Rc::new(EvalTrialRuns {
                orchestrator: engine.orchestrator.clone(),
                launches: engine.generations.clone(),
                experiment,
                actor: opened.actor,
                on_trial_run: engine.on_trial_run.clone(),
            }),
            signals: tenure.signals(signals),
        });
        let state = state.await?;
        if state.ended.is_none() {
            tenure.check().await?;
        }
        Ok(state)
    })
    .await
}

/// Grade a finished trial again (its latest attempt), as a further round. Runs nothing but judges. One
/// that is cancelled keeps the grades there were, and one that is stopped records nothing. `RUN_LEASED`
/// as [`run_eval_experiment`] has it.
pub async fn regrade_eval_trial(
    engine: &EvalEngine,
    experiment_id: &str,
    trial_id: &str,
    signals: TrialSignals,
) -> Result<ExperimentState> {
    let (id, trial_id) = (experiment_id.to_owned(), trial_id.to_owned());
    owned(engine.clone(), id.clone(), async move |engine, tenure| {
        let Opened {
            experiment, journal, ..
        } = open(&engine.journal, &id, Some(&tenure)).await?;
        let grade = grading(&engine, &experiment, &tenure).await?;
        let state = regrade_trial(&journal, &trial_id, &grade, tenure.signals(signals)).await?;
        if state.seq == experiment.seq {
            tenure.check().await?;
        }
        Ok(state)
    })
    .await
}

struct Opened {
    experiment: ExperimentState,
    actor: MutationActor,
    journal: OwnJournal,
}

/// With `tenure`, its appends are refused once this process no longer runs the experiment.
async fn open(journal: &Rc<dyn ExperimentJournal>, experiment_id: &str, tenure: Option<&Rc<Tenure>>) -> Result<Opened> {
    let events = journal.read(experiment_id).await?;
    let experiment = journal.state(experiment_id).await?;
    let (Some(EvalEvent::ExperimentCreated(created)), Some(experiment)) = (events.into_iter().next(), experiment)
    else {
        return Err(missing(experiment_id));
    };
    let Some(actor) = created.actor else {
        let message = "the experiment does not say who started it";
        return Err(OrreryError::new(ErrorCode::RunState, message));
    };
    let journal = OwnJournal {
        journal: journal.clone(),
        experiment_id: experiment_id.to_owned(),
        tenure: tenure.cloned(),
    };
    Ok(Opened {
        experiment,
        actor,
        journal,
    })
}

fn missing(experiment_id: &str) -> OrreryError {
    let message = format!("there is no experiment {experiment_id}");
    OrreryError::new(ErrorCode::ExperimentInvalid, message).with_details(json!({ "reason": "missing" }))
}

struct OwnJournal {
    journal: Rc<dyn ExperimentJournal>,
    experiment_id: String,
    tenure: Option<Rc<Tenure>>,
}

#[async_trait(?Send)]
impl TrialJournal for OwnJournal {
    async fn state(&self) -> Result<ExperimentState> {
        let state = self.journal.state(&self.experiment_id).await?;
        state.ok_or_else(|| missing(&self.experiment_id))
    }

    async fn append(&self, event: EvalEventInput) -> Result<ExperimentAppend> {
        let write = async || self.journal.append(&self.experiment_id, event).await;
        match &self.tenure {
            Some(tenure) => tenure.write(write).await,
            None => write().await,
        }
    }
}

async fn grading(engine: &EvalEngine, experiment: &ExperimentState, tenure: &Rc<Tenure>) -> Result<GradeTrial> {
    let Some(id) = &experiment.pins.config_generation else {
        let message = "the experiment does not say which configuration it runs";
        return Err(OrreryError::new(ErrorCode::RunState, message));
    };
    let material = engine.generations.restore(id).await?;
    let tenure = tenure.clone();
    let before_send: EvalJudgeBeforeSend = Rc::new(move || {
        let tenure = tenure.clone();
        Box::pin(async move { tenure.check().await })
    });
    Ok(eval_grading(EvalGradingOptions {
        orchestrator: engine.orchestrator.clone(),
        suite: Rc::new(experiment.suite.clone()),
        // Every variant meets the same judge, so its role is the configuration's, never a variant's.
        ask: (engine.judge)(material),
        before_send: Some(before_send),
        patterns: engine.patterns.clone(),
    }))
}

/// This process's hold on an experiment.
struct Tenure {
    leases: Rc<dyn LeaseStore>,
    lease: Lease,
    /// Aborted once the hold is known to be gone.
    lost: AbortController,
}

impl Tenure {
    /// Write while nobody can take the experiment over; `RUN_LEASED` when somebody has.
    async fn write<T>(&self, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        let written = with_ownership(&*self.leases, &self.lease, write).await;
        if let Err(error) = &written
            && error.is(ErrorCode::RunLeased)
        {
            // The other trials and judges stop now, not at the next heartbeat.
            self.lost.abort_default();
        }
        written
    }

    /// `RUN_LEASED` when the hold is gone, which the store knows before `lost` does.
    async fn check(&self) -> Result<()> {
        self.write(async || Ok(())).await
    }

    /// Losing the hold stops the work as Orrery stopping does.
    fn signals(&self, TrialSignals { cancel, stop }: TrialSignals) -> TrialSignals {
        let lost = self.lost.signal();
        let stop = match stop {
            Some(stop) => AbortSignal::any([&stop, &lost]),
            None => lost,
        };
        TrialSignals {
            cancel,
            stop: Some(stop),
        }
    }
}

const EXPERIMENT_LEASE_MS: i64 = 60_000;

/// Run `work` as the only process running this experiment. It goes on when the caller goes away.
async fn owned<T: 'static>(
    engine: EvalEngine,
    experiment_id: String,
    work: impl AsyncFnOnce(EvalEngine, Rc<Tenure>) -> Result<T> + 'static,
) -> Result<T> {
    finish(async move {
        let leases = engine.orchestrator.stores().leases.clone();
        let holder = new_id(IdPrefix::Orchestrator);
        let request = LeaseRequest {
            resource: format!("experiment:{experiment_id}"),
            holder: holder.clone(),
            ttl_ms: Some(EXPERIMENT_LEASE_MS),
            note: Some("eval experiment".to_owned()),
        };
        let lease = leases.acquire(request).await?;
        if !owns_lease(&lease, &holder) {
            let (pid, host) = (lease.pid, &lease.host);
            let message = format!("experiment {experiment_id} is being run by pid {pid} on {host}");
            return Err(OrreryError::new(ErrorCode::RunLeased, message));
        }
        let lost = AbortController::new();
        let on_lost = Rc::new({
            let lost = lost.clone();
            move || lost.abort_default()
        });
        let options = KeepLeaseOptions {
            on_lost: Some(on_lost),
            ..Default::default()
        };
        let keeper = keep_lease(leases.clone(), lease.clone(), options);
        let done = work(engine, Rc::new(Tenure { leases, lease, lost })).await;
        keeper.release().await?;
        done
    })
    .await
}
