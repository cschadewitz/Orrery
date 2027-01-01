//! The experiment runner's rules (#2471) over scripted trials: order, limits, retries, stopping and
//! restarting.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, OrreryError, Result, json, next_turn};
use orrery_core::evals::{EvalEventInput, ExperimentFold, eval_suite_revision, parse_eval_suite, plan_eval_trials};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_engine::evals::runner::{
    Driven, ExperimentRunnerOptions, GradeTrial, RunLeft, TrialEnd, TrialJournal, TrialRuns, TrialSignals, TrialStop,
    regrade_trial, run_experiment,
};
use orrery_model::evals::{Cost, EvalTrialState, ExperimentState};
use orrery_model::{
    EvalEvent, EvalEventExperimentEndedOutcome as Outcome, EvalEventTrialStarted, EvalGrade, EvalGradeVerdict,
    EvalPins, EvalSuite, EvalTrialOutcome, EvalTrialPlan, EvalTrialStatus as Status, EvalUsage, MutationActor,
};
use orrery_schema::Parse as _;
use orrery_store::ExperimentAppend;
use pretty_assertions::assert_eq;

fn suite_of(limits: &str, repeats: i64) -> EvalSuite {
    let text = format!(
        "
id: s
target: {{ workflow: w }}
cases: [{{ id: a }}, {{ id: b }}]
variants: [{{ id: old }}, {{ id: new }}]
repeats: {repeats}
graders: [{{ id: done, type: outcome }}]
limits: {{ {limits} }}
"
    );
    parse_eval_suite(&text, "suite").unwrap()
}

type OnEvent = RefCell<Box<dyn Fn(&Journal, &EvalEventInput) -> Result<()>>>;

/// The journal's own rules in memory, and it can die on an append.
struct Journal {
    suite: EvalSuite,
    id: String,
    events: RefCell<Vec<EvalEvent>>,
    fold: RefCell<ExperimentFold>,
    /// Called before an event is kept; failing loses it, as a crash would.
    before: OnEvent,
    /// Called after an event is kept; failing loses only the answer.
    after: OnEvent,
}

impl Journal {
    fn new(suite: EvalSuite) -> Rc<Self> {
        let id = new_id(IdPrefix::Experiment);
        let journal = Journal {
            suite: suite.clone(),
            fold: RefCell::new(ExperimentFold::new(&id)),
            id,
            events: RefCell::default(),
            before: RefCell::new(Box::new(|_, _| Ok(()))),
            after: RefCell::new(Box::new(|_, _| Ok(()))),
        };
        let created = EvalEventInput::ExperimentCreated {
            actor: None,
            pins: EvalPins::new(eval_suite_revision(&suite), Default::default()),
            trials: plan_eval_trials(&suite),
            suite,
        };
        journal.keep(&created).unwrap();
        Rc::new(journal)
    }

    fn keep(&self, input: &EvalEventInput) -> Result<()> {
        let mut event = serde_json::to_value(input).unwrap();
        event["v"] = json!(1);
        event["experimentId"] = json!(self.id);
        event["seq"] = json!(self.events.borrow().len());
        event["at"] = json!("2026-12-25T00:00:00.000Z");
        let event = EvalEvent::parse(&event).unwrap();
        self.fold.borrow_mut().apply(&event)?;
        self.events.borrow_mut().push(event);
        Ok(())
    }

    fn now(&self) -> ExperimentState {
        self.fold.borrow().state().unwrap().clone()
    }

    fn types(&self) -> Vec<&'static str> {
        self.events.borrow().iter().map(EvalEvent::r#type).collect()
    }

    fn started(&self) -> Vec<EvalEventTrialStarted> {
        let events = self.events.borrow();
        let started = events.iter().filter_map(|event| match event {
            EvalEvent::TrialStarted(started) => Some(started.clone()),
            _ => None,
        });
        started.collect()
    }

    fn graded(&self) -> usize {
        self.types().into_iter().filter(|kind| *kind == "trial.graded").count()
    }
}

