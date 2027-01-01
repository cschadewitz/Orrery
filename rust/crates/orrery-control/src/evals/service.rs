//! The daemon's experiments (#2474, incubating flag `evals`; docs/adr/0017-evals.md): the answers to
//! the `evals.*` methods, and what keeps an experiment going when nobody is connected.
//!
//! The journal says how far an experiment is and the runner (#2471) takes it from there, so the
//! daemon holds only which ones it is running. When it starts, and every few seconds after, it picks
//! up those that have not ended.
//!
//! An experiment runs on the authority of the credential that started it, as any run does. It is
//! asked for again before each trial: once the credential is revoked, expired or narrowed, the trials
//! under way finish and no more start. The experiment is then held, not ended, and goes on when the
//! authority is back. The same happens when an update is waiting for the daemon to become idle.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::{LocalBoxFuture, join_all};
use indexmap::{IndexMap, IndexSet};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::{Announce, ChangeFeed, Permission, Principal};
use orrery_base::{
    AbortController, AbortSignal, Clock as _, ErrorCode, Interval, Json, Listeners, OrreryError, Promise, Result,
    SystemClock, Timeout, caught, json, node_path,
};
use orrery_core::evals::{
    EvalEventInput, EvalJudgeAsk, EvalJudgeAskOptions, EvalPatternProgram, EvalSuiteFile, EvalValidationContext,
    ExperimentFold, ExperimentRefusal, eval_suite_revision, eval_trial_count, experiment_refusal, load_eval_suites,
    validate_eval_suite,
};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::util::hash::sha256;
use orrery_engine::evals::experiment::{
    EvalEngine, EvalGenerations, EvalJudges, PreparedExperiment, cancel_eval_experiment, create_experiment,
    prepare_experiment, regrade_eval_trial, run_eval_experiment,
};
use orrery_engine::evals::runner::TrialSignals;
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{stringify, to_value};
use orrery_js::string::compare;
use orrery_model::evals::{EvalTrialVerdict, ExperimentState};
use orrery_model::workflow::ValidationResult;
use orrery_model::{
    AgentSelector, EvalEvent, EvalSuite, EvalTarget, EvalTrialStatus, MutationActor, WorkflowDefinition,
};
use orrery_protocol::errors::ProtocolOnlyErrorCode;
use orrery_protocol::evals::{
    EVALS_EXPERIMENTS_LIMIT_DEFAULT, EVALS_PAGE_MAX_BYTES, EVALS_SUITES_LIMIT_DEFAULT, EVALS_TRIALS_LIMIT_DEFAULT,
    EvalExperimentSummaryView, EvalExperimentSummaryViewRegrading, EvalExperimentSummaryViewRegradingState,
    EvalHeldReason, EvalJudgeView, EvalTrialView, EvalsExperimentsGetResult,
    EvalsExperimentsGetResultExperimentVariants, EvalsExperimentsListParams, EvalsExperimentsListResult,
    EvalsPlanResult, EvalsPlanResultVariants, EvalsRegradeParams, EvalsStartParams, EvalsSuitesListParams,
    EvalsSuitesListResult, EvalsTrialsListParams, EvalsTrialsListParamsVerdict, EvalsTrialsListResult,
    ExperimentResult,
};
use orrery_protocol::subscriptions::NotificationMethod;
use orrery_run::generation::GenerationMaterial;
use orrery_run::live_input::ExecutionActivityReason;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, run_lease_resource};
use orrery_store::{ExperimentAppend, ExperimentJournal, Lease, lapsed, owns_lease};
use serde::Serialize;

use super::access::{
    CurrentPrincipal, EvalsCaller, experiment_workflows, may_read_experiment, may_run_experiment, names_its_workflows,
    suite_workflows,
};
use super::views::{
    ExperimentActivity, can_compare, problems, report_view, suite_view, summary_view, trial_view, variant_views,
    verdicts_of,
};
use crate::faults::{fault, merged, recast};

/// How often a held experiment is looked at again.
const TICK_MS: u64 = 5_000;
/// How long `evals.cancel` waits for the trials under way to stop before it answers.
const CANCEL_WAIT: Duration = Duration::from_secs(10);
/// How long a closing daemon waits for a judge that is still answering. Its trial is graded at the next start.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Changes to one experiment within this time are told once.
const CHANGE_MS: u64 = 500;
/// Journals one `evals.experiments.list` reads at most, for a caller who may see few of them.
const LIST_READS: usize = 200;

/// What `orrery serve` gives the daemon to run experiments with.
#[derive(Clone)]
pub struct EvalsSource {
    pub orchestrator: Rc<Orchestrator>,
    pub generations: Rc<dyn EvalGenerations>,
    pub journal: Rc<dyn ExperimentJournal>,
    /// The configuration's directory, whose `evals/` holds the suites.
    pub config_dir: String,
    /// False leaves experiments that had not ended alone until somebody starts them again: for a daemon
    /// whose recovery has to be asked for.
    pub pick_up: bool,
    pub judge: EvalJudges,
    /// The program that tries the patterns of `text` graders: the daemon itself.
    pub patterns: Option<EvalPatternProgram>,
    /// Test seam.
    pub tick_ms: Option<u64>,
}

/// What the daemon itself knows, which experiments depend on.
pub struct EvalsHost {
    /// False on a `--read-only` daemon: it answers the reads and runs nothing.
    pub writable: bool,
    pub current: CurrentPrincipal,
    /// Record, durably, whose run a run is. A daemon with sign-in executes no run without an owner.
    pub attribute_run: Rc<dyn Fn(String, String) -> LocalBoxFuture<'static, Result<()>>>,
    /// Whether the daemon has stopped taking new work.
    pub admission_closed: Rc<dyn Fn() -> Result<bool>>,
}

struct Loaded {
    state: ExperimentState,
    /// Who started it. Every trial is their run.
    actor: Option<MutationActor>,
}

impl Loaded {
    fn owner(&self) -> Option<&str> {
        self.actor.as_ref().map(|actor| actor.principal_id.as_str())
    }
}

struct Change {
    experiment_id: String,
    at: String,
    loaded: Rc<Loaded>,
}

