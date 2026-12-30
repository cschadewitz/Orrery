//! The real runs behind an experiment's trials (#2471): the runner's [`TrialRuns`], over the
//! orchestrator. A trial is started through the same captured launch as any other run, from the
//! configuration, the workflow revision and the commit the experiment pinned.
//!
//! A trial has nobody to ask. Its questions never reach a person, a phone or the live inbox: they go
//! to a port of its own, which answers only the workflow's own gates and human decisions, and only
//! with an answer the suite gives and the question offers. Anything else stops the trial as
//! `needs-person`: a tool permission, an agent's question, a usage hold, a gate the suite left out.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::ask_agent::agent_unavailable;
use orrery_admission::launch::{Launches, RecordedLaunch};
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, describe_error, json};
use orrery_core::evals::eval_answers_for;
use orrery_core::events::{RunUsageFold, USAGE_EVENT_TYPES, is_terminal, latest_step_for_node};
use orrery_js::date;
use orrery_model::evals::{Cost, ExperimentState};
use orrery_model::{
    EvalCase, EvalTrial, EvalTrialOutcome, EvalTrialPlan, EvalUsage, MutationActor, OrreryEventPayload, RunOutcome,
    RunState, RunStatus, StepRun, StepStatus,
};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery, human_input_cancelled};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::EventRange;
use orrery_sys::crypto::random_uuid;

use super::runner::{Driven, RunLeft, TrialEnd, TrialRuns, TrialSignals, TrialStop};
use crate::orchestrator::Orchestrator;

/// Told of a trial's run; see [`EvalEngine::on_trial_run`](super::experiment::EvalEngine::on_trial_run).
pub type OnTrialRun = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<()>>>;

/// The experiment as its journal has it. Only what was pinned at its creation is read.
#[derive(Clone)]
pub struct EvalTrialRuns {
    pub orchestrator: Rc<Orchestrator>,
    pub launches: Rc<dyn Launches>,
    pub experiment: Rc<ExperimentState>,
    /// The person who started the experiment: its trials are their runs.
    pub actor: MutationActor,
    pub on_trial_run: Option<OnTrialRun>,
}

const ATTACHING: Duration = Duration::from_millis(20);

/// One run while this process looks after it.
struct Attended {
    orchestrator: Rc<Orchestrator>,
    actor: MutationActor,
    run_id: String,
    /// Why the trial needs a person: the first thing that said so.
    needs: RefCell<Option<String>>,
    /// While this process has handed the run to its interpreter, and only then.
    driving: Cell<bool>,
}

impl Attended {
    /// Gives why the run could not be cancelled, or nothing.
    async fn cancel(self: Rc<Self>, why: &'static str) -> Option<OrreryError> {
        loop {
            let actor = Some(self.actor.clone());
            let cancelled = self
                .orchestrator
                .cancel(&self.run_id, Some(why.to_owned()), actor, None);
            let Err(error) = cancelled.await else { return None };
            // Between taking its lease and being live, a run handed over just now refuses. If another
            // process has the lease instead, the hand-over fails with that, which ends this too.
            if self.driving.get() && error.is(ErrorCode::RunLeased) {
                tokio::time::sleep(ATTACHING).await;
                continue;
            }
            let fields = json!({ "runId": self.run_id, "error": describe_error(&error) });
            let message = "an eval trial's run could not be cancelled";
            self.orchestrator.logger.warn(message, fields);
            return Some(error);
        }
    }

    /// Cancel, and leave it to itself.
    fn stop(self: &Rc<Self>, why: &'static str) {
        drop(Promise::start(self.clone().cancel(why)));
    }

    fn needs_person(self: &Rc<Self>, reason: String) {
        self.needs.borrow_mut().get_or_insert(reason);
        self.stop("the eval trial needs a person");
    }

    /// Cancelled or stopping while the run was made: nothing of it may execute.
    async fn begin(self: &Rc<Self>, signals: &TrialSignals) -> bool {
        if signals.cancel.aborted() {
            self.clone().cancel("the eval trial was stopped").await;
        }
        if signals.cancel.aborted() || signals.stopping() {
            return false;
        }
        self.driving.set(true);
        true
    }

