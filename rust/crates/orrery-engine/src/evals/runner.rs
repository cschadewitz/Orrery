//! Runs an experiment's trials (#2471): which starts next, when to stop, and what to do with one that
//! was under way when Orrery last stopped. It decides nothing about how a run is launched, stored or
//! graded; those are its ports, so each rule here is tested without an agent.
//!
//! What it holds to:
//!
//! - A trial's start is in the journal, with its reserved run id, before the run can exist. After a
//!   crash the run id says whether it does: a trial is continued, started, or recorded `unknown`, and
//!   never started a second time on a guess.
//! - Only `not-run` is tried again, once. A trial that ran and did badly is a result.
//! - A limit stops new trials. The ones running finish, so what was paid for is kept.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Result, Timeout, describe_error};
use orrery_core::evals::{EvalEventInput, ExperimentRefusal, experiment_refusal};
use orrery_js::{number, string};
use orrery_model::evals::{EvalTrialState, ExperimentState};
use orrery_model::{
    EVAL_LIMITS, EvalEventExperimentEndedOutcome as Outcome, EvalGrade, EvalTrialOutcome, EvalTrialPlan,
    EvalTrialStatus, EvalUsage,
};
use orrery_store::ExperimentAppend;

/// One experiment's journal. An append is on disk when it returns, and answers the state after it.
#[async_trait(?Send)]
pub trait TrialJournal {
    async fn state(&self) -> Result<ExperimentState>;
    /// `fresh` is false for an event the journal already held, which says nothing about its run.
    async fn append(&self, event: EvalEventInput) -> Result<ExperimentAppend>;
}

/// How a run stopped: `Finished` says how it ended, anything else says why it did not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrialStop {
    Finished(EvalTrialOutcome),
    NeedsPerson(Option<String>),
    /// Only for a trial that did no work, since it is started again.
    NotRun(Option<String>),
    Unknown(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrialEnd {
    pub stop: TrialStop,
    pub duration_ms: Option<i64>,
    pub usage: Option<EvalUsage>,
}

impl From<TrialStop> for TrialEnd {
    fn from(stop: TrialStop) -> Self {
        TrialEnd {
            stop,
            duration_ms: None,
            usage: None,
        }
    }
}

/// What driving a trial's run came to.
#[derive(Clone, Debug)]
pub enum Driven {
    Ended(TrialEnd),
    /// The trial's run could not be taken on or stopped, as when another process holds it: it may
    /// still be going, so the trial has no end to record.
    Held(OrreryError),
}

impl From<TrialStop> for Driven {
    fn from(stop: TrialStop) -> Self {
        Driven::Ended(stop.into())
    }
}

/// What a reserved run id has behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLeft {
    Absent,
    Present,
    /// A start that was cut off part way.
    Partial,
}

/// Aborting `cancel` ends the work, and what it had used is still answered. Aborting `stop` leaves it
/// as it is, for the next start of Orrery.
#[derive(Clone, Debug)]
pub struct TrialSignals {
    pub cancel: AbortSignal,
    pub stop: Option<AbortSignal>,
}

impl TrialSignals {
    pub fn stopping(&self) -> bool {
        self.stop.as_ref().is_some_and(AbortSignal::aborted)
    }

    /// Aborted with whichever of the two is first.
    pub fn either(&self) -> AbortSignal {
        match &self.stop {
            Some(stop) => AbortSignal::any([&self.cancel, stop]),
            None => self.cancel.clone(),
        }
    }
}

/// The runs behind trials.
#[async_trait(?Send)]
pub trait TrialRuns {
    /// A run id nothing has used. Nothing is created.
    fn reserve(&self) -> String;
    /// What is left of a reserved run: nothing, a run, or a start that was cut off part way.
    async fn find(&self, run_id: &str) -> Result<RunLeft>;
    /// Start the run, or continue the one there is, answering its gates from the suite, until it ends
    /// or needs a person. It looks for the run first: a recorded start never means that there is none.
    /// Aborting `cancel` cancels the run, and this returns once it has stopped, with whatever it had
    /// used. Aborting `stop` leaves the run as it is, for the next start, and returns at once.
    /// `NotRun` is only for a trial that did no work, since it is started again; an error says nothing
    /// about that, so it is recorded `unknown`. `Held` records nothing: the experiment stops with that
    /// error, still open, and its next start looks at the same run again.
    async fn drive(&self, trial: &EvalTrialPlan, run_id: &str, signals: TrialSignals) -> Result<Driven>;
}

