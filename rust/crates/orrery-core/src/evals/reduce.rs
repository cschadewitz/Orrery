//! Fold an experiment's journal (#2466) into its state. The one place that decides which event may
//! follow which: the store checks an event this way before it writes it, so a journal on disk always
//! replays, and a journal that does not is damaged. Pure.
//!
//! An event that does not apply is refused with `EXPERIMENT_INVALID`, whose `details.reason` is an
//! [`ExperimentRefusal`].

use std::collections::{HashMap, HashSet};

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::evals::{Cost, EvalTrialState, ExperimentCancelling, ExperimentEnded, ExperimentState};
use orrery_model::{
    EvalEvent, EvalEventExperimentCreated, EvalEventExperimentEnded, EvalEventExperimentEndedOutcome,
    EvalEventTrialFinished, EvalEventTrialGraded, EvalEventTrialStarted, EvalGrade, EvalPins, EvalSuite,
    EvalTrialOutcome, EvalTrialPlan, EvalTrialStatus, EvalUsage, MutationActor,
};
use serde::Serialize;
use serde_json::json;

use super::plan::{eval_graders_for, eval_trial_count, eval_trial_id};

orrery_schema::string_enum! {
    /// Why an experiment's journal refused: `details.reason` of an `EXPERIMENT_INVALID`.
    pub enum ExperimentRefusal {
        /// Not an experiment event, or it contradicts itself, the plan or the journal it is for.
        Event = "event",
        /// Created twice.
        Exists = "exists",
        /// Anything before `experiment.created`.
        Missing = "missing",
        /// The trial is not where this event needs it: already started, not running, already graded.
        Trial = "trial",
        /// A trial's start after `experiment.cancelling`.
        Cancelling = "cancelling",
        /// After `experiment.ended`.
        Ended = "ended",
        /// What is stored is not a valid journal. Only a read of the store says this.
        Damaged = "damaged",
    }
}

/// The refusal in `error`, or `None` when it is anything else.
pub fn experiment_refusal(error: &OrreryError) -> Option<ExperimentRefusal> {
    if !error.is(ErrorCode::ExperimentInvalid) {
        return None;
    }
    ExperimentRefusal::parse(error.detail("reason")?.as_str()?)
}