    async fn attach(self: &Rc<Self>, existed: bool, signals: &TrialSignals) -> Result<RunState> {
        let run_id = &self.run_id;
        let state = self.orchestrator.get_state(run_id).await?;
        if is_terminal(&state) {
            return Ok(state);
        }
        if !self.begin(signals).await {
            return self.orchestrator.get_state(run_id).await;
        }
        if !existed || state.run.status == RunStatus::Created {
            return self.orchestrator.run(run_id).await;
        }
        let resumed = self.orchestrator.resume(run_id).await;
        let Err(error) = resumed.as_ref().map(drop) else {
            return resumed;
        };
        if !error.is(ErrorCode::EffectReviewRequired) {
            return resumed;
        }
        // Running the step again would measure a trial that did part of its work twice.
        let why = "the eval trial was interrupted in the middle of a step".to_owned();
        let actor = Some(self.actor.clone());
        self.orchestrator.cancel(run_id, Some(why), actor, None).await?;
        let message = "Orrery stopped in the middle of one of its steps";
        Err(OrreryError::new(ErrorCode::RunState, message)
            .with_details(json!({}))
            .with_cause(error.clone()))
    }
}

#[async_trait(?Send)]
impl TrialRuns for EvalTrialRuns {
    fn reserve(&self) -> String {
        format!("run_{}", random_uuid())
    }

    async fn find(&self, run_id: &str) -> Result<RunLeft> {
        let stores = self.orchestrator.stores();
        let first = EventRange {
            limit: Some(1),
            ..Default::default()
        };
        if !stores.events.read_range(run_id, first).await?.is_empty() {
            return Ok(RunLeft::Present);
        }
        // The private inputs are written first, and a checkout may have been made after them.
        let inputs = stores.execution.get_inputs(run_id).await?;
        Ok(if inputs.is_some() {
            RunLeft::Partial
        } else {
            RunLeft::Absent
        })
    }

    async fn drive(&self, trial: &EvalTrialPlan, run_id: &str, signals: TrialSignals) -> Result<Driven> {
        let engine = &self.orchestrator;
        let unknown = |reason: &str| Ok(TrialStop::Unknown(Some(reason.to_owned())).into());
        let run = Rc::new(Attended {
            orchestrator: engine.clone(),
            actor: self.actor.clone(),
            run_id: run_id.to_owned(),
            needs: RefCell::new(None),
            driving: Cell::new(false),
        });

        let found = self.find(run_id).await?;
        if found == RunLeft::Partial {
            return unknown("its start was cut off part way");
        }
        if found == RunLeft::Absent {
            if signals.cancel.aborted() {
                return unknown("it was stopped before it started");
            }
            if let Some(refused) = self.start(trial, run_id).await? {
                return Ok(refused.into());
            }
        }
        if let Some(told) = &self.on_trial_run {
            let executed = engine.get_state(run_id).await?.run.status != RunStatus::Created;
            if let Err(error) = told(run_id.to_owned()).await {
                let refused = run
                    .clone()
                    .cancel("the eval trial's run was refused before it went on")
                    .await;
                if let Some(refused) = refused {
                    return Ok(Driven::Held(refused));
                }
                if executed {
                    return Err(error);
                }
                return Ok(TrialStop::NotRun(Some(describe_error(&error).message)).into());
            }
        }

        let port: Rc<dyn HumanInputPort> = Rc::new(self.answers(trial, &run)?);
        engine.tree_human_input.borrow_mut().insert(run_id.to_owned(), port);
        let on_cancel = signals.cancel.on_abort({
            let run = run.clone();
            move |_| run.stop("the eval trial was stopped")
        });
        // The port and the listener stay for as long as the run is driven, a stop included.
        let settled = Promise::start({
            let (run, signals) = (run.clone(), signals.clone());
            async move {
                let state = run.attach(found == RunLeft::Present, &signals).await;
                run.driving.set(false);
                drop(on_cancel);
                run.orchestrator.tree_human_input.borrow_mut().remove(&run.run_id);
                state
            }
        });
        if let Some(stop) = &signals.stop
            && stop.race(settled.clone()).await.is_err()
        {
            return unknown("Orrery is stopping");
        }
        let mut state = match settled.await {
            Ok(state) => state,
            Err(error) if error.is(ErrorCode::RunLeased) => return Ok(Driven::Held(error)),
            Err(error) => return Err(error),
        };
        if !is_terminal(&state) {
            if signals.stopping() && !signals.cancel.aborted() {
                return unknown("Orrery is stopping");
            }
            // Parked: by something no port was asked about, or before a restart.
            let paused = "it paused, and nothing in the suite continues it";
            run.needs.borrow_mut().get_or_insert_with(|| paused.to_owned());
            let refused = run.clone().cancel("the eval trial needs a person").await;
            state = engine.get_state(run_id).await?;
            if !is_terminal(&state) {
                let still_going = || OrreryError::new(ErrorCode::RunState, format!("run {run_id} did not stop"));
                return Ok(Driven::Held(refused.unwrap_or_else(still_going)));
            }
        }
        let needs = run.needs.take();
        Ok(Driven::Ended(self.end(state, needs).await?))
    }
}