/// Grades a finished trial. Aborting `cancel` still answers a grade for every grader, with what its
/// judge had cost. Aborting `stop` answers nothing unless grading was already done: whoever continues
/// the experiment grades the trial.
pub type GradeTrial =
    Rc<dyn Fn(EvalTrialState, TrialSignals) -> LocalBoxFuture<'static, Result<Option<Vec<EvalGrade>>>>>;

#[derive(Clone)]
pub struct ExperimentRunnerOptions {
    pub journal: Rc<dyn TrialJournal>,
    pub runs: Rc<dyn TrialRuns>,
    pub grade: GradeTrial,
    /// `cancel` is aborted once the journal says `experiment.cancelling`, so that what is running stops
    /// at once. The journal decides: read there first, it does the same. Orrery shutting down, or
    /// another process running the experiment now, is `stop`, which ends nothing: start and ask nothing
    /// more, and leave the journal so that [`run_experiment`] continues it.
    pub signals: TrialSignals,
}

/// `text` as one line of at most a reason's length.
fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    let mut gap = false;
    for char in text.chars() {
        if char.is_control() || string::is_space(char) {
            gap = true;
            continue;
        }
        if gap && !line.is_empty() {
            line.push(' ');
        }
        gap = false;
        line.push(char);
    }
    let line = string::slice(&line, 0, isize::try_from(EVAL_LIMITS.reason_chars).ok());
    if line.is_empty() {
        return "no reason was given".to_owned();
    }
    line
}

fn usd(state: &ExperimentState) -> f64 {
    let dollars = state.spent.iter().filter(|cost| cost.currency == "USD");
    dollars.fold(0.0, |sum, cost| sum + cost.amount)
}

struct Runner {
    journal: Rc<dyn TrialJournal>,
    runs: Rc<dyn TrialRuns>,
    grade: GradeTrial,
    signals: TrialSignals,
    /// Aborted when the journal says that somebody asked for the experiment to stop.
    asked: AbortController,
    state: RefCell<ExperimentState>,
    queue: RefCell<VecDeque<EvalTrialPlan>>,
    failure: RefCell<Option<OrreryError>>,
}

/// Take an experiment as far as it goes, from wherever its journal left it.
pub async fn run_experiment(options: ExperimentRunnerOptions) -> Result<ExperimentState> {
    let state = options.journal.state().await?;
    if state.ended.is_some() {
        return Ok(state);
    }
    let asked = AbortController::new();
    // What was under way goes first: it is already paid for, and holds a checkout.
    let (under_way, waiting): (Vec<_>, Vec<_>) = state.trials.iter().partition(|trial| trial.attempt > 0);
    let queue = under_way
        .into_iter()
        .chain(waiting)
        .map(|trial| trial.plan.clone())
        .collect();
    let runner = Runner {
        journal: options.journal,
        runs: options.runs,
        grade: options.grade,
        signals: TrialSignals {
            cancel: AbortSignal::any([&options.signals.cancel, &asked.signal()]),
            stop: options.signals.stop,
        },
        asked,
        state: RefCell::new(state.clone()),
        queue: RefCell::new(queue),
        failure: RefCell::new(None),
    };
    let concurrency = state.suite.limits.concurrency;
    runner.take(state);
    join_all((0..concurrency).map(|_| runner.work())).await;
    if let Some(error) = runner.failure.take() {
        return Err(error);
    }
    runner.end().await
}

/// What a trial that is not settled yet needs next.
fn open(trial: &EvalTrialState) -> bool {
    match trial.status {
        None => true,
        Some(EvalTrialStatus::NotRun) => trial.attempt < EVAL_LIMITS.attempts,
        Some(_) => false,
    }
}

impl Runner {
    fn take(&self, next: ExperimentState) {
        let cancelling = next.cancelling.is_some();
        // Trials append at the same time, and an earlier answer may arrive last.
        if next.seq > self.state.borrow().seq {
            self.state.replace(next);
        }
        if cancelling {
            self.asked.abort_default();
        }
    }

    async fn append(&self, event: EvalEventInput) -> Result<()> {
        self.take(self.journal.append(event).await?.state);
        Ok(())
    }

    fn current(&self, trial_id: &str) -> Result<EvalTrialState> {
        let state = self.state.borrow();
        let trial = state.trials.iter().find(|trial| trial.plan.trial_id == trial_id);
        trial
            .cloned()
            .ok_or_else(|| OrreryError::plain(format!("trial {trial_id} is not in the plan")))
    }

