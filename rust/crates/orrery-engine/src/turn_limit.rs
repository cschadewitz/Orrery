//! A run's turn limit (#2443, incubating flag `one-off-workflows`), from packages/engine/src/turn-limit.ts:
//! how many prompts a run and every child run below it may send to agents before a person is asked
//! whether it may go on.
//!
//! The limit is recorded in the private execution inputs of the run it was admitted with, and each
//! child run inherits it from its parent's record. The count lives in the execution store as one
//! write-once record per turn, `run-turn:<run>:<n>`, written just before the prompt is. Taking a
//! number is therefore atomic across parallel branches, child runs and processes, and a restart
//! reads the same count. A turn whose prompt then never left (a crash or an error in between) stays
//! counted: the count can be ahead of the prompts sent, never behind.
//!
//! A person's "go on" is recorded once per limit reached, `run-turn-more:<run>:<allowed>`, so
//! branches that ask at the same limit, and an answer read twice, add the stated turns once.
//!
//! A stop is recorded once for the whole tree, `run-turn-stop:<run>`, and wins over any turns left:
//! no turn is taken after it, and it is read again as each prompt is handed over, so a turn taken
//! earlier is not sent. A prompt an agent already has is not recalled.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, PromptInput, PromptOptions, SessionLayer, TurnResult};
use orrery_model::{GateOption, RUN_TURN_LIMIT_MAX};
use orrery_run::human_input::{AskHumanInput, HumanInputKind, HumanInputPort, ask_human_input};
use orrery_run::run_context::RunContext;
/// The limit as a run's execution inputs record it.
pub use orrery_store::ExecutionInputsTurnLimit as RecordedTurnLimit;
use orrery_store::ExecutionStore;

/// The option that lets the run go on; any other answer, or none, stops it.
pub const TURN_LIMIT_CONTINUE: &str = "continue";
pub const TURN_LIMIT_STOP: &str = "stop";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnLimitState {
    /// The limit the run was admitted with, and how many turns each "go on" adds.
    pub max: i64,
    /// How many turns the run may take in all, with every "go on" so far.
    pub allowed: i64,
    pub used: i64,
    /// A person (or an unattended run) stopped it at the limit.
    pub stopped: bool,
}

impl TurnLimitState {
    /// Whether a turn may be taken: one is left, and the tree was not stopped.
    fn has_room(&self) -> bool {
        !self.stopped && self.used < self.allowed
    }
}

fn turn_key(limit: &RecordedTurnLimit, n: i64) -> String {
    format!("run-turn:{}:{n}", limit.count_run_id)
}

fn more_key(limit: &RecordedTurnLimit, allowed: i64) -> String {
    format!("run-turn-more:{}:{allowed}", limit.count_run_id)
}

fn stop_key(limit: &RecordedTurnLimit) -> String {
    format!("run-turn-stop:{}", limit.tree_run_id)
}

/// Refuse a limit no run may be admitted with.
pub(crate) fn assert_turn_limit(max: i64) -> Result<()> {
    if (1..=RUN_TURN_LIMIT_MAX).contains(&max) {
        return Ok(());
    }
    let message = format!("a run's turn limit must be a whole number from 1 to {RUN_TURN_LIMIT_MAX}");
    Err(OrreryError::new(ErrorCode::RunState, message))
}

async fn is_recorded(store: &dyn ExecutionStore, key: &str) -> Result<bool> {
    Ok(store.get_generation(key).await?.is_some())
}

/// Write a write-once record; false when it was already there. The store refuses an existing record
/// and a failed write alike, so which one it was is read back.
async fn put_once(store: &dyn ExecutionStore, key: &str, value: Json) -> Result<bool> {
    let Err(error) = store.put_generation(key, value).await else {
        return Ok(true);
    };
    if is_recorded(store, key).await? {
        Ok(false)
    } else {
        Err(error)
    }
}

pub async fn turn_limit_stopped(store: &dyn ExecutionStore, limit: &RecordedTurnLimit) -> Result<bool> {
    is_recorded(store, &stop_key(limit)).await
}