fn unsaid() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "the experiment does not say what this trial runs")
}

impl EvalTrialRuns {
    fn case(&self, trial: &EvalTrialPlan) -> Result<&EvalCase> {
        let cases = &self.experiment.suite.cases;
        cases.iter().find(|case| case.id == trial.case_id).ok_or_else(unsaid)
    }

    /// Create the run. Gives how the trial ended when it could not be.
    async fn start(&self, trial: &EvalTrialPlan, run_id: &str) -> Result<Option<TrialStop>> {
        let ExperimentState {
            suite,
            pins,
            experiment_id,
            ..
        } = &*self.experiment;
        let case = self.case(trial)?;
        let variant = suite.variants.iter().find(|variant| variant.id == trial.variant_id);
        let variant = variant.ok_or_else(unsaid)?;
        let workflow = pins.workflows.get(&trial.variant_id).ok_or_else(unsaid)?;
        let generation_id = pins.config_generation.clone().ok_or_else(unsaid)?;
        let commits = pins.commits.as_ref();
        let ref_object = commits.and_then(|commits| commits.cases.get(&trial.case_id));
        if case.git_ref.is_some() && ref_object.is_none() {
            return Err(unsaid());
        }
        let recorded = RecordedLaunch {
            generation_id,
            workflow: WorkflowIdentity {
                id: workflow.id.clone(),
                version: workflow.version.clone(),
                revision: workflow.revision.clone(),
            },
        };
        let mut options = StartRunOptions {
            admission_run_id: Some(run_id.to_owned()),
            actor: Some(self.actor.clone()),
            vars: Some(case.vars.clone().into_iter().collect()),
            overrides: variant.overrides.clone(),
            eval_trial: Some(EvalTrial {
                experiment_id: experiment_id.clone(),
                trial_id: trial.trial_id.clone(),
                case_id: trial.case_id.clone(),
                variant_id: trial.variant_id.clone(),
                repeat: trial.repeat,
            }),
            ..Default::default()
        };
        if case.git_ref.is_some() {
            options.git_ref = case.git_ref.clone();
            options.git_ref_object = ref_object.cloned();
        } else {
            options.base_commit = commits.and_then(|commits| commits.base.clone());
        }
        let started = async {
            let launch = self.launches.restore_direct_launch(recorded).await?;
            launch.start_run(options).await
        };
        let Err(error) = started.await else { return Ok(None) };
        let reason = Some(format!("it could not be started: {}", describe_error(&error).message));
        // The last write creates the run, so a refusal left none; an append in doubt may have.
        Ok(match self.find(run_id).await? {
            RunLeft::Present => None,
            // Something of it was made and nobody can say how much, so no second run is tried.
            RunLeft::Partial => Some(TrialStop::Unknown(reason)),
            RunLeft::Absent => Some(TrialStop::NotRun(reason)),
        })
    }