#[async_trait(?Send)]
impl TrialJournal for Journal {
    async fn state(&self) -> Result<ExperimentState> {
        Ok(self.now())
    }

    async fn append(&self, event: EvalEventInput) -> Result<ExperimentAppend> {
        self.before.borrow()(self, &event)?;
        self.keep(&event)?;
        self.after.borrow()(self, &event)?;
        Ok(ExperimentAppend {
            state: self.now(),
            fresh: true,
        })
    }
}

type Script = Box<dyn Fn(&str, AbortSignal, usize) -> LocalBoxFuture<'static, Result<TrialEnd>>>;

/// Runs that end as scripted. `made` is every run that came to exist, in order.
struct Runs {
    end: Script,
    made: RefCell<Vec<(String, String)>>,
    driven: RefCell<Vec<String>>,
    running: Cell<usize>,
    most: Cell<usize>,
    partial: RefCell<HashSet<String>>,
}

fn success() -> TrialEnd {
    TrialStop::Finished(EvalTrialOutcome::Success).into()
}

impl Runs {
    fn scripted(
        end: impl Fn(&str, AbortSignal, usize) -> LocalBoxFuture<'static, Result<TrialEnd>> + 'static,
    ) -> Rc<Self> {
        Rc::new(Runs {
            end: Box::new(end),
            made: RefCell::default(),
            driven: RefCell::default(),
            running: Cell::new(0),
            most: Cell::new(0),
            partial: RefCell::default(),
        })
    }

    /// Each time a trial is driven, `end` says at once how it ended.
    fn ending(end: impl Fn(&str, usize) -> TrialEnd + 'static) -> Rc<Self> {
        Self::scripted(move |trial, _, time| {
            let end = end(trial, time);
            Box::pin(async move { Ok(end) })
        })
    }

    fn passing() -> Rc<Self> {
        Self::ending(|_, _| success())
    }

    fn times(&self, trial_id: &str) -> usize {
        self.driven.borrow().iter().filter(|driven| *driven == trial_id).count()
    }

    fn made(&self) -> usize {
        self.made.borrow().len()
    }
}

#[async_trait(?Send)]
impl TrialRuns for Runs {
    fn reserve(&self) -> String {
        new_id(IdPrefix::Run)
    }

    async fn find(&self, run_id: &str) -> Result<RunLeft> {
        if self.partial.borrow().contains(run_id) {
            return Ok(RunLeft::Partial);
        }
        let made = self.made.borrow().iter().any(|(_, made)| made == run_id);
        Ok(if made { RunLeft::Present } else { RunLeft::Absent })
    }

    async fn drive(&self, trial: &EvalTrialPlan, run_id: &str, signals: TrialSignals) -> Result<Driven> {
        let id = trial.trial_id.clone();
        if self.find(run_id).await? == RunLeft::Absent {
            self.made.borrow_mut().push((id.clone(), run_id.to_owned()));
        }
        self.driven.borrow_mut().push(id.clone());
        self.running.set(self.running.get() + 1);
        self.most.set(self.most.get().max(self.running.get()));
        next_turn().await;
        let end = (self.end)(&id, signals.either(), self.times(&id)).await;
        self.running.set(self.running.get() - 1);
        Ok(Driven::Ended(end?))
    }
}

fn grade(verdict: EvalGradeVerdict, reason: &str) -> Vec<EvalGrade> {
    vec![EvalGrade::new("done".to_owned(), verdict, reason.to_owned())]
}

fn grading(give: impl Fn(&EvalTrialState) -> Option<Vec<EvalGrade>> + 'static) -> GradeTrial {
    Rc::new(move |trial, _| {
        let grades = give(&trial);
        Box::pin(async move { Ok(grades) })
    })
}

fn pass() -> Option<Vec<EvalGrade>> {
    Some(grade(EvalGradeVerdict::Pass, "it ended in success"))
}

fn signals(cancel: Option<&AbortController>, stop: Option<&AbortController>) -> TrialSignals {
    TrialSignals {
        cancel: cancel.map_or_else(AbortSignal::never, AbortController::signal),
        stop: stop.map(AbortController::signal),
    }
}