/// One experiment this daemon is working on.
#[derive(Clone)]
struct Driver {
    cancel: AbortController,
    settled: Promise<()>,
    /// Trials left to grade again; `None` while its trials are run.
    regrading: Option<Rc<Cell<usize>>>,
}

/// Given out of the runner when no further trial may start. The journal has nothing of it.
#[derive(Debug)]
struct Held;

impl fmt::Display for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("held")
    }
}

impl std::error::Error for Held {}

fn held() -> OrreryError {
    OrreryError::foreign(Held)
}

fn refused(reason: impl Serialize, message: impl AsRef<str>, details: Json) -> OrreryError {
    let details = merged(json!({ "reason": reason }), details.as_object());
    OrreryError::new(ErrorCode::ExperimentInvalid, message).with_details(details)
}

fn require_workflows(state: &ExperimentState) -> Result<()> {
    if names_its_workflows(state) {
        return Ok(());
    }
    let message = "the experiment's record does not say which workflows it runs, so nothing more is run";
    let details = json!({ "experimentId": state.experiment_id });
    Err(refused("workflows", message, details))
}

/// The one answer for an experiment that does not exist and for one the caller may not see.
fn missing(experiment_id: &str) -> OrreryError {
    let message = format!("there is no experiment {experiment_id}");
    refused(
        ExperimentRefusal::Missing,
        message,
        json!({ "experimentId": experiment_id }),
    )
}

fn no_suite(suite_id: &str) -> OrreryError {
    let message = format!("there is no suite \"{suite_id}\" in evals/");
    OrreryError::new(ErrorCode::EvalInvalid, message).with_details(json!({
        "issues": [{ "path": "", "message": "no such suite" }],
        "reason": "missing",
    }))
}

fn run_state(message: &str, experiment_id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "experimentId": experiment_id }))
}

/// The first rows that fit one answer: at least one, so that every page gets on.
fn page<T: Serialize>(rows: impl IntoIterator<Item = Result<T>>, limit: usize) -> Result<Vec<T>> {
    let mut used = 0;
    let mut kept = Vec::new();
    for row in rows {
        let row = row?;
        used += stringify(&row).len() + 1;
        if kept.len() == limit || (!kept.is_empty() && used > EVALS_PAGE_MAX_BYTES as usize - 1024) {
            break;
        }
        kept.push(row);
    }
    Ok(kept)
}

/// The rows an answer holds at most. The method's schema has bounded what was asked for.
fn limit(asked: Option<i64>, default: i64) -> usize {
    usize::try_from(asked.unwrap_or(default)).unwrap_or(usize::MAX)
}

/// What a start would run, as it was shown and as it is now.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    suite_id: String,
    suite_revision: String,
    trials: i64,
    plan_revision: String,
}

#[derive(Clone)]
pub struct EvalsService(Rc<State>);

struct State {
    source: EvalsSource,
    host: EvalsHost,
    /// Experiments that had not ended when last seen.
    open: RefCell<IndexSet<String>>,
    drivers: RefCell<IndexMap<String, Driver>>,
    /// Those whose running or grading broke, until somebody asks for it again.
    broken: RefCell<HashSet<String>>,
    /// Those cancelled here that have not ended yet. The journal is what says so for good.
    cancels: RefCell<HashSet<String>>,
    regrades_failed: RefCell<HashMap<String, usize>>,
    listeners: Listeners<Change>,
    telling: RefCell<HashMap<String, Timeout>>,
    stop: AbortController,
    timer: RefCell<Option<Interval>>,
    looking: RefCell<Option<Promise<()>>>,
}

impl EvalsService {
    pub fn new(source: EvalsSource, host: EvalsHost) -> Self {
        EvalsService(Rc::new(State {
            source,
            host,
            open: RefCell::default(),
            drivers: RefCell::default(),
            broken: RefCell::default(),
            cancels: RefCell::default(),
            regrades_failed: RefCell::default(),
            listeners: Listeners::new(),
            telling: RefCell::default(),
            stop: AbortController::new(),
            timer: RefCell::default(),
            looking: RefCell::default(),
        }))
    }

    pub fn writable(&self) -> bool {
        self.0.host.writable
    }

    fn stopped(&self) -> bool {
        self.0.stop.signal().aborted()
    }

    fn journal(&self) -> &Rc<dyn ExperimentJournal> {
        &self.0.source.journal
    }

    /// Pick up what had not ended, now and every few seconds.
    pub fn start(&self) {
        if !self.writable() || self.0.timer.borrow().is_some() || self.stopped() {
            return;
        }
        let me = self.clone();
        // It begins with the next turn, so what it takes out of `looking` is itself.
        let first = Promise::spawn(async move {
            if me.0.source.pick_up {
                me.find_open().await;
            }
            me.0.looking.take();
            if !me.stopped() {
                me.look();
            }
        });
        *self.0.looking.borrow_mut() = Some(first);
        let me = Rc::downgrade(&self.0);
        let timer = Interval::new(self.0.source.tick_ms.unwrap_or(TICK_MS), move || {
            if let Some(state) = me.upgrade() {
                EvalsService(state).look();
            }
        });
        *self.0.timer.borrow_mut() = Some(timer);
    }

    /// Look at the open ones again, unless that is being done.
    fn look(&self) {
        let mut looking = self.0.looking.borrow_mut();
        if looking.is_none() {
            let me = self.clone();
            *looking = Some(Promise::spawn(async move {
                me.pick_up().await;
                me.0.looking.take();
            }));
        }
    }

    /// Start no more trials and leave those under way as they are, for the next start. Called before
    /// the daemon ends their authority, which would otherwise look like something the trials did.
    pub async fn close(&self) {
        self.0.stop.abort_default();
        self.0.timer.take();
        self.0.telling.take();
        let looking = self.0.looking.borrow().clone();
        if let Some(looking) = looking {
            looking.await;
        }
        let working: Vec<_> = self
            .0
            .drivers
            .borrow()
            .values()
            .map(|driver| driver.settled.clone())
            .collect();
        within(join_all(working), CLOSE_WAIT).await;
    }

    // Reads.