    /// The port a trial's questions go to.
    fn answers(&self, trial: &EvalTrialPlan, run: &Rc<Attended>) -> Result<Answers> {
        let answers = eval_answers_for(&self.experiment.suite, self.case(trial)?);
        let own = answers
            .iter()
            .map(|(node, answer)| ((*node).to_owned(), (*answer).to_owned()));
        Ok(Answers {
            answers: Rc::new(own.collect()),
            run: run.clone(),
        })
    }

    async fn end(&self, state: RunState, needs: Option<String>) -> Result<TrialEnd> {
        let run = state.run.clone();
        let tree = run_tree(&self.orchestrator, state).await?;
        let (usage, used) = self.used(&tree).await?;
        let began = date::parse(run.started_at.as_ref().unwrap_or(&run.created_at));
        let duration_ms = run.completed_at.as_deref().and_then(date::parse).zip(began);
        let duration_ms = duration_ms.map(|(ended, began)| (ended - began).max(0));
        let cancelled = run.status == RunStatus::Cancelled;
        let outcome = match run.status {
            RunStatus::Failed => EvalTrialOutcome::Failure,
            _ => match run.outcome {
                Some(RunOutcome::Success) => EvalTrialOutcome::Success,
                Some(RunOutcome::Failure) => EvalTrialOutcome::Failure,
                Some(RunOutcome::Cancelled) | None => EvalTrialOutcome::Cancelled,
            },
        };
        let stop = if let Some(needs) = needs.filter(|_| cancelled) {
            // Asking is what stopped it, unless it had ended all the same.
            TrialStop::NeedsPerson(Some(needs))
        } else if cancelled && outcome == EvalTrialOutcome::Cancelled {
            TrialStop::Unknown(Some("its run was cancelled".to_owned()))
        } else {
            let down = (outcome != EvalTrialOutcome::Success).then(|| unavailable(&tree, &used));
            down.flatten().unwrap_or(TrialStop::Finished(outcome))
        };
        Ok(TrialEnd {
            stop,
            duration_ms,
            usage: Some(usage),
        })
    }

    /// What the tree's agents reported spending, and the steps whose agent took a turn.
    async fn used(&self, tree: &[RunState]) -> Result<(EvalUsage, HashSet<String>)> {
        let mut costs: IndexMap<String, f64> = IndexMap::new();
        let mut used = HashSet::new();
        let (mut turns, mut sessions, mut counted) = (0, 0, 0);
        for state in tree {
            let mut fold = RunUsageFold::default();
            let events = &self.orchestrator.stores().events;
            for event in events.read_types(&state.run.id, &USAGE_EVENT_TYPES).await? {
                fold.add(&event);
                if let OrreryEventPayload::AgentTurnStarted(turn) = event.payload {
                    turns += 1;
                    used.insert(turn.step_run_id);
                }
            }
            let spend = fold.spend();
            sessions += spend.sessions;
            counted += spend.counted;
            for (currency, amount) in spend.costs {
                *costs.entry(currency).or_insert(0.0) += amount;
            }
        }
        let costs = costs.into_iter().map(|(currency, amount)| Cost { currency, amount });
        let usage = EvalUsage {
            turns: Some(turns),
            costs: costs.collect(),
            cost_complete: counted == sessions,
        };
        Ok((usage, used))
    }
}

/// What the suite answers, by the node that asks.
struct Answers {
    answers: Rc<IndexMap<String, String>>,
    run: Rc<Attended>,
}

