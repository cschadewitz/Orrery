//! Sandbox host grants on the Claude Agent SDK route (#1150): the judge, or else a person, may allow a host for
//! the rest of one Claude Code process; every grant is checked against the policy as it is now, and once one no
//! longer holds, Claude Code is stopped and the session goes on in a new one on the same transcript. From
//! packages/agents/test/claude-sdk-host-grants-1150.test.ts.
//!
//! - `session` runs whole sessions over the stand-in `claude`.
//! - `restart` and `live` wrap sessions that run nothing ([`Inert`]): what a restart waits for, takes along and
//!   reports, and what becomes of a step's live controls.
//! - Below: when a stopped Claude Code counts as confirmed gone.
//!
//! Not here, because the types leave no room for them: a confirmation that fails instead of answering ("treats a
//! stop that could not be checked as unconfirmed"), and an exit that rejects. `Promise<bool>` and `Promise<()>`
//! hold no error; what cannot be checked is `false` where it is found out.

mod live;
mod restart;
#[cfg(target_os = "linux")]
mod session;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_claude::host_grants::{
    ClaudeSdkRestartState, ConfirmClaudeSdkStopped, ProcessGroupFound, confirm_claude_sdk_stopped,
};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, FileCheckpoints, LiveSessionControls, PromptInput, PromptOptions,
    SessionSubagents, SubagentTask, TurnResult, UpdateListener,
};
use orrery_js::json::from_value;
use orrery_testkit::local_paused;

type Session = Rc<dyn AgentSession>;