    pub async fn suites(&self, params: EvalsSuitesListParams, caller: &EvalsCaller) -> Result<EvalsSuitesListResult> {
        let mut found = Vec::new();
        for file in load_eval_suites(&self.0.source.config_dir)? {
            // What a file that is no suite would run is not known, so only someone who may see it all is told.
            let told = match &file.suite {
                Ok(suite) => caller.reads(&suite_workflows(suite), Some(&caller.actor.principal_id))?,
                Err(_) => caller.reads_all()?,
            };
            let name = node_path::basename(&file.file).to_owned();
            let after = |cursor: &String| compare(&name, cursor) == Ordering::Greater;
            if told && params.cursor.as_ref().is_none_or(after) {
                found.push((name, file));
            }
        }
        found.sort_by(|(a, _), (b, _)| compare(a, b));
        let limit = limit(params.limit, EVALS_SUITES_LIMIT_DEFAULT);
        let shown = || found.iter().take(limit).map(|(_, file)| file);
        let checker = self
            .checker(shown().filter_map(|file| file.suite.as_ref().ok()))
            .await?;
        let suites = page(
            shown().map(|file| suite_view(file, |suite| checker.check(suite))),
            limit,
        )?;
        let more = suites.len() < found.len();
        Ok(EvalsSuitesListResult {
            next_cursor: suites.last().filter(|_| more).map(|last| last.file.clone()),
            suites,
        })
    }