impl HumanInputPort for Answers {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let (answers, run) = (self.answers.clone(), self.run.clone());
        Ok(Promise::start(async move {
            let own = own_question(&run.orchestrator, &query).await?;
            let answer = own.as_ref().and_then(|node| answers.get(node));
            if let Some(answer) = answer
                && query.options.iter().any(|option| option.id == *answer)
            {
                return Ok(Some(answer.clone()));
            }
            run.needs_person(what_it_asked(&query, own.as_deref(), answer.is_some()));
            // The run is being cancelled. Settling first would let the step go on without an answer.
            match &query.signal {
                Some(signal) => signal.wait().await,
                None => std::future::pending().await,
            };
            Err(human_input_cancelled(query.signal.as_ref()))
        }))
    }
}

/// The node that asks, when the question is a gate's or a decision's own.
async fn own_question(orchestrator: &Orchestrator, query: &HumanInputQuery) -> Result<Option<String>> {
    if query.kind == HumanInputKind::Permission || query.elicitation.is_some() || held_for_usage(query) {
        return Ok(None);
    }
    let state = orchestrator.get_state(&query.run_id).await?;
    let step = state.steps.get(&query.step_run_id);
    let step = step.filter(|step| matches!(step.node_type.as_str(), "gate" | "decision"));
    Ok(step.map(|step| step.node_id.clone()))
}

fn held_for_usage(query: &HumanInputQuery) -> bool {
    query.context.contains_key("usageHold")
}

/// The run and every run below it, as they are now.
pub async fn run_tree(orchestrator: &Orchestrator, root: RunState) -> Result<Vec<RunState>> {
    let mut tree = vec![root];
    let mut next = 0;
    while let Some(state) = tree.get(next) {
        let children: Vec<String> = state
            .steps
            .values()
            .flat_map(|step| step.child_run_ids.clone())
            .collect();
        for child in children {
            tree.push(orchestrator.get_state(&child).await?);
        }
        next += 1;
    }
    Ok(tree)
}

/// Whether a run that did not succeed was stopped by an agent that could not be used, which says
/// nothing about the variant. Before any agent took a turn the trial did no work, so it may be tried
/// again. After one did it may not, and only a limit or a sign-in is told apart from a failure of the
/// trial's own.
fn unavailable(tree: &[RunState], used: &HashSet<String>) -> Option<TrialStop> {
    let latest = |state: &RunState, step: &StepRun| {
        latest_step_for_node(state, &step.node_id).is_some_and(|latest| latest.id == step.id)
    };
    let steps = tree
        .iter()
        .flat_map(|state| state.steps.values().filter(move |step| latest(state, step)));
    for step in steps.filter(|step| step.status == StepStatus::Failed) {
        let Some(error) = &step.error else { continue };
        if error.code == "CANCELLED" {
            continue;
        }
        let reason = error.details.as_ref().and_then(|details| details.get("reason"));
        let known = reason.and_then(|reason| reason.as_str()).is_some_and(agent_unavailable);
        // A template or an input that is wrong is the workflow's own doing, so only an agent's error
        // counts.
        let agentless = step.node_type == "agent" && error.code.starts_with("AGENT_") && !used.contains(&step.id);
        if !known && !agentless {
            continue;
        }
        if !used.iter().any(|id| *id != step.id) {
            let reason = format!("its agent could not be used: {}", error.message);
            return Some(TrialStop::NotRun(Some(reason)));
        }
        if known {
            let reason = format!("its agent stopped being usable part way: {}", error.message);
            return Some(TrialStop::Unknown(Some(reason)));
        }
    }
    None
}

/// Why a question stops the trial, in words that quote nothing from it.
fn what_it_asked(query: &HumanInputQuery, node: Option<&str>, answered: bool) -> String {
    if query.kind == HumanInputKind::Permission {
        return "an agent asked for permission to use a tool".to_owned();
    }
    if query.elicitation.is_some() {
        return "an agent asked a question".to_owned();
    }
    if held_for_usage(query) {
        return "a step was held because its agent's usage limit is close".to_owned();
    }
    match node {
        None => "a step asked something only a person can answer".to_owned(),
        Some(node) if answered => format!("\"{node}\" does not offer the answer the suite gives"),
        Some(node) => format!("\"{node}\" asked a question the suite has no answer for"),
    }
}