async fn go(journal: &Rc<Journal>, runs: &Rc<Runs>) -> Result<ExperimentState> {
    go_with(journal, runs, grading(|_| pass()), signals(None, None)).await
}

async fn go_with(
    journal: &Rc<Journal>,
    runs: &Rc<Runs>,
    grade: GradeTrial,
    signals: TrialSignals,
) -> Result<ExperimentState> {
    let options = ExperimentRunnerOptions {
        journal: journal.clone(),
        runs: runs.clone(),
        grade,
        signals,
    };
    run_experiment(options).await
}

async fn until_aborted(signal: AbortSignal) -> Result<TrialEnd> {
    signal.wait().await;
    Ok(TrialEnd {
        usage: Some(EvalUsage::new(false)),
        ..TrialStop::Unknown(None).into()
    })
}

fn costing(amount: f64, stop: TrialStop) -> TrialEnd {
    let mut usage = EvalUsage::new(true);
    usage.costs.push(Cost {
        currency: "USD".to_owned(),
        amount,
    });
    TrialEnd {
        usage: Some(usage),
        ..stop.into()
    }
}

fn ended(state: &ExperimentState) -> Option<Outcome> {
    state.ended.as_ref().map(|ended| ended.outcome)
}

fn all_graded(state: &ExperimentState) -> bool {
    let graded = |trial: &EvalTrialState| trial.status == Some(Status::Finished) && trial.round == 1;
    state.trials.iter().all(graded)
}

fn planned(journal: &Journal) -> Vec<String> {
    let plan = plan_eval_trials(&journal.suite);
    plan.into_iter().map(|trial| trial.trial_id).collect()
}

#[tokio::test(flavor = "local")]
async fn runs_every_trial_once_in_plan_order_grades_each_and_ends() {
    let journal = Journal::new(suite_of("", 2));
    let runs = Runs::passing();
    let state = go(&journal, &runs).await.unwrap();
    assert_eq!(*runs.driven.borrow(), planned(&journal));
    assert!(all_graded(&state));
    assert_eq!(ended(&state), Some(Outcome::Completed));
    assert_eq!(runs.most.get(), 1);
}

#[tokio::test(flavor = "local")]
async fn runs_as_many_at_once_as_the_suite_allows_and_no_more() {
    let runs = Runs::passing();
    go(&Journal::new(suite_of("concurrency: 3", 3)), &runs).await.unwrap();
    assert_eq!((runs.most.get(), runs.made()), (3, 12));
}

#[tokio::test(flavor = "local")]
async fn does_nothing_to_an_experiment_that_has_ended() {
    let journal = Journal::new(suite_of("", 1));
    go(&journal, &Runs::passing()).await.unwrap();
    let runs = Runs::passing();
    let before = journal.types().len();
    go(&journal, &runs).await.unwrap();
    assert_eq!((runs.made(), journal.types().len()), (0, before));
}

#[tokio::test(flavor = "local")]
async fn tries_one_that_never_ran_properly_once_more_as_a_new_run() {
    let journal = Journal::new(suite_of("", 1));
    let runs = Runs::ending(|id, time| match (id, time) {
        ("a.old.1", 1) => TrialStop::NotRun(Some("not signed\nin".to_owned())).into(),
        _ => success(),
    });
    let state = go(&journal, &runs).await.unwrap();
    let first = &state.trials[0];
    assert_eq!(
        (first.attempt, first.status, first.round),
        (2, Some(Status::Finished), 1)
    );
    let started = journal.started();
    let ids: HashSet<_> = started
        .iter()
        .filter(|e| e.trial_id == "a.old.1")
        .map(|e| &e.run_id)
        .collect();
    assert_eq!(ids.len(), 2);
    let events = journal.events.borrow();
    let reason = events.iter().find_map(|event| match event {
        EvalEvent::TrialFinished(finished) => finished.reason.as_deref(),
        _ => None,
    });
    assert_eq!(reason, Some("not signed in"));
}