    fn over_cost(&self) -> bool {
        let state = self.state.borrow();
        state.suite.limits.max_cost_usd.is_some_and(|most| usd(&state) >= most)
    }

    /// Drive a started attempt to its end and record that. False when Orrery stopped first.
    async fn drive(&self, trial: &EvalTrialPlan, attempt: i64, run_id: &str) -> Result<bool> {
        let limit = self.state.borrow().suite.limits.trial_timeout_ms;
        // The whole time again after a restart: the time Orrery was down is not the trial's.
        let timed_out = AbortController::new();
        let timer = Timeout::new(limit.unsigned_abs(), {
            let timed_out = timed_out.clone();
            move || timed_out.abort_default()
        });
        let signals = TrialSignals {
            cancel: AbortSignal::any([&self.signals.cancel, &timed_out.signal()]),
            stop: self.signals.stop.clone(),
        };
        let end = match self.runs.drive(trial, run_id, signals).await {
            Ok(Driven::Held(error)) => return Err(error),
            Ok(Driven::Ended(end)) => end,
            Err(error) => TrialStop::Unknown(Some(describe_error(&error).message)).into(),
        };
        drop(timer);
        let (mut status, outcome, mut reason) = match end.stop {
            TrialStop::Finished(outcome) => (EvalTrialStatus::Finished, Some(outcome), None),
            TrialStop::NeedsPerson(reason) => (EvalTrialStatus::NeedsPerson, None, reason),
            TrialStop::NotRun(reason) => (EvalTrialStatus::NotRun, None, reason),
            TrialStop::Unknown(reason) => (EvalTrialStatus::Unknown, None, reason),
        };
        // A trial that reached its end in time keeps it, whatever was aborted while it did.
        if outcome.is_none() {
            if self.signals.cancel.aborted() {
                status = EvalTrialStatus::Cancelled;
                reason = Some("the experiment was cancelled".to_owned());
            } else if timed_out.signal().aborted() {
                status = EvalTrialStatus::TimedOut;
                reason = Some(format!("still running after {limit} ms"));
            } else if self.signals.stopping() && status != EvalTrialStatus::NotRun {
                // A run that never ran is over, so it says so. Its next attempt waits for the next start.
                return Ok(false);
            }
        }
        self.append(EvalEventInput::TrialFinished {
            trial_id: trial.trial_id.clone(),
            attempt,
            status,
            outcome,
            duration_ms: end.duration_ms,
            usage: end.usage,
            reason: outcome.is_none().then(|| one_line(&reason.unwrap_or_default())),
        })
        .await?;
        Ok(true)
    }

    async fn grade(&self, trial_id: &str) -> Result<()> {
        let trial = self.current(trial_id)?;
        if trial.status != Some(EvalTrialStatus::Finished) || trial.round > 0 {
            return Ok(());
        }
        let attempt = trial.attempt;
        let Some(grades) = (self.grade)(trial, self.signals.clone()).await? else {
            return Ok(());
        };
        self.append(EvalEventInput::TrialGraded {
            trial_id: trial_id.to_owned(),
            attempt,
            round: 1,
            grades,
        })
        .await
    }

    /// One trial, from wherever it is to graded.
    async fn settle(&self, trial_id: &str) -> Result<()> {
        let mut trial = self.current(trial_id)?;
        if trial.attempt > 0 && trial.status.is_none() {
            // Started before Orrery last stopped.
            let run_id = trial.run_id.as_deref().unwrap_or_default();
            if self.runs.find(run_id).await? == RunLeft::Partial {
                let reason = "Orrery stopped while starting this trial and cannot tell what it did";
                self.append(EvalEventInput::TrialFinished {
                    trial_id: trial_id.to_owned(),
                    attempt: trial.attempt,
                    status: EvalTrialStatus::Unknown,
                    outcome: None,
                    duration_ms: None,
                    usage: None,
                    reason: Some(reason.to_owned()),
                })
                .await?;
            } else if !self.drive(&trial.plan, trial.attempt, run_id).await? {
                return Ok(());
            }
            trial = self.current(trial_id)?;
        }
        while trial.attempt == 0 || (trial.status == Some(EvalTrialStatus::NotRun) && open(&trial)) {
            if self.signals.cancel.aborted() || self.signals.stopping() || self.over_cost() {
                return Ok(());
            }
            let attempt = trial.attempt + 1;
            let run_id = self.runs.reserve();
            let started = EvalEventInput::TrialStarted {
                trial_id: trial_id.to_owned(),
                attempt,
                run_id: run_id.clone(),
            };
            if let Err(error) = self.append(started).await {
                // Cancelled since the last append, by this process or another.
                if experiment_refusal(&error) != Some(ExperimentRefusal::Cancelling) {
                    return Err(error);
                }
                self.take(self.journal.state().await?);
                return Ok(());
            }
            if !self.drive(&trial.plan, attempt, &run_id).await? {
                return Ok(());
            }
            trial = self.current(trial_id)?;
        }
        self.grade(trial_id).await
    }