/// A session that runs nothing, and says what it was asked. Its process's exit is apart from its connection's end.
struct Inert {
    options: RefCell<Vec<(&'static str, String)>>,
    prompts: RefCell<Vec<PromptInput>>,
    closes: Cell<usize>,
    closed: Resolver<()>,
    exit: Resolver<Result<()>>,
    fork_point: RefCell<Option<String>>,
    tasks: RefCell<Vec<SubagentTask>>,
    file_checkpoints: Option<Rc<dyn FileCheckpoints>>,
    live_controls: Option<Rc<dyn LiveSessionControls>>,
}

impl Inert {
    fn made(options: &[(&'static str, &str)]) -> Self {
        Self {
            options: RefCell::new(options.iter().map(|(id, value)| (*id, (*value).to_owned())).collect()),
            prompts: RefCell::default(),
            closes: Cell::default(),
            closed: Promise::with_resolver().1,
            exit: Promise::with_resolver().1,
            fork_point: RefCell::default(),
            tasks: RefCell::default(),
            file_checkpoints: None,
            live_controls: None,
        }
    }

    fn new(options: &[(&'static str, &str)]) -> Rc<Self> {
        Rc::new(Self::made(options))
    }

    fn with_live(options: &[(&'static str, &str)], live: Rc<dyn LiveSessionControls>) -> Rc<Self> {
        Rc::new(Self {
            live_controls: Some(live),
            ..Self::made(options)
        })
    }

    /// Its connection ends.
    fn end(&self) {
        self.closed.resolve(());
    }

    /// Its process is seen to exit.
    fn exits(&self) {
        self.exit.resolve(Ok(()));
    }

    fn exit_is_not_observed(&self) {
        self.exit.resolve(Err(OrreryError::plain("exit not observed")));
    }

    fn prompted(&self) -> usize {
        self.prompts.borrow().len()
    }

    fn values(&self) -> Vec<String> {
        self.options.borrow().iter().map(|(_, value)| value.clone()).collect()
    }

    fn set(&self, id: &str, value: &str) {
        for (own, now) in self.options.borrow_mut().iter_mut() {
            if *own == id {
                value.clone_into(now);
            }
        }
    }
}

#[async_trait(?Send)]
impl AgentSession for Inert {
    fn id(&self) -> &str {
        "sess_inert"
    }

    fn agent_id(&self) -> &str {
        "claude-sdk"
    }

    fn host_id(&self) -> &str {
        "local"
    }

    fn cwd(&self) -> &str {
        "/w"
    }

    fn acp_session_id(&self) -> &str {
        "acp-1"
    }

    fn fork_point(&self) -> Option<String> {
        self.fork_point.borrow().clone()
    }

    fn subagents(&self) -> Option<&dyn SessionSubagents> {
        Some(self)
    }

    fn closed(&self) -> Promise<()> {
        self.closed.promise()
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.exit.promise())
    }

    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        self.file_checkpoints.clone()
    }

    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        self.live_controls.clone()
    }

    async fn prompt(&self, input: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        self.prompts.borrow_mut().push(input);
        Ok(TurnResult::new(StopReason::EndTurn, 0))
    }

    fn on_update(&self, _: UpdateListener) -> Subscription {
        Subscription::none()
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        let option = |(id, value): &(&str, String)| {
            let option = json!({ "id": id, "name": id, "type": "select", "currentValue": value, "options": [] });
            from_value(option).unwrap()
        };
        self.options.borrow().iter().map(option).collect()
    }

    async fn set_config_option(&self, id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.set(id, &value.to_js_string());
        Ok(self.config_options())
    }

    async fn cancel(&self) -> Result<()> {
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.closes.set(self.closes.get() + 1);
        self.end();
        Ok(())
    }
}

#[async_trait(?Send)]
impl SessionSubagents for Inert {
    fn tasks(&self) -> Vec<SubagentTask> {
        self.tasks.borrow().clone()
    }

    async fn stop(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// A restarting session over `first`, which is replaced by `next`.
struct Restarted {
    state: ClaudeSdkRestartState,
    session: Session,
    /// How often another Claude Code was started.
    reopened: Rc<Cell<usize>>,
}

impl Restarted {
    fn new(first: &Rc<Inert>, next: &Rc<Inert>) -> Self {
        let next = next.clone();
        Self::over(first, move || std::future::ready(next.clone()))
    }

    /// `start` is the start of the next Claude Code.
    fn over(first: &Rc<Inert>, start: impl AsyncFn() -> Rc<Inert> + 'static) -> Self {
        let state = ClaudeSdkRestartState::new(false);
        let reopened = Rc::new(Cell::new(0));
        let (count, start) = (reopened.clone(), Rc::new(start));
        let reopen = Rc::new(move |_| {
            count.set(count.get() + 1);
            let start = start.clone();
            let next: orrery_base::LocalBoxFuture<'static, Result<Session>> =
                Box::pin(async move { Ok(start().await as Session) });
            next
        });
        Self {
            session: state.wrap(first.clone(), reopen),
            state,
            reopened,
        }
    }

    /// Its Claude Code was stopped for a grant that no longer holds.
    fn revoke(&self, confirmed: Promise<bool>) {
        self.state.hooks().on_host_grant_revoked.unwrap()(confirmed);
    }

    async fn prompt(&self, text: &str) -> Result<TurnResult> {
        self.session.prompt(text.into(), PromptOptions::default()).await
    }
}

#[track_caller]
fn failure<T>(result: Result<T>) -> OrreryError {
    match result {
        Ok(_) => panic!("it did not fail"),
        Err(error) => error,
    }
}

/// A failure that says how the restart went.
#[track_caller]
fn restart_failure<T>(result: Result<T>, says: &str) {
    let error = failure(result);
    assert_eq!(error.detail("hostGrantRestart"), Some(&json!(says)), "{error:?}");
}

/// How a check that a Claude Code stopped went.
struct Confirming {
    kills: Rc<Cell<usize>>,
    probes: Rc<Cell<usize>>,
    ask: ConfirmClaudeSdkStopped,
}

/// Asks about a Claude Code that has exited; its group is found as `found` says, probe by probe.
fn confirming(found: impl Fn(usize) -> ProcessGroupFound + 'static) -> Confirming {
    let (kills, probes): (Rc<Cell<usize>>, Rc<Cell<usize>>) = Default::default();
    let (killed, probed) = (kills.clone(), probes.clone());
    let kill = Rc::new(move || killed.set(killed.get() + 1));
    let probe = Rc::new(move |pid| {
        assert_eq!(pid, 42);
        found(probed.replace(probed.get() + 1))
    });
    let ask = ConfirmClaudeSdkStopped {
        probe,
        timeout_ms: 50,
        poll_ms: 1,
        ..ConfirmClaudeSdkStopped::new(Some(42), Promise::resolved(()), kill)
    };
    Confirming { kills, probes, ask }
}

#[test]
fn confirms_only_an_observed_exit_and_an_empty_process_group() {
    local_paused(async {
        let asked = confirming(|probe| match probe {
            0 => ProcessGroupFound::Alive,
            _ => ProcessGroupFound::Gone,
        });
        assert!(confirm_claude_sdk_stopped(asked.ask).await);
        // Something left in the group was killed again before it was found gone.
        assert_eq!(asked.kills.get(), 1);
    });
}

#[test]
fn does_not_confirm_a_group_that_stays_one_it_may_not_probe_an_exit_never_seen_or_no_pid() {
    local_paused(async {
        for found in [ProcessGroupFound::Alive, ProcessGroupFound::Unknown] {
            let asked = confirming(move |_| found);
            assert!(!confirm_claude_sdk_stopped(asked.ask).await, "{found:?}");
        }
        let (never, _exit) = Promise::with_resolver();
        let unseen = confirming(|_| ProcessGroupFound::Gone);
        let ask = ConfirmClaudeSdkStopped {
            exited: never,
            ..unseen.ask
        };
        assert!(!confirm_claude_sdk_stopped(ask).await);
        assert_eq!(unseen.probes.get(), 0);
        let no_pid = confirming(|_| ProcessGroupFound::Gone);
        let ask = ConfirmClaudeSdkStopped {
            pid: None,
            ..no_pid.ask
        };
        assert!(!confirm_claude_sdk_stopped(ask).await);
    });
}