pub async fn turn_limit_state(store: &dyn ExecutionStore, limit: &RecordedTurnLimit) -> Result<TurnLimitState> {
    let mut allowed = limit.max;
    while is_recorded(store, &more_key(limit, allowed)).await? {
        allowed += limit.max;
    }
    // Turns are numbered without gaps, so the last one taken is found by halving.
    let mut used = 0;
    let mut above = allowed + 1;
    while above - used > 1 {
        let middle = used + (above - used) / 2;
        if is_recorded(store, &turn_key(limit, middle)).await? {
            used = middle;
        } else {
            above = middle;
        }
    }
    Ok(TurnLimitState {
        max: limit.max,
        allowed,
        used,
        stopped: turn_limit_stopped(store, limit).await?,
    })
}

/// What a person reads when the limit is reached.
pub fn turn_limit_question(state: &TurnLimitState, mid_step: bool) -> String {
    let TurnLimitState { max, allowed, .. } = state;
    let again = if mid_step {
        " The step that needs the next turn starts over if it goes on."
    } else {
        ""
    };
    format!(
        "This run has used all {allowed} of the agent turns it may take. Let it go on for up to {max} more, or stop it \
         here?{again}"
    )
}

/// One step attempt, as its turns are counted for it.
pub struct TurnTaker {
    pub run: Rc<RunContext>,
    pub step_run_id: String,
    pub node_id: String,
    pub attempt: i64,
    pub clock: Rc<dyn Clock>,
    pub human_input: Rc<dyn HumanInputPort>,
}

/// Ends every run of the tree that this process drives, for this reason; the stop is already recorded.
pub type StopTree = Box<dyn Fn(String) -> LocalBoxFuture<'static, ()>>;

/// One step attempt's view of its run's limit: what an agent step asks of it.
pub struct StepTurns {
    store: Rc<dyn ExecutionStore>,
    limit: RecordedTurnLimit,
    step: TurnTaker,
    stop_tree: StopTree,
    /// Turns taken whose prompt has not been handed to a session yet.
    ready: Cell<usize>,
}

impl StepTurns {
    pub fn new(store: Rc<dyn ExecutionStore>, limit: RecordedTurnLimit, step: TurnTaker, stop_tree: StopTree) -> Self {
        StepTurns {
            store,
            limit,
            step,
            stop_tree,
            ready: Cell::new(0),
        }
    }

    async fn state(&self) -> Result<TurnLimitState> {
        turn_limit_state(&*self.store, &self.limit).await
    }

    /// Who took a turn, or answered.
    fn by(&self) -> Json {
        json!({ "runId": self.step.run.id, "stepRunId": self.step.step_run_id })
    }

    /// Whether a turn may be taken now: one is left, and the tree was not stopped.
    pub async fn has_room(&self) -> Result<bool> {
        Ok(self.state().await?.has_room())
    }

    /// Before the step does anything: ask, when no turn is left.
    pub async fn hold(&self) -> Result<()> {
        self.apply_recorded_answers().await?;
        self.wait_for_room(false).await
    }

    /// Count one turn, immediately before its prompt is recorded and sent; asks when none is left.
    pub async fn take(&self) -> Result<()> {
        while !self.take_turn().await? {
            self.wait_for_room(true).await?;
        }
        self.ready.set(self.ready.get() + 1);
        Ok(())
    }

    /// A prompt is being handed to a session: it uses the turn taken for it, or takes one now. The
    /// recorded stop is read last, so one recorded since the turn was taken still keeps it from going.
    pub async fn sending(&self) -> Result<()> {
        if self.ready.get() == 0 {
            self.take().await?;
        }
        self.ready.set(self.ready.get().saturating_sub(1));
        if turn_limit_stopped(&*self.store, &self.limit).await? {
            let allowed = self.state().await?.allowed;
            return Err(self.stop(allowed).await);
        }
        Ok(())
    }

    /// Take the next turn, or answer false when none is left or the tree was stopped.
    async fn take_turn(&self) -> Result<bool> {
        loop {
            let state = self.state().await?;
            if !state.has_room() {
                return Ok(false);
            }
            let next = turn_key(&self.limit, state.used + 1);
            if put_once(&*self.store, &next, self.by()).await? {
                return Ok(true);
            }
        }
    }

    async fn wait_for_room(&self, mid_step: bool) -> Result<()> {
        loop {
            let state = self.state().await?;
            if state.stopped {
                return Err(self.stop(state.allowed).await);
            }
            if state.has_room() {
                return Ok(());
            }
            let answer = self.ask(&state, mid_step).await?;
            self.apply(answer.as_deref(), state.allowed).await?;
        }
    }