    async fn work(&self) {
        while self.failure.borrow().is_none() {
            let Some(next) = self.queue.borrow_mut().pop_front() else {
                return;
            };
            if let Err(error) = self.settle(&next.trial_id).await {
                // The journal or the grading itself broke. Every worker stops; nothing is guessed.
                self.failure.borrow_mut().get_or_insert(error);
            }
        }
    }

    /// Record how the experiment ended, if it did.
    async fn end(self) -> Result<ExperimentState> {
        let state = self.state.borrow().clone();
        let any = |status: EvalTrialStatus| move |trial: &EvalTrialState| trial.status == Some(status);
        // Stopped before its judges had answered: graded at the next start.
        let finished = state
            .trials
            .iter()
            .filter(|trial| any(EvalTrialStatus::Finished)(trial));
        if finished.into_iter().any(|trial| trial.round == 0) {
            return Ok(state);
        }
        let open = state.trials.iter().any(open);
        let cancelled =
            self.signals.cancel.aborted() && (open || state.trials.iter().any(any(EvalTrialStatus::Cancelled)));
        let (outcome, actor, reason) = if cancelled {
            let asked = self.journal.state().await?.cancelling;
            (Outcome::Cancelled, asked.map(|asked| asked.actor), None)
        } else if open {
            // Stopping: continued at the next start.
            let Some(most) = state.suite.limits.max_cost_usd.filter(|_| self.over_cost()) else {
                return Ok(state);
            };
            let reported = number::to_fixed(usd(&state), 2);
            let most = number::to_string(most);
            let reason = format!("agents reported {reported} USD, at or over the limit of {most}");
            (Outcome::CostLimit, None, Some(reason))
        } else {
            (Outcome::Completed, None, None)
        };
        self.append(EvalEventInput::ExperimentEnded { outcome, actor, reason })
            .await?;
        Ok(self.state.into_inner())
    }
}

/// Grade a finished trial again, keeping its earlier grades in the journal. Runs nothing. Cancelled
/// part way, the earlier grades stand: a round is added only when judges had cost something by then.
/// Stopped part way, nothing is recorded.
pub async fn regrade_trial(
    journal: &dyn TrialJournal,
    trial_id: &str,
    grade: &GradeTrial,
    signals: TrialSignals,
) -> Result<ExperimentState> {
    let state = journal.state().await?;
    let found = state.trials.iter().find(|trial| trial.plan.trial_id == trial_id);
    let Some(trial) = found.filter(|trial| trial.status == Some(EvalTrialStatus::Finished)) else {
        return Ok(state);
    };
    let Some(mut grades) = grade(trial.clone(), signals.clone()).await? else {
        return Ok(state);
    };
    if signals.cancel.aborted() && trial.round > 0 {
        let cost = |grade: &EvalGrade| grade.judge.as_ref().is_some_and(|judge| judge.usage.is_some());
        if !grades.iter().any(cost) {
            return Ok(state);
        }
        grades = trial
            .grades
            .iter()
            .map(|earlier| same_grade(earlier, &grades))
            .collect();
    }
    let graded = EvalEventInput::TrialGraded {
        trial_id: trial_id.to_owned(),
        attempt: trial.attempt,
        round: trial.round + 1,
        grades,
    };
    Ok(journal.append(graded).await?.state)
}

/// An earlier grade as it stood, with what asking its judge once more has cost since.
fn same_grade(earlier: &EvalGrade, stopped: &[EvalGrade]) -> EvalGrade {
    let asked = stopped.iter().find(|grade| grade.grader_id == earlier.grader_id);
    let asked = asked.and_then(|grade| grade.judge.as_ref());
    let mut grade = earlier.clone();
    if grade.judge.is_none() {
        grade.judge = asked.cloned();
    }
    if let Some(judge) = &mut grade.judge {
        judge.usage = asked.and_then(|asked| asked.usage.clone());
    }
    grade
}