    pub async fn experiments(
        &self,
        params: EvalsExperimentsListParams,
        caller: &EvalsCaller,
    ) -> Result<EvalsExperimentsListResult> {
        let limit = limit(params.limit, EVALS_EXPERIMENTS_LIMIT_DEFAULT);
        let mut ids = self.journal().list().await?;
        ids.reverse();
        ids.retain(|id| {
            let before = |cursor: &String| compare(id, cursor) == Ordering::Less;
            params.cursor.as_ref().is_none_or(before)
        });
        let mut experiments = Vec::new();
        let mut unreadable = Vec::new();
        let mut read = 0;
        for id in &ids {
            if experiments.len() == limit || read == LIST_READS {
                break;
            }
            read += 1;
            let loaded = match self.load(id).await {
                Ok(loaded) => loaded,
                Err(error) if experiment_refusal(&error) == Some(ExperimentRefusal::Damaged) => {
                    if caller.reads_all()? {
                        unreadable.push(id.clone());
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            let Some(loaded) = loaded else { continue };
            if !visible(&loaded, caller)? {
                continue;
            }
            if params
                .suite_id
                .as_ref()
                .is_some_and(|suite_id| loaded.state.suite.id != *suite_id)
            {
                continue;
            }
            experiments.push(self.summary(&loaded).await?);
        }
        let more = read < ids.len();
        Ok(EvalsExperimentsListResult {
            next_cursor: read
                .checked_sub(1)
                .filter(|_| more)
                .and_then(|last| ids.get(last).cloned()),
            ..EvalsExperimentsListResult::new(experiments, unreadable)
        })
    }

    pub async fn experiment(&self, experiment_id: &str, caller: &EvalsCaller) -> Result<EvalsExperimentsGetResult> {
        let loaded = self.require(experiment_id, caller).await?;
        let ExperimentState { suite, pins, .. } = &loaded.state;
        let variants: Vec<EvalsExperimentsGetResultExperimentVariants> = variant_views(suite, &pins.workflows)?;
        let more = json!({
            "target": to_value(&suite.target),
            "variants": to_value(&variants),
            "limits": to_value(&suite.limits),
        });
        let summary = self.summary(&loaded).await?;
        Ok(EvalsExperimentsGetResult {
            experiment: recast(&merged(to_value(&summary), more.as_object()))?,
            report: report_view(&loaded.state)?,
        })
    }

    pub async fn trials(&self, params: EvalsTrialsListParams, caller: &EvalsCaller) -> Result<EvalsTrialsListResult> {
        let loaded = self.require(&params.experiment_id, caller).await?;
        let state = &loaded.state;
        let verdict_of = verdicts_of(state);
        let start = match &params.cursor {
            None => 0,
            Some(cursor) => match state.trials.iter().position(|trial| trial.plan.trial_id == *cursor) {
                Some(at) => at + 1,
                None => {
                    let experiment_id = &params.experiment_id;
                    let message = format!("experiment {experiment_id} has no trial {cursor}");
                    let details = json!({ "experimentId": experiment_id, "trialId": cursor });
                    return Err(refused(ExperimentRefusal::Trial, message, details));
                }
            },
        };
        let reasons = caller.holds(Permission::ArtifactsRead)?;
        let matching: Vec<_> = state
            .trials
            .iter()
            .enumerate()
            .map(|(index, trial)| (index, trial, verdict_of(trial)))
            .filter(|(_, trial, verdict)| {
                params.case_id.as_ref().is_none_or(|id| trial.plan.case_id == *id)
                    && params.variant_id.as_ref().is_none_or(|id| trial.plan.variant_id == *id)
                    && params.verdict.is_none_or(|wanted| wanted == filter_of(*verdict))
            })
            .collect();
        let rest = || matching.iter().filter(|(index, ..)| *index >= start);
        let limit = limit(params.limit, EVALS_TRIALS_LIMIT_DEFAULT);
        let views = rest().take(limit);
        let trials: Vec<EvalTrialView> = page(
            views.map(|(_, trial, verdict)| trial_view(state, trial, *verdict, reasons)),
            limit,
        )?;
        let more = trials.len() < rest().count();
        Ok(EvalsTrialsListResult {
            total: matching.len() as i64,
            next_cursor: trials.last().filter(|_| more).map(|last| last.trial_id.clone()),
            trials,
        })
    }

    // Writes.

    pub async fn plan(&self, suite_id: &str, caller: &EvalsCaller) -> Result<EvalsPlanResult> {
        let (prepared, shown) = self.prepare(suite_id, caller).await?;
        let PreparedExperiment { suite, pins, .. } = &prepared;
        let ValidationResult { warnings, .. } = self.checker([suite]).await?.check(suite)?;
        let variants: Vec<EvalsPlanResultVariants> = variant_views(suite, &pins.workflows)?;
        Ok(EvalsPlanResult {
            suite_name: suite.name.clone(),
            ..EvalsPlanResult::new(
                new_id(IdPrefix::Experiment),
                shown.suite_id,
                shown.suite_revision,
                shown.trials,
                shown.plan_revision,
                suite.target.clone(),
                suite.cases.len() as i64,
                suite.repeats,
                variants,
                recast(&suite.workspace)?,
                suite.limits.clone(),
                judge_views(&prepared),
                can_compare(suite)?,
                problems(&warnings),
            )
        })
    }

    pub async fn begin(&self, params: EvalsStartParams, caller: &EvalsCaller) -> Result<ExperimentResult> {
        let experiment_id = &params.experiment_id;
        caller.require_person()?;
        let activity = self.0.source.orchestrator.runtime_activity.get();
        let _busy = match activity {
            Some(activity) => Some(activity.enter(ExecutionActivityReason::Dispatch, true)?),
            None => None,
        };
        if let Some(before) = self.load(experiment_id).await? {
            return self.again(before, &params, caller).await;
        }
        let (prepared, shown) = self.prepare(&params.suite_id, caller).await?;
        let changed: Vec<&str> = [
            ("suiteRevision", params.suite_revision != shown.suite_revision),
            ("trials", params.trials != shown.trials),
            ("planRevision", params.plan_revision != shown.plan_revision),
        ]
        .into_iter()
        .filter_map(|(what, changed)| changed.then_some(what))
        .collect();
        if !changed.is_empty() {
            let message =
                "what this would run has changed since it was shown; look at the plan again. Nothing was started";
            let details = merged(json!({ "changed": changed }), to_value(&shown).as_object());
            return Err(OrreryError::new(ErrorCode::RevisionStale, message).with_details(details));
        }
        // The last look at the caller's authority, with nothing awaited between it and the record.
        caller.require_run(&suite_workflows(&prepared.suite))?;
        let created = create_experiment(&self.plain_engine(), prepared, Some(experiment_id.clone())).await;
        if let Err(error) = created {
            // Another call with this id was first.
            if experiment_refusal(&error) == Some(ExperimentRefusal::Exists)
                && let Some(first) = self.load(experiment_id).await?
            {
                return self.again(first, &params, caller).await;
            }
            return Err(error);
        }
        let made = self.reload(experiment_id).await?;
        self.run(&made)?;
        self.answer(&made).await
    }

    pub async fn cancel(&self, experiment_id: &str, caller: &EvalsCaller) -> Result<ExperimentResult> {
        caller.require_person()?;
        let loaded = self.require(experiment_id, caller).await?;
        let at = self.driver(experiment_id);
        if loaded.state.ended.is_some() {
            if let Some(driver) = at {
                driver.cancel.abort_default();
                driver.settled.await;
            }
            return self.answer(&loaded).await;
        }
        // Recorded before it is answered: from here no trial starts, in any process or after a restart.
        if let Err(error) = cancel_eval_experiment(self.journal(), experiment_id, caller.actor.clone()).await {
            if experiment_refusal(&error) != Some(ExperimentRefusal::Ended) {
                return Err(error);
            }
            let loaded = self.reload(experiment_id).await?;
            return self.answer(&loaded).await;
        }
        self.0.cancels.borrow_mut().insert(experiment_id.to_owned());
        self.0.open.borrow_mut().insert(experiment_id.to_owned());
        self.0.broken.borrow_mut().remove(experiment_id);
        self.changed(&loaded);
        if let Some(driver) = self.driver(experiment_id) {
            driver.cancel.abort_default();
        } else if !self.elsewhere(&loaded.state).await? {
            // The process that has it ends it; if that one stops first, the next look here does.
            self.run(&loaded)?;
        }
        // One that was being held as it was cancelled has to be taken up once more to be ended.
        let ended = async {
            while let Some(driver) = self.driver(experiment_id) {
                driver.settled.await;
            }
        };
        within(ended, CANCEL_WAIT).await;
        let loaded = self.reload(experiment_id).await?;
        self.answer(&loaded).await
    }

    pub async fn regrade(&self, params: EvalsRegradeParams, caller: &EvalsCaller) -> Result<ExperimentResult> {
        let EvalsRegradeParams { experiment_id, trials } = params;
        caller.require_person()?;
        let loaded = self.require(&experiment_id, caller).await?;
        let state = &loaded.state;
        // Its judges and what they are sent were shown to whoever started it, and allowed by them alone.
        if loaded.owner() != Some(&caller.actor.principal_id) {
            return Err(auth_forbidden());
        }
        let busy = || match self.driver(&experiment_id) {
            Some(_) => Err(run_state(
                "the experiment is busy; wait until it is done",
                &experiment_id,
            )),
            None => Ok(()),
        };
        // Its end is recorded a moment before its driver lets go of it.
        if let Some(driver) = self.driver(&experiment_id)
            && state.ended.is_some()
            && driver.regrading.is_none()
        {
            driver.settled.await;
        }
        busy()?;
        if state.ended.is_none() {
            let message = "only an experiment that has ended can be graded again";
            return Err(run_state(message, &experiment_id));
        }
        if self.elsewhere(state).await? {
            return Err(fault(
                ProtocolOnlyErrorCode::RunLeasedElsewhere,
                "another Orrery process is working on this experiment",
                json!({ "experimentId": experiment_id }),
            ));
        }
        let wanted: IndexMap<String, i64> = trials.into_iter().map(|trial| (trial.trial_id, trial.round)).collect();
        for (trial_id, round) in &wanted {
            let trial = state.trials.iter().find(|trial| trial.plan.trial_id == *trial_id);
            let Some(trial) = trial.filter(|trial| trial.status == Some(EvalTrialStatus::Finished)) else {
                let message = format!("trial {trial_id} has nothing to grade: it did not finish");
                let details = json!({ "experimentId": experiment_id, "trialId": trial_id });
                return Err(refused(ExperimentRefusal::Trial, message, details));
            };
            if trial.round != *round {
                let message = format!("trial {trial_id} was graded since; nothing was graded again");
                let details = json!({ "experimentId": experiment_id, "trialId": trial_id, "round": trial.round });
                return Err(OrreryError::new(ErrorCode::RevisionStale, message).with_details(details));
            }
        }
        require_workflows(state)?;
        let workflows = experiment_workflows(state);
        caller.require_run(&workflows)?;
        busy()?;
        let caller = caller.clone();
        let authorize = Rc::new(move || caller.require_run(&workflows));
        self.grade_again(&loaded, wanted.into_keys().collect(), authorize)?;
        self.answer(&loaded).await
    }

    // Changes.

    /// The changes `viewer` may hear of, asked as each lands.
    pub fn changes_for(&self, viewer: Rc<dyn Fn() -> Option<Principal>>) -> ChangeFeed {
        let me = self.clone();
        Rc::new(move |announce: Announce| {
            let viewer = viewer.clone();
            me.0.listeners.subscribe(move |change: &Change| {
                let Loaded { state, .. } = &*change.loaded;
                let may =
                    |principal| may_read_experiment(&principal, &experiment_workflows(state), change.loaded.owner());
                if viewer().is_some_and(may) {
                    let params = json!({ "experimentId": change.experiment_id, "at": change.at });
                    announce(NotificationMethod::EvalsChanged, params);
                }
            })
        })
    }

    fn changed(&self, loaded: &Rc<Loaded>) {
        let experiment_id = &loaded.state.experiment_id;
        let mut telling = self.0.telling.borrow_mut();
        if self.stopped() || self.0.listeners.is_empty() || telling.contains_key(experiment_id) {
            return;
        }
        let (me, loaded, id) = (Rc::downgrade(&self.0), loaded.clone(), experiment_id.clone());
        let tell = move || {
            let Some(state) = me.upgrade() else { return };
            let told = state.telling.borrow_mut().remove(&id);
            drop(told);
            state.listeners.emit(&Change {
                experiment_id: id,
                at: SystemClock.iso_now(),
                loaded,
            });
        };
        telling.insert(experiment_id.clone(), Timeout::new(CHANGE_MS, tell));
    }

    // Running.

    async fn find_open(&self) {
        let ids = match self.journal().list().await {
            Ok(ids) => ids,
            Err(error) => {
                let message = "experiments that had not ended could not be looked for";
                return self.warn(message, json!({}), &error);
            }
        };
        for id in ids {
            if self.stopped() {
                return;
            }
            // A damaged journal is left as it is; the list says so.
            if let Ok(Some(loaded)) = self.load(&id).await
                && loaded.state.ended.is_none()
            {
                self.0.open.borrow_mut().insert(id);
            }
        }
    }

    async fn pick_up(&self) {
        let open: Vec<String> = self.0.open.borrow().iter().cloned().collect();
        for id in open {
            if self.stopped() {
                return;
            }
            let idle = self.0.open.borrow().contains(&id) && self.driver(&id).is_none();
            if !idle || self.0.broken.borrow().contains(&id) {
                continue;
            }
            if let Err(error) = self.pick_up_one(&id).await {
                let details = json!({ "experimentId": id });
                self.warn("an experiment could not be picked up", details, &error);
                self.0.broken.borrow_mut().insert(id);
            }
        }
    }

    async fn pick_up_one(&self, id: &str) -> Result<()> {
        let loaded = self.load(id).await?;
        let Some(loaded) = loaded.filter(|loaded| loaded.state.ended.is_none()) else {
            self.0.open.borrow_mut().shift_remove(id);
            return Ok(());
        };
        let free = match loaded.state.cancelling {
            Some(_) => !self.elsewhere(&loaded.state).await?,
            None => self.held_by(&loaded).await?.is_none(),
        };
        if free { self.run(&loaded) } else { Ok(()) }
    }

    /// Whether the credential it was started with allows its runs now.
    fn starter_may(&self, loaded: &Loaded) -> bool {
        let state = &loaded.state;
        let principal = loaded.actor.as_ref().and_then(|actor| (self.0.host.current)(actor));
        principal.is_some_and(|principal| {
            names_its_workflows(state) && may_run_experiment(&principal, &experiment_workflows(state))
        })
    }

    /// Why no trial of it may start now.
    fn refusal(&self, loaded: &Loaded) -> Result<Option<EvalHeldReason>> {
        if !names_its_workflows(&loaded.state) {
            return Ok(Some(EvalHeldReason::Stopped));
        }
        if !self.starter_may(loaded) {
            return Ok(Some(EvalHeldReason::StarterCredential));
        }
        Ok((self.0.host.admission_closed)()?.then_some(EvalHeldReason::Maintenance))
    }

    async fn held_by(&self, loaded: &Loaded) -> Result<Option<EvalHeldReason>> {
        let experiment_id = &loaded.state.experiment_id;
        if self.driver(experiment_id).is_some() {
            return Ok(None);
        }
        if self.elsewhere(&loaded.state).await? {
            return Ok(Some(EvalHeldReason::AnotherProcess));
        }
        if !self.writable() {
            return Ok(Some(EvalHeldReason::ReadOnly));
        }
        let picked = self.0.open.borrow().contains(experiment_id) && !self.0.broken.borrow().contains(experiment_id);
        let refusal = match loaded.state.cancelling {
            Some(_) => None,
            None => self.refusal(loaded)?,
        };
        Ok(refusal.or((!picked).then_some(EvalHeldReason::Stopped)))
    }

    /// Whether a live process other than this one is working on it, or still has a run of its trials.
    async fn elsewhere(&self, state: &ExperimentState) -> Result<bool> {
        if self.driver(&state.experiment_id).is_some() {
            return Ok(false);
        }
        let orchestrator = &self.0.source.orchestrator;
        let leases = &orchestrator.stores().leases;
        let live = |lease: &Lease| !lapsed(lease, SystemClock.now());
        let lease = leases.get(&format!("experiment:{}", state.experiment_id)).await?;
        if lease.is_some_and(|lease| live(&lease)) {
            return Ok(true);
        }
        for trial in &state.trials {
            let (Some(run_id), None) = (&trial.run_id, trial.status) else {
                continue;
            };
            let lease = leases.get(&run_lease_resource(run_id)).await?;
            if lease.is_some_and(|lease| !owns_lease(&lease, orchestrator.lease_holder()) && live(&lease)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Take an experiment as far as it goes, in the background. Every trial is its starter's run.
    fn run(&self, loaded: &Rc<Loaded>) -> Result<()> {
        let experiment_id = loaded.state.experiment_id.clone();
        let Some(actor) = loaded.actor.clone() else {
            return Ok(());
        };
        self.0.open.borrow_mut().insert(experiment_id.clone());
        self.0.broken.borrow_mut().remove(&experiment_id);
        let (me, own) = (self.clone(), loaded.clone());
        self.work(loaded, None, async move |cancel| {
            if me.0.cancels.borrow().contains(&experiment_id) {
                cancel.abort_default();
            }
            let on_trial_run = {
                let (me, own) = (me.clone(), own.clone());
                move |run_id: String| -> LocalBoxFuture<'static, Result<()>> {
                    let (me, own, owner) = (me.clone(), own.clone(), actor.principal_id.clone());
                    Box::pin(async move {
                        (me.0.host.attribute_run)(run_id, owner).await?;
                        // A trial recorded as started may be launched only while its starter still may.
                        if me.starter_may(&own) {
                            return Ok(());
                        }
                        let message = "whoever started the experiment may no longer run its workflows";
                        Err(OrreryError::new(ErrorCode::RunState, message))
                    })
                }
            };
            let may_ask = {
                let (me, own) = (me.clone(), own.clone());
                Rc::new(move || if me.starter_may(&own) { Ok(()) } else { Err(held()) })
            };
            let engine = me.engine(&own, true, may_ask, Some(Rc::new(on_trial_run)));
            let state = run_eval_experiment(&engine, &experiment_id, me.signals(&cancel)).await?;
            if state.ended.is_some() {
                me.0.open.borrow_mut().shift_remove(&experiment_id);
                me.0.cancels.borrow_mut().remove(&experiment_id);
            }
            Ok(())
        })
    }

    fn signals(&self, cancel: &AbortController) -> TrialSignals {
        TrialSignals {
            cancel: cancel.signal(),
            stop: Some(self.0.stop.signal()),
        }
    }

    /// The experiment's own engine. With `trials`, one may start only while nothing refuses it.
    fn engine(
        &self,
        loaded: &Rc<Loaded>,
        trials: bool,
        authorize: Authorize,
        on_trial_run: Option<orrery_engine::evals::trial_runs::OnTrialRun>,
    ) -> EvalEngine {
        let engine = self.plain_engine();
        EvalEngine {
            journal: Rc::new(OwnJournal {
                journal: engine.journal,
                service: self.clone(),
                loaded: loaded.clone(),
                trials,
            }),
            judge: judging(engine.judge, authorize),
            on_trial_run,
            ..engine
        }
    }

    fn plain_engine(&self) -> EvalEngine {
        let source = &self.0.source;
        EvalEngine {
            orchestrator: source.orchestrator.clone(),
            generations: source.generations.clone(),
            journal: source.journal.clone(),
            judge: source.judge.clone(),
            patterns: source.patterns.clone(),
            on_trial_run: None,
        }
    }

    /// Grade finished trials again, one at a time, in the background.
    fn grade_again(&self, loaded: &Rc<Loaded>, trial_ids: Vec<String>, authorize: Authorize) -> Result<()> {
        let experiment_id = loaded.state.experiment_id.clone();
        let left = Rc::new(Cell::new(trial_ids.len()));
        self.0.regrades_failed.borrow_mut().remove(&experiment_id);
        let (me, own, regrading) = (self.clone(), loaded.clone(), left.clone());
        self.work(loaded, Some(regrading), async move |cancel| {
            let stopped = AbortSignal::any([&cancel.signal(), &me.0.stop.signal()]);
            let engine = me.engine(&own, false, authorize.clone(), None);
            for trial_id in trial_ids {
                if stopped.aborted() {
                    return Ok(());
                }
                if (me.0.host.admission_closed)()? {
                    return Err(held());
                }
                authorize()?;
                regrade_eval_trial(&engine, &experiment_id, &trial_id, me.signals(&cancel)).await?;
                left.set(left.get().saturating_sub(1));
            }
            Ok(())
        })
    }

    fn work<W>(&self, loaded: &Rc<Loaded>, regrading: Option<Rc<Cell<usize>>>, task: W) -> Result<()>
    where
        W: AsyncFnOnce(AbortController) -> Result<()> + 'static,
    {
        let experiment_id = loaded.state.experiment_id.clone();
        if self.driver(&experiment_id).is_some() || self.stopped() {
            return Ok(());
        }
        // The daemon is not idle while an experiment runs, not even between two trials.
        let activity = self.0.source.orchestrator.runtime_activity.get();
        let busy = match activity {
            Some(activity) => Some(activity.enter(ExecutionActivityReason::Execution, false)?),
            None => None,
        };
        let cancel = AbortController::new();
        let (settled, settle) = Promise::with_resolver();
        let driver = Driver {
            cancel: cancel.clone(),
            settled,
            regrading: regrading.clone(),
        };
        self.0.drivers.borrow_mut().insert(experiment_id.clone(), driver);
        let (me, own) = (self.clone(), loaded.clone());
        Promise::start(async move {
            // Stopped by `Held` or by ending; not by losing the experiment to another process, or by breaking.
            let mut held = true;
            if let Err(error) = caught(task(cancel.clone())).await {
                if let (Some(left), false) = (&regrading, cancel.signal().aborted()) {
                    let mut failed = me.0.regrades_failed.borrow_mut();
                    failed.insert(experiment_id.clone(), left.get());
                }
                if error.downcast_ref::<Held>().is_none() {
                    held = false;
                    if !error.is(ErrorCode::RunLeased) {
                        let details = json!({ "experimentId": experiment_id });
                        me.warn("an experiment stopped", details, &error);
                        if regrading.is_none() {
                            me.0.broken.borrow_mut().insert(experiment_id.clone());
                        }
                    }
                }
            }
            me.0.drivers.borrow_mut().shift_remove(&experiment_id);
            drop(busy);
            me.changed(&own);
            // Cancelled while it was being held: the runner stopped without ending it.
            let cancelled = me.0.cancels.borrow().contains(&experiment_id);
            if regrading.is_none()
                && held
                && cancelled
                && !me.stopped()
                && let Err(error) = me.run(&own)
            {
                let details = json!({ "experimentId": experiment_id });
                me.warn("an experiment stopped", details, &error);
            }
            settle.resolve(());
        });
        self.changed(loaded);
        Ok(())
    }

    // Helpers.

    fn driver(&self, experiment_id: &str) -> Option<Driver> {
        self.0.drivers.borrow().get(experiment_id).cloned()
    }

    async fn load(&self, experiment_id: &str) -> Result<Option<Rc<Loaded>>> {
        let events = self.journal().read(experiment_id).await?;
        let Some(EvalEvent::ExperimentCreated(created)) = events.first() else {
            return Ok(None);
        };
        let actor = created.actor.clone();
        let mut fold = ExperimentFold::new(experiment_id);
        for event in &events {
            fold.apply(event)?;
        }
        Ok(fold.into_state().map(|state| Rc::new(Loaded { state, actor })))
    }

    /// One that has a journal, as it is now.
    async fn reload(&self, experiment_id: &str) -> Result<Rc<Loaded>> {
        self.load(experiment_id).await?.ok_or_else(|| missing(experiment_id))
    }

    async fn require(&self, experiment_id: &str, caller: &EvalsCaller) -> Result<Rc<Loaded>> {
        let loaded = match self.load(experiment_id).await {
            // Whose it is cannot be read, so only someone who may see every one hears that it is damaged.
            Err(error) if experiment_refusal(&error) == Some(ExperimentRefusal::Damaged) && !caller.reads_all()? => {
                None
            }
            loaded => loaded?,
        };
        match loaded {
            Some(loaded) if visible(&loaded, caller)? => Ok(loaded),
            _ => Err(missing(experiment_id)),
        }
    }

    async fn summary(&self, loaded: &Loaded) -> Result<EvalExperimentSummaryView> {
        let Loaded { state, .. } = loaded;
        let regrading = self.driver(&state.experiment_id).and_then(|driver| driver.regrading);
        let failed = self.0.regrades_failed.borrow().get(&state.experiment_id).copied();
        let view = |state, left: usize| EvalExperimentSummaryViewRegrading {
            state,
            left: left as i64,
        };
        let regrading = match (regrading, failed) {
            (Some(left), _) => Some(view(EvalExperimentSummaryViewRegradingState::Running, left.get())),
            (None, Some(left)) => Some(view(EvalExperimentSummaryViewRegradingState::Failed, left)),
            (None, None) => None,
        };
        let held = match state.ended {
            Some(_) => None,
            None => self.held_by(loaded).await?,
        };
        let activity = ExperimentActivity {
            held,
            cancelling: state.cancelling.is_some(),
            regrading,
        };
        summary_view(state, loaded.owner().map(str::to_owned), activity)
    }

    async fn answer(&self, loaded: &Loaded) -> Result<ExperimentResult> {
        Ok(ExperimentResult {
            experiment: self.summary(loaded).await?,
        })
    }

    /// `evals.start` for an experiment there already is: the same person asking for the same thing.
    async fn again(
        &self,
        loaded: Rc<Loaded>,
        params: &EvalsStartParams,
        caller: &EvalsCaller,
    ) -> Result<ExperimentResult> {
        let experiment_id = &params.experiment_id;
        let state = &loaded.state;
        let same = loaded.owner() == Some(&caller.actor.principal_id)
            && state.suite.id == params.suite_id
            && state.pins.suite_revision == params.suite_revision
            && state.trials.len() as i64 == params.trials;
        if !same {
            let message = "another experiment has this id; look at the plan again";
            let details = json!({ "experimentId": experiment_id });
            return Err(refused(ExperimentRefusal::Exists, message, details));
        }
        if state.ended.is_none() {
            require_workflows(state)?;
        }
        caller.require_run(&experiment_workflows(state))?;
        if state.ended.is_none() && self.driver(experiment_id).is_none() {
            self.0.open.borrow_mut().insert(experiment_id.clone());
            self.0.broken.borrow_mut().remove(experiment_id);
            if self.held_by(&loaded).await?.is_none() {
                self.run(&loaded)?;
            }
        }
        self.answer(&loaded).await
    }

    async fn prepare(&self, suite_id: &str, caller: &EvalsCaller) -> Result<(PreparedExperiment, Shown)> {
        let mut found: Option<EvalSuiteFile> = None;
        for file in load_eval_suites(&self.0.source.config_dir)? {
            let wanted = match &file.suite {
                Ok(suite) => suite.id == suite_id,
                Err(_) => caller.reads_all()? && file_stem(&file.file) == suite_id,
            };
            if wanted && found.is_none() {
                found = Some(file);
            }
        }
        let suite = found.ok_or_else(|| no_suite(suite_id))?.suite?;
        let workflows = suite_workflows(&suite);
        if !caller.reads(&workflows, Some(&caller.actor.principal_id))? {
            return Err(no_suite(suite_id));
        }
        caller.require_run(&workflows)?;
        let prepared = prepare_experiment(&self.plain_engine(), suite, caller.actor.clone()).await?;
        let suite_revision = eval_suite_revision(&prepared.suite);
        let trials = eval_trial_count(&prepared.suite);
        // The configuration's own id, not only what is shown of it: under the same agent and model a judge
        // can move to another host or account. The commit is left out, since it moves all the time.
        let mut rest = json!({});
        if let Some(config_generation) = &prepared.pins.config_generation {
            rest["configGeneration"] = json!(config_generation);
        }
        rest["workflows"] = to_value(&prepared.pins.workflows);
        rest["judges"] = to_value(&judge_views(&prepared));
        let plan_revision = sha256(&stringify(&json!([suite_revision, trials, rest])));
        let shown = Shown {
            suite_id: suite_id.to_owned(),
            suite_revision,
            trials,
            plan_revision: format!("sha256:{plan_revision}"),
        };
        Ok((prepared, shown))
    }

    /// What the workspace has now, which a suite is checked against.
    pub(super) fn material(&self) -> Rc<GenerationMaterial> {
        self.0.source.generations.current()
    }

    /// `validate_eval_suite` against what the workspace has now, for these suites.
    pub(super) async fn checker<'a>(&self, suites: impl IntoIterator<Item = &'a EvalSuite>) -> Result<Checker> {
        let named = suites.into_iter().flat_map(named_workflows);
        Ok(Checker(self.definitions(named).await?))
    }

    /// The definitions a launch of these, by id and version, would run.
    pub(super) async fn definitions<'a>(
        &self,
        named: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<Definitions> {
        let material = self.material();
        let stored = &self.0.source.orchestrator.stores().workflows;
        let mut kept = HashMap::new();
        for (id, version) in named {
            let Some(version) = version else { continue };
            if let Some(definition) = stored.get(id, version).await? {
                kept.insert((id.to_owned(), version.to_owned()), Arc::new(definition));
            }
        }
        Ok(Definitions { material, kept })
    }

    fn warn(&self, message: &str, details: Json, error: &OrreryError) {
        let error = json!({ "error": error.message() });
        let logger = &self.0.source.orchestrator.logger;
        logger.warn(message, merged(details, error.as_object()));
    }
}

/// Fails when a judge may not be asked, or a trial not be graded, at that moment.
type Authorize = Rc<dyn Fn() -> Result<()>>;

/// Asks judges as usual, but sends one nothing unless `authorize` lets it at that moment.
fn judging(judge: EvalJudges, authorize: Authorize) -> EvalJudges {
    Rc::new(move |material| {
        let (ask, authorize) = (judge(material), authorize.clone());
        let guarded: EvalJudgeAsk = Rc::new(move |agent, question, options| {
            let EvalJudgeAskOptions { signal, before_send } = options;
            let authorize = authorize.clone();
            let before_send = Rc::new(move || -> LocalBoxFuture<'static, Result<()>> {
                let (first, authorize) = (before_send.as_ref().map(|send| send()), authorize.clone());
                Box::pin(async move {
                    if let Some(first) = first {
                        first.await?;
                    }
                    authorize()
                })
            });
            let before_send = Some(before_send as _);
            ask(agent, question, EvalJudgeAskOptions { signal, before_send })
        });
        guarded
    })
}

/// Tells of each thing recorded, and lets no trial start that something refuses.
struct OwnJournal {
    journal: Rc<dyn ExperimentJournal>,
    service: EvalsService,
    loaded: Rc<Loaded>,
    trials: bool,
}

#[async_trait(?Send)]
impl ExperimentJournal for OwnJournal {
    async fn append(&self, experiment_id: &str, input: EvalEventInput) -> Result<ExperimentAppend> {
        let starts = matches!(input, EvalEventInput::TrialStarted { .. });
        if self.trials && starts && self.service.refusal(&self.loaded)?.is_some() {
            return Err(held());
        }
        let appended = self.journal.append(experiment_id, input).await?;
        self.service.changed(&self.loaded);
        Ok(appended)
    }

    async fn read(&self, experiment_id: &str) -> Result<Vec<EvalEvent>> {
        self.journal.read(experiment_id).await
    }

    async fn state(&self, experiment_id: &str) -> Result<Option<ExperimentState>> {
        self.journal.state(experiment_id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.journal.list().await
    }
}

fn named_workflows(suite: &EvalSuite) -> impl Iterator<Item = (&str, Option<&str>)> {
    let own = match &suite.target {
        EvalTarget::Workflow(target) => Some((target.workflow.as_str(), target.version.as_deref())),
        EvalTarget::Template(_) => None,
    };
    let variants = suite.variants.iter().filter_map(|variant| variant.workflow.as_ref());
    own.into_iter()
        .chain(variants.map(|own| (own.id.as_str(), own.version.as_deref())))
}

pub(super) struct Definitions {
    material: Rc<GenerationMaterial>,
    /// Stored versions that were asked for.
    kept: HashMap<(String, String), Arc<WorkflowDefinition>>,
}

impl Definitions {
    pub(super) fn find(&self, id: &str, version: Option<&str>) -> Option<Arc<WorkflowDefinition>> {
        let live = self.material.workflows.get(id).ok().cloned();
        let Some(version) = version else { return live };
        let kept = self.kept.get(&(id.to_owned(), version.to_owned()));
        kept.cloned().or(live.filter(|live| live.version == version))
    }
}

pub(super) struct Checker(Definitions);

impl Checker {
    pub(super) fn check(&self, suite: &EvalSuite) -> Result<ValidationResult> {
        let GenerationMaterial { agents, templates, .. } = &*self.0.material;
        let context = EvalValidationContext {
            workflow: Some(Rc::new(|id: &str, version: Option<&str>| self.0.find(id, version))),
            templates: Some(templates),
            has_agent: Some(Rc::new(|selector: &AgentSelector| agents.can_resolve(selector))),
            ..EvalValidationContext::default()
        };
        validate_eval_suite(suite, &context)
    }
}

fn visible(loaded: &Loaded, caller: &EvalsCaller) -> Result<bool> {
    caller.reads(&experiment_workflows(&loaded.state), loaded.owner())
}

fn filter_of(verdict: Option<EvalTrialVerdict>) -> EvalsTrialsListParamsVerdict {
    match verdict {
        Some(EvalTrialVerdict::Pass) => EvalsTrialsListParamsVerdict::Pass,
        Some(EvalTrialVerdict::Fail) => EvalsTrialsListParamsVerdict::Fail,
        Some(EvalTrialVerdict::Ungraded) => EvalsTrialsListParamsVerdict::Ungraded,
        Some(EvalTrialVerdict::NeedsPerson) => EvalsTrialsListParamsVerdict::NeedsPerson,
        Some(EvalTrialVerdict::NotRun) => EvalsTrialsListParamsVerdict::NotRun,
        None => EvalsTrialsListParamsVerdict::Unfinished,
    }
}

fn judge_views(prepared: &PreparedExperiment) -> Vec<EvalJudgeView> {
    let judges = prepared.judges.iter().map(|judge| EvalJudgeView {
        grader_id: judge.grader_id.clone(),
        case_id: judge.case_id.clone(),
        agent_id: judge.agent_id.clone(),
        model: judge.model.clone(),
        artifacts: judge.artifacts.clone(),
    });
    judges.collect()
}

/// The file's name without what follows its last dot.
fn file_stem(file: &str) -> &str {
    let name = node_path::basename(file);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !extension.is_empty() => stem,
        _ => name,
    }
}

/// Wait for `work`, but no longer than `most`.
async fn within<T>(work: impl Future<Output = T>, most: Duration) {
    let _ = tokio::time::timeout(most, work).await;
}