#[tokio::test(flavor = "local")]
async fn stops_at_two_attempts_and_still_completes_the_experiment() {
    let runs = Runs::ending(|id, _| match id {
        "a.old.1" => TrialStop::NotRun(None).into(),
        _ => success(),
    });
    let state = go(&Journal::new(suite_of("", 1)), &runs).await.unwrap();
    assert_eq!(runs.times("a.old.1"), 2);
    let first = &state.trials[0];
    assert_eq!((first.status, first.round), (Some(Status::NotRun), 0));
    assert_eq!(first.reason.as_deref(), Some("no reason was given"));
    assert_eq!(ended(&state), Some(Outcome::Completed));
}

#[tokio::test(flavor = "local")]
async fn keeps_a_run_that_failed_by_its_own_doing_as_a_result_with_how_it_ended() {
    let runs = Runs::ending(|_, _| TrialStop::Finished(EvalTrialOutcome::Failure).into());
    let state = go(&Journal::new(suite_of("", 1)), &runs).await.unwrap();
    assert_eq!(runs.made(), 4);
    assert!(all_graded(&state));
    assert!(
        state
            .trials
            .iter()
            .all(|trial| trial.outcome == Some(EvalTrialOutcome::Failure))
    );
}

#[tokio::test(flavor = "local")]
async fn does_not_repeat_one_that_broke_without_saying_whether_it_ran() {
    let runs = Runs::scripted(|id, _, _| {
        let broke = id == "a.old.1";
        Box::pin(async move {
            if broke {
                Err(OrreryError::plain("socket closed"))
            } else {
                Ok(success())
            }
        })
    });
    let state = go(&Journal::new(suite_of("", 1)), &runs).await.unwrap();
    assert_eq!(runs.times("a.old.1"), 1);
    assert_eq!(state.trials[0].status, Some(Status::Unknown));
    assert_eq!(state.trials[0].reason.as_deref(), Some("socket closed"));
}

#[tokio::test(flavor = "local")]
async fn neither_grades_nor_repeats_one_that_needs_a_person() {
    let runs = Runs::ending(|_, _| TrialStop::NeedsPerson(Some("it asked to run a command".to_owned())).into());
    let journal = Journal::new(suite_of("", 1));
    go(&journal, &runs).await.unwrap();
    assert_eq!(runs.driven.borrow().len(), 4);
    assert_eq!(journal.graded(), 0);
}

#[tokio::test(flavor = "local")]
async fn stops_one_at_its_time_limit_and_goes_on() {
    let runs = Runs::scripted(|id, signal, _| match id {
        "a.old.1" => Box::pin(until_aborted(signal)),
        _ => Box::pin(async { Ok(success()) }),
    });
    let state = go(&Journal::new(suite_of("trialTimeoutMs: 20", 1)), &runs)
        .await
        .unwrap();
    let statuses: Vec<_> = state.trials.iter().map(|trial| trial.status.unwrap()).collect();
    assert_eq!(
        statuses,
        [Status::TimedOut, Status::Finished, Status::Finished, Status::Finished]
    );
    assert_eq!(state.trials[0].reason.as_deref(), Some("still running after 20 ms"));
    assert_eq!(ended(&state), Some(Outcome::Completed));
}

#[tokio::test(flavor = "local")]
async fn starts_nothing_once_reported_cost_reaches_the_limit_and_keeps_what_was_running() {
    let runs = Runs::ending(|_, _| costing(1.0, TrialStop::Finished(EvalTrialOutcome::Success)));
    let state = go(&Journal::new(suite_of("maxCostUsd: 2", 5)), &runs).await.unwrap();
    assert_eq!(runs.made(), 2);
    assert_eq!(ended(&state), Some(Outcome::CostLimit));
    assert_eq!(
        state.ended.as_ref().unwrap().reason.as_deref(),
        Some("agents reported 2.00 USD, at or over the limit of 2")
    );
    assert_eq!(state.trials.iter().filter(|trial| trial.round == 1).count(), 2);
}