/// An event as a caller gives it: the store adds the version, the experiment, `seq` and `at`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
#[expect(
    clippy::large_enum_variant,
    reason = "one is made for each line written, and then dropped"
)]
pub enum EvalEventInput {
    #[serde(rename = "experiment.created")]
    ExperimentCreated {
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<MutationActor>,
        suite: EvalSuite,
        pins: EvalPins,
        trials: Vec<EvalTrialPlan>,
    },
    #[serde(rename = "trial.started")]
    TrialStarted {
        trial_id: String,
        attempt: i64,
        run_id: String,
    },
    #[serde(rename = "trial.finished")]
    TrialFinished {
        trial_id: String,
        attempt: i64,
        status: EvalTrialStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        outcome: Option<EvalTrialOutcome>,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_ms: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<EvalUsage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "trial.graded")]
    TrialGraded {
        trial_id: String,
        attempt: i64,
        round: i64,
        grades: Vec<EvalGrade>,
    },
    #[serde(rename = "experiment.cancelling")]
    ExperimentCancelling { actor: MutationActor },
    #[serde(rename = "experiment.ended")]
    ExperimentEnded {
        outcome: EvalEventExperimentEndedOutcome,
        #[serde(skip_serializing_if = "Option::is_none")]
        actor: Option<MutationActor>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Why an event does not apply, before it is an error that names the event.
type Refused = (ExperimentRefusal, String);

fn refused<T>(reason: ExperimentRefusal, message: impl Into<String>) -> std::result::Result<T, Refused> {
    Err((reason, message.into()))
}

/// A journal being replayed. `apply` checks an event completely before it changes anything, so an
/// event it refuses leaves the state as it was.
#[derive(Clone, Debug)]
pub struct ExperimentFold {
    experiment_id: String,
    current: Option<ExperimentState>,
    /// Where in the state each trial is.
    trials: HashMap<String, usize>,
    /// Every run id ever reserved: a retried trial's state keeps only its latest.
    run_ids: HashSet<String>,
}

impl ExperimentFold {
    pub fn new(experiment_id: &str) -> Self {
        Self {
            experiment_id: experiment_id.to_owned(),
            current: None,
            trials: HashMap::new(),
            run_ids: HashSet::new(),
        }
    }

    pub fn experiment_id(&self) -> &str {
        &self.experiment_id
    }

    /// `None` until the experiment is created.
    pub fn state(&self) -> Option<&ExperimentState> {
        self.current.as_ref()
    }

    pub fn into_state(self) -> Option<ExperimentState> {
        self.current
    }

    /// The `seq` the next event must have.
    pub fn next_seq(&self) -> i64 {
        self.current.as_ref().map_or(0, |state| state.seq + 1)
    }

    pub fn apply(&mut self, event: &EvalEvent) -> Result<()> {
        self.fold(event)
            .map_err(|(reason, message)| self.refuse(event, reason, &message))
    }

    fn fold(&mut self, event: &EvalEvent) -> std::result::Result<(), Refused> {
        use ExperimentRefusal as Why;
        if event.experiment_id() != self.experiment_id {
            return refused(Why::Event, format!("it belongs to {}", event.experiment_id()));
        }
        let next = self.next_seq();
        if event.seq() != next {
            return refused(Why::Event, format!("expected seq {next}"));
        }
        let Some(state) = &mut self.current else {
            let EvalEvent::ExperimentCreated(event) = event else {
                return refused(Why::Missing, "the experiment is not created");
            };
            let state = create(event)?;
            let ids = state.trials.iter().map(|trial| trial.plan.trial_id.clone());
            self.trials = ids.enumerate().map(|(at, id)| (id, at)).collect();
            self.current = Some(state);
            return Ok(());
        };
        if state.ended.is_some() && !matches!(event, EvalEvent::ExperimentCreated(_) | EvalEvent::TrialGraded(_)) {
            return refused(Why::Ended, "the experiment has ended");
        }
        let place = |id: &str| match self.trials.get(id) {
            Some(at) => Ok(*at),
            None => refused(Why::Event, format!("trial {id} is not in the plan")),
        };
        match event {
            EvalEvent::ExperimentCreated(_) => return refused(Why::Exists, "the experiment is already created"),
            EvalEvent::TrialStarted(event) => {
                if state.cancelling.is_some() {
                    return refused(Why::Cancelling, "the experiment is being cancelled");
                }
                start(event, &mut state.trials[place(&event.trial_id)?], &mut self.run_ids)?;
            }
            EvalEvent::TrialFinished(event) => {
                finish(event, &mut state.trials[place(&event.trial_id)?])?;
                spend(&mut state.spent, event.usage.as_ref());
            }
            EvalEvent::TrialGraded(event) => {
                grade(event, &state.suite, &mut state.trials[place(&event.trial_id)?])?;
                for grade in &event.grades {
                    spend(
                        &mut state.spent,
                        grade.judge.as_ref().and_then(|judge| judge.usage.as_ref()),
                    );
                }
            }
            EvalEvent::ExperimentCancelling(event) => {
                state.cancelling.get_or_insert_with(|| ExperimentCancelling {
                    at: event.at.clone(),
                    actor: event.actor.clone(),
                });
            }
            EvalEvent::ExperimentEnded(event) => state.ended = Some(end(event, &state.trials)?),
        }
        state.seq = event.seq();
        Ok(())
    }

    fn refuse(&self, event: &EvalEvent, reason: ExperimentRefusal, message: &str) -> OrreryError {
        let mut details = json!({
            "reason": reason,
            "experimentId": self.experiment_id,
            "seq": event.seq(),
            "type": event.r#type(),
        });
        let trial_id = match event {
            EvalEvent::TrialStarted(event) => Some(&event.trial_id),
            EvalEvent::TrialFinished(event) => Some(&event.trial_id),
            EvalEvent::TrialGraded(event) => Some(&event.trial_id),
            EvalEvent::ExperimentCreated(_) | EvalEvent::ExperimentCancelling(_) | EvalEvent::ExperimentEnded(_) => {
                None
            }
        };
        if let Some(id) = trial_id {
            details["trialId"] = json!(id);
        }
        let message = format!("experiment {}, {}: {message}", self.experiment_id, event.r#type());
        OrreryError::new(ErrorCode::ExperimentInvalid, message).with_details(details)
    }
}

fn create(event: &EvalEventExperimentCreated) -> std::result::Result<ExperimentState, Refused> {
    let EvalEventExperimentCreated { suite, trials, .. } = event;
    let cases: HashSet<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    let variants: HashSet<&str> = suite.variants.iter().map(|v| v.id.as_str()).collect();
    let mut planned: HashSet<&str> = HashSet::new();
    for plan in trials {
        let id = &plan.trial_id;
        let problem = if *id != eval_trial_id(&plan.case_id, &plan.variant_id, plan.repeat) {
            "is not named after its case, variant and repeat"
        } else if !cases.contains(&*plan.case_id)
            || !variants.contains(&*plan.variant_id)
            || plan.repeat > suite.repeats
        {
            "is not one of the suite's"
        } else if !planned.insert(id) {
            "is planned twice"
        } else {
            continue;
        };
        return refused(ExperimentRefusal::Event, format!("trial {id} {problem}"));
    }
    // Each is one of the suite's and none is there twice, so the count says whether all are. A trial
    // left out would otherwise look like one nobody asked for. Their order is the planner's to choose.
    let wanted = eval_trial_count(suite);
    if i64::try_from(planned.len()) != Ok(wanted) {
        let message = format!("it plans {} of the suite's {wanted} trials", planned.len());
        return refused(ExperimentRefusal::Event, message);
    }
    Ok(ExperimentState {
        experiment_id: event.experiment_id.clone(),
        created_at: event.at.clone(),
        suite: suite.clone(),
        pins: event.pins.clone(),
        trials: trials.iter().cloned().map(EvalTrialState::new).collect(),
        cancelling: None,
        ended: None,
        spent: Vec::new(),
        seq: event.seq,
    })
}

fn start(
    event: &EvalEventTrialStarted,
    trial: &mut EvalTrialState,
    run_ids: &mut HashSet<String>,
) -> std::result::Result<(), Refused> {
    let EvalEventTrialStarted { trial_id: id, .. } = event;
    // Only a trial that never ran properly is tried again; anything else would replace a result.
    if trial.attempt > 0 && trial.status != Some(EvalTrialStatus::NotRun) {
        return refused(ExperimentRefusal::Trial, format!("trial {id} has already started"));
    }
    let next = trial.attempt + 1;
    if event.attempt != next {
        let message = format!("the next attempt of trial {id} is {next}");
        return refused(ExperimentRefusal::Trial, message);
    }
    if !run_ids.insert(event.run_id.clone()) {
        let message = format!("run {} already belongs to a trial of this experiment", event.run_id);
        return refused(ExperimentRefusal::Event, message);
    }
    // What the last attempt left does not describe this one.
    *trial = EvalTrialState {
        attempt: event.attempt,
        run_id: Some(event.run_id.clone()),
        started_at: Some(event.at.clone()),
        round: trial.round,
        grades: std::mem::take(&mut trial.grades),
        ..EvalTrialState::new(trial.plan.clone())
    };
    Ok(())
}

fn finish(event: &EvalEventTrialFinished, trial: &mut EvalTrialState) -> std::result::Result<(), Refused> {
    if trial.attempt == 0 || trial.attempt != event.attempt || trial.status.is_some() {
        let message = format!("attempt {} of trial {} is not running", event.attempt, event.trial_id);
        return refused(ExperimentRefusal::Trial, message);
    }
    trial.status = Some(event.status);
    trial.finished_at = Some(event.at.clone());
    trial.outcome = event.outcome;
    trial.duration_ms = event.duration_ms;
    trial.usage.clone_from(&event.usage);
    trial.reason.clone_from(&event.reason);
    Ok(())
}

fn grade(
    event: &EvalEventTrialGraded,
    suite: &EvalSuite,
    trial: &mut EvalTrialState,
) -> std::result::Result<(), Refused> {
    let EvalEventTrialGraded { trial_id: id, .. } = event;
    if trial.attempt != event.attempt || trial.status != Some(EvalTrialStatus::Finished) {
        let message = format!("attempt {} of trial {id} is not finished", event.attempt);
        return refused(ExperimentRefusal::Trial, message);
    }
    let next = trial.round + 1;
    if event.round != next {
        let message = format!("the next grading of trial {id} is round {next}");
        return refused(ExperimentRefusal::Trial, message);
    }
    let case = suite.cases.iter().find(|c| c.id == trial.plan.case_id);
    let graders = case.into_iter().flat_map(|case| eval_graders_for(suite, case));
    let mut ungiven: HashSet<&str> = graders.map(|grader| grader.id()).collect();
    for EvalGrade { grader_id, .. } in &event.grades {
        if !ungiven.remove(grader_id.as_str()) {
            let message = format!("grader {grader_id} is not one of the trial's, or graded it twice");
            return refused(ExperimentRefusal::Event, message);
        }
    }
    trial.round = event.round;
    trial.grades.clone_from(&event.grades);
    Ok(())
}

fn end(event: &EvalEventExperimentEnded, trials: &[EvalTrialState]) -> std::result::Result<ExperimentEnded, Refused> {
    // A trial still running at the end would never be accounted for: it is finished first, as
    // `cancelled` or `unknown` when nothing better is known.
    let completed = event.outcome == EvalEventExperimentEndedOutcome::Completed;
    let open = trials
        .iter()
        .find(|trial| trial.status.is_none() && (trial.attempt > 0 || completed));
    if let Some(open) = open {
        let problem = if open.attempt > 0 {
            "is still running"
        } else {
            "never started, so it is not completed"
        };
        return refused(
            ExperimentRefusal::Trial,
            format!("trial {} {problem}", open.plan.trial_id),
        );
    }
    Ok(ExperimentEnded {
        at: event.at.clone(),
        outcome: event.outcome,
        reason: event.reason.clone(),
    })
}

fn spend(spent: &mut Vec<Cost>, usage: Option<&EvalUsage>) {
    for Cost { currency, amount } in usage.into_iter().flat_map(|usage| &usage.costs) {
        match spent.iter_mut().find(|total| total.currency == *currency) {
            Some(total) => total.amount += amount,
            None => spent.push(Cost {
                currency: currency.clone(),
                amount: *amount,
            }),
        }
    }
}

/// A whole journal folded; `None` for one with no events. Fails with `EXPERIMENT_INVALID`.
pub fn reduce_experiment(events: &[EvalEvent]) -> Result<Option<ExperimentState>> {
    let Some(first) = events.first() else {
        return Ok(None);
    };
    let mut fold = ExperimentFold::new(first.experiment_id());
    for event in events {
        fold.apply(event)?;
    }
    Ok(fold.into_state())
}