    async fn ask(&self, state: &TurnLimitState, mid_step: bool) -> Result<Option<String>> {
        let step = &self.step;
        let run = step.run.clone();
        let mut ask = AskHumanInput::new(
            step.human_input.clone(),
            move |event| {
                let run = run.clone();
                Box::pin(async move { run.emit(event).await })
            },
            step.clock.clone(),
            (&step.run.id, &step.step_run_id),
            HumanInputKind::Decision,
            turn_limit_question(state, mid_step),
        );
        let go_on = format!("Go on for up to {} more turns", state.max);
        ask.options = vec![
            GateOption::new(TURN_LIMIT_CONTINUE.to_owned(), go_on),
            GateOption {
                destructive: Some(true),
                ..GateOption::new(TURN_LIMIT_STOP.to_owned(), "Stop the run".to_owned())
            },
        ];
        ask.needs_person = true;
        let limit = json!({ "used": state.used, "allowed": state.allowed, "more": state.max });
        ask.context.insert("turnLimit".to_owned(), limit);
        ask_human_input(ask).await
    }

    async fn apply(&self, answer: Option<&str>, allowed: i64) -> Result<()> {
        if answer != Some(TURN_LIMIT_CONTINUE) {
            return Err(self.stop(allowed).await);
        }
        put_once(&*self.store, &more_key(&self.limit, allowed), self.by()).await?;
        Ok(())
    }

    /// The answers earlier attempts of this visit recorded: a run that parked on the question reads
    /// its answer here when it resumes. Applying one again changes nothing, so every attempt is read
    /// and an interruption between the answer and its effect loses neither.
    async fn apply_recorded_answers(&self) -> Result<()> {
        for (answer, allowed) in self.recorded_answers() {
            self.apply(Some(&answer), allowed).await?;
        }
        Ok(())
    }

    /// Each answer, and the limit it was asked at.
    fn recorded_answers(&self) -> Vec<(String, i64)> {
        let state = self.step.run.state.borrow();
        let at = state.step_order.iter().position(|id| *id == self.step.step_run_id);
        let mut attempts = Vec::new();
        let mut attempt = self.step.attempt - 1;
        for id in state.step_order[..at.unwrap_or(0)].iter().rev() {
            let earlier = state.steps.get(id);
            let earlier = earlier.filter(|step| step.node_id == self.step.node_id && step.attempt == attempt);
            let Some(previous) = earlier.filter(|_| attempt >= 1) else {
                break;
            };
            attempts.push(&previous.id);
            attempt -= 1;
        }
        let inputs = state.human_inputs.values();
        let answered = inputs.filter(|input| attempts.contains(&&input.step_run_id));
        let answered = answered.filter_map(|input| {
            let allowed = input.context.get("turnLimit")?.get("allowed")?.as_i64()?;
            Some((input.answer.clone()?, allowed))
        });
        answered.collect()
    }

    /// Record the stop and end the tree. Gives the error the step ends with.
    async fn stop(&self, allowed: i64) -> OrreryError {
        let reason = format!("stopped at its limit of {allowed} agent turns");
        if let Err(error) = put_once(&*self.store, &stop_key(&self.limit), self.by()).await {
            return error;
        }
        (self.stop_tree)(reason.clone()).await;
        // Nothing was sent: what the prompt carried (peer messages, guidance) is given back untouched.
        unsent(reason)
    }
}

/// The run was stopped, and the prompt it was about to send never left.
pub(crate) fn unsent(reason: String) -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, reason).with_details(json!({ "promptSent": false }))
}

struct CountedSession {
    session: Rc<dyn AgentSession>,
    turns: Rc<StepTurns>,
}

#[async_trait(?Send)]
impl SessionLayer for CountedSession {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.turns.sending().await?;
        self.session.prompt(input, options).await
    }
}

/// `session` for a limited run: a prompt no turn was taken for takes one before it is sent.
pub fn counted_session(session: Rc<dyn AgentSession>, turns: Rc<StepTurns>) -> Rc<dyn AgentSession> {
    Rc::new(CountedSession { session, turns })
}