#[tokio::test(flavor = "local")]
async fn counts_what_a_failed_attempt_spent() {
    let runs = Runs::ending(|_, _| costing(2.0, TrialStop::NotRun(None)));
    let state = go(&Journal::new(suite_of("maxCostUsd: 2", 1)), &runs).await.unwrap();
    assert_eq!(runs.made(), 1);
    assert_eq!(ended(&state), Some(Outcome::CostLimit));
}

#[tokio::test(flavor = "local")]
async fn cancels_what_is_running_and_starts_nothing_more() {
    let cancel = AbortController::new();
    let runs = Runs::scripted({
        let cancel = cancel.clone();
        move |_, signal, _| {
            let cancel = cancel.clone();
            orrery_base::spawn(async move {
                next_turn().await;
                cancel.abort_default();
            });
            Box::pin(until_aborted(signal))
        }
    });
    let journal = Journal::new(suite_of("concurrency: 2", 3));
    let state = go_with(&journal, &runs, grading(|_| pass()), signals(Some(&cancel), None))
        .await
        .unwrap();
    assert_eq!((runs.made(), runs.running.get()), (2, 0));
    let cancelled = state
        .trials
        .iter()
        .filter(|trial| trial.status == Some(Status::Cancelled));
    assert_eq!(cancelled.count(), 2);
    assert_eq!(ended(&state), Some(Outcome::Cancelled));
}

#[tokio::test(flavor = "local")]
async fn stops_at_a_cancel_another_process_recorded_starting_nothing_after_it() {
    let journal = Journal::new(suite_of("concurrency: 1", 1));
    let actor = MutationActor::new("p".to_owned());
    // Recorded just before the second trial would start.
    let starts = Cell::new(0);
    *journal.before.borrow_mut() = Box::new({
        let actor = actor.clone();
        move |journal, event| {
            if matches!(event, EvalEventInput::TrialStarted { .. }) && starts.replace(starts.get() + 1) == 1 {
                journal.keep(&EvalEventInput::ExperimentCancelling { actor: actor.clone() })?;
            }
            Ok(())
        }
    });
    let state = go(&journal, &Runs::passing()).await.unwrap();
    assert_eq!(ended(&state), Some(Outcome::Cancelled));
    let events = journal.events.borrow();
    let Some(EvalEvent::ExperimentEnded(end)) = events.last() else {
        panic!("the experiment has not ended")
    };
    assert_eq!(end.actor, Some(actor));
    drop(events);
    assert_eq!(journal.started().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn leaves_an_experiment_open_when_orrery_stops_and_continues_the_same_run_after() {
    let journal = Journal::new(suite_of("", 1));
    let stop = AbortController::new();
    let runs = Runs::scripted({
        let stop = stop.clone();
        move |id, signal, time| {
            if id != "b.new.1" || time > 1 {
                return Box::pin(async { Ok(success()) });
            }
            stop.abort_default();
            Box::pin(until_aborted(signal))
        }
    });
    let left = go_with(&journal, &runs, grading(|_| pass()), signals(None, Some(&stop)))
        .await
        .unwrap();
    assert_eq!(left.ended, None);
    let state = go(&journal, &runs).await.unwrap();
    assert_eq!(ended(&state), Some(Outcome::Completed));
    assert_eq!(runs.made(), 4);
}

#[tokio::test(flavor = "local")]
async fn stopped_while_grading_it_records_no_grade_and_no_end_and_the_next_start_grades_without_running_again() {
    let journal = Journal::new(suite_of("concurrency: 1", 1));
    let runs = Runs::passing();
    let stop = AbortController::new();
    let stopping = grading({
        let stop = stop.clone();
        move |_| {
            stop.abort_default();
            None
        }
    });
    let state = go_with(&journal, &runs, stopping, signals(None, Some(&stop)))
        .await
        .unwrap();
    let first = &state.trials[0];
    assert_eq!((first.status, first.round), (Some(Status::Finished), 0));
    assert_eq!((state.ended, journal.graded()), (None, 0));

    let after = go(&journal, &runs).await.unwrap();
    assert_eq!(ended(&after), Some(Outcome::Completed));
    assert_eq!((journal.graded(), runs.times("a.old.1")), (4, 1));
}

#[tokio::test(flavor = "local")]
async fn does_not_end_the_experiment_when_the_last_trial_is_the_one_left_ungraded() {
    let journal = Journal::new(suite_of("concurrency: 1", 1));
    let last = journal.now().trials.last().unwrap().plan.trial_id.clone();
    let stop = AbortController::new();
    let stopping = grading({
        let stop = stop.clone();
        move |trial| {
            if trial.plan.trial_id != last {
                return pass();
            }
            stop.abort_default();
            None
        }
    });
    let state = go_with(&journal, &Runs::passing(), stopping, signals(None, Some(&stop)))
        .await
        .unwrap();
    assert!(state.trials.iter().all(|trial| trial.status == Some(Status::Finished)));
    assert_eq!(state.ended, None);
}

/// Each trial writes three events and the experiment one more.
const WRITES: usize = 4 * 3 + 1;

#[tokio::test(flavor = "local")]
async fn a_crash_at_any_write_starts_no_trial_twice_and_loses_none() {
    // After a write is where a start is recorded and its run does not exist yet.
    let crashes = (0..WRITES)
        .map(|n| (true, n))
        .chain((0..WRITES - 1).map(|n| (false, n)));
    for (before, n) in crashes {
        let journal = Journal::new(suite_of("", 1));
        let runs = Runs::passing();
        let hook = if before { &journal.before } else { &journal.after };
        let seen = Cell::new(0);
        *hook.borrow_mut() = Box::new(move |_, _| {
            if seen.replace(seen.get() + 1) >= n {
                return Err(OrreryError::plain("the process died"));
            }
            Ok(())
        });
        let died = go(&journal, &runs).await.unwrap_err();
        assert_eq!(died.message(), "the process died");
        *hook.borrow_mut() = Box::new(|_, _| Ok(()));
        let state = go(&journal, &runs).await.unwrap();
        assert_eq!(ended(&state), Some(Outcome::Completed), "{before} {n}");
        assert!(all_graded(&state), "{before} {n}");
        let mut made: Vec<_> = runs.made.borrow().iter().map(|(trial, _)| trial.clone()).collect();
        let mut plan = planned(&journal);
        made.sort();
        plan.sort();
        assert_eq!(made, plan, "{before} {n}");
    }
}

#[tokio::test(flavor = "local")]
async fn records_a_start_that_was_cut_off_part_way_as_unknown_and_never_repeats_it() {
    let journal = Journal::new(suite_of("", 1));
    let cut = EvalEventInput::TrialStarted {
        trial_id: "a.old.1".to_owned(),
        attempt: 1,
        run_id: "run_cut".to_owned(),
    };
    journal.append(cut).await.unwrap();
    let runs = Runs::passing();
    runs.partial.borrow_mut().insert("run_cut".to_owned());
    let state = go(&journal, &runs).await.unwrap();
    assert_eq!(state.trials[0].status, Some(Status::Unknown));
    assert_eq!(runs.times("a.old.1"), 0);
    assert_eq!(ended(&state), Some(Outcome::Completed));
}

#[tokio::test(flavor = "local")]
async fn grading_again_adds_a_round_and_runs_nothing() {
    let journal = Journal::new(suite_of("", 1));
    go(&journal, &Runs::passing()).await.unwrap();
    let harsher = grading(|_| Some(grade(EvalGradeVerdict::Fail, "on reflection")));
    let state = regrade_trial(&*journal, "a.old.1", &harsher, signals(None, None))
        .await
        .unwrap();
    let first = &state.trials[0];
    assert_eq!((first.round, first.grades[0].verdict), (2, EvalGradeVerdict::Fail));
    assert_eq!(journal.graded(), 5);
}
