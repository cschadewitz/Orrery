//! When an app-server exits or the session ends: the crash budget, restarts, and stopping for good.

use std::rc::Rc;

use futures_util::future::try_join_all;
use orrery_base::{ErrorCode, OrreryError, Promise, Result};
use orrery_guards::codex_sandbox_leftovers::{REGISTRY_PARENT, clear_codex_sandbox_leftovers};
use orrery_js::number::round;
use serde_json::{Value, json};

use crate::start::start;

use super::connect::Stopped;
use super::state::{ActiveTurn, Connection, Session, item_of};
use super::thread::{config_refusal, is_config_refusal};

/// Marks a restart given up because its prompt was cancelled: not a crash, and the prompt ends
/// cancelled.
struct RestartCancelled;

pub(super) fn is_restart_cancelled(error: &OrreryError) -> bool {
    error.attached::<RestartCancelled>().is_some()
}

impl Session {
    /// Exits and failed restarts within the window, after dropping older ones.
    fn recent_crashes(&self) -> usize {
        let since = self.now() - self.setup.limits.window_ms;
        let mut crashes = self.crashes.borrow_mut();
        while crashes.front().is_some_and(|at| *at < since) {
            crashes.pop_front();
        }
        crashes.len()
    }

    fn crash_loop(&self, last: &OrreryError) -> OrreryError {
        let crashes = self.crashes.borrow().len();
        self.refusal(
            ErrorCode::AgentTransport,
            &format!(
                "the Codex app-server exited or failed to restart {crashes} times within {}s; Orrery stops the \
                 session (last: {})",
                round(self.setup.limits.window_ms as f64 / 1000.0),
                last.message()
            ),
            json!({ "crashes": crashes }),
        )
    }

    /// The connection ended. Orrery's own close is nothing more; a protocol error ends the session;
    /// anything else is Codex exiting or its stdio closing: the turn fails, any ask it raised goes
    /// unanswered (the client never writes to a closed connection), the process is stopped, and the
    /// next prompt starts a new app-server on the same thread, within the crash budget.
    pub fn connection_closed(self: &Rc<Self>, c: &Rc<Connection>, error: &OrreryError) {
        if !self.is_live(c) {
            return;
        }
        // The subagents' turns ran in the process that ended.
        let subagents: Vec<_> = self.subagents.borrow().values().cloned().collect();
        for sub in subagents {
            sub.turn_over();
        }
        let fail = |error: &OrreryError| {
            if let Some(turn) = self.active() {
                turn.fail(error.clone());
            }
        };
        // While opening, the open's pending request fails with this error and the open stops it.
        if self.closing.get() || !self.open.get() || error.is(ErrorCode::AgentProtocol) {
            fail(error);
            if self.open.get() && !self.closing.get() {
                self.break_session(error.clone());
            }
            return;
        }
        self.conn.take();
        *self.lost.borrow_mut() = Some(c.clone());
        drop(c.cleanup());
        self.crashes.borrow_mut().push_back(self.now());
        if self.recent_crashes() >= self.setup.limits.crash_limit {
            let looped = self.crash_loop(error);
            fail(&looped);
            self.break_session(looped);
            return;
        }
        fail(error);
        self.logger().warn(
            "Codex app-server exited; Orrery restarts it on the next prompt",
            json!({
                "error": error.message(),
                "stderr": c.proc.stderr_tail(),
                "crashes": self.crashes.borrow().len(),
            }),
        );
    }

    /// Close: unsubscribe from the thread while the live connection is up, stop a replacement still
    /// starting, wait out the restart, then stop every process the session started. `terminated`
    /// resolves once each of them has exited.
    pub fn terminate(self: &Rc<Self>) -> Promise<Result<()>> {
        if let Some(terminating) = &*self.terminating.borrow() {
            return terminating.clone();
        }
        // In its place before any of it runs: what it closes calls back into the session.
        let (promise, done) = Promise::with_resolver();
        *self.terminating.borrow_mut() = Some(promise.clone());
        let session = self.clone();
        drop(start(async move { done.resolve(session.stop_everything().await) }));
        promise
    }

    async fn stop_everything(self: Rc<Self>) -> Result<()> {
        self.closing.set(true);
        self.watching_executor.take();
        // Stopping the app-server is no evidence that a command it started has ended (#1299).
        if !self.unsettled.borrow().is_empty() {
            let commands: Vec<Value> = self.unsettled.borrow().iter().map(|key| item_of(key).into()).collect();
            self.logger().warn(
                "the session closes with commands from a cancelled turn that Codex never reported ended",
                json!({ "agentId": self.agent_id(), "commands": commands }),
            );
        }
        self.wake_the_restart();
        let starting = self.starting.borrow().clone();
        if let Some(starting) = starting {
            starting.close_because("closed by Orrery: the session closed during a restart");
        }
        if let Some(c) = self.conn().filter(|c| c.closed().is_none()) {
            let thread = json!({ "threadId": self.thread_id() });
            // The process is stopped next whatever Codex says.
            let _ = c.request_within("thread/unsubscribe", thread, 5_000).await;
            c.close();
        }
        for c in self.all_owned() {
            c.close();
        }
        self.say_closed.resolve(());
        let restarting = self.restarting.borrow().clone();
        if let Some(restarting) = restarting {
            // Its failure is the prompt's own.
            let _ = restarting.await;
        }
        let owned = self.all_owned();
        let stops: Vec<Promise<Result<()>>> = owned.iter().map(|c| c.cleanup()).collect();
        let mut outcome = Ok(());
        for stop in stops {
            let stopped = stop.await;
            outcome = outcome.and(stopped);
        }
        let session = self.clone();
        drop(start(async move {
            let exits = try_join_all(owned.iter().map(|c| c.proc.exited())).await;
            session.say_terminated.resolve(exits.map(|_| ()));
        }));
        // With every app-server gone: what a killed command's sandbox left in the workspace (#1068).
        if outcome.is_ok() && self.may_have_run.get() {
            let options = &self.setup.opts;
            clear_codex_sandbox_leftovers(&*options.host, &options.cwd, self.logger(), REGISTRY_PARENT).await;
        }
        outcome
    }

    fn all_owned(&self) -> Vec<Rc<Connection>> {
        self.owned.borrow().clone()
    }

    pub fn wake_the_restart(&self) {
        if let Some(wake) = self.wake_restart.take() {
            wake.resolve(());
        }
    }

    /// Stop now, waiting on no reply: every connection is closed first, so a pending unsubscribe or
    /// handshake fails at once, and the processes are stopped.
    pub fn stop_now(self: &Rc<Self>) -> Promise<Result<()>> {
        self.closing.set(true);
        for c in self.all_owned() {
            c.close_because("closed by Orrery: the session stopped");
        }
        self.terminate()
    }

    /// The session takes no further prompt, and stops.
    pub fn break_session(self: &Rc<Self>, error: OrreryError) {
        self.broken.borrow_mut().get_or_insert(error);
        drop(self.stop_now());
    }

    /// The live session cannot go on: the turn fails with `error`, and the session stops.
    pub fn fail_and_break(self: &Rc<Self>, error: OrreryError) {
        if let Some(turn) = self.active() {
            turn.fail(error.clone());
        }
        self.break_session(error);
    }

    /// Wait for `c`'s process to be gone. When its exit cannot be confirmed, Codex may still be
    /// running on the thread, so the session stops and takes no further prompt.
    async fn confirm_gone(self: &Rc<Self>, c: &Connection, which: &str) -> Result<()> {
        if c.cleanup().await.is_ok() {
            return Ok(());
        }
        let refusal = self.refusal(
            ErrorCode::AgentTransport,
            &format!(
                "the Codex app-server {which} could not be confirmed gone, so Orrery does not start another on its \
                 thread and stops the session"
            ),
            json!({ "stderr": c.proc.stderr_tail() }),
        );
        self.break_session(refusal.clone());
        Err(self.broken().unwrap_or(refusal))
    }

    /// Why a restart for `turn` must not go on.
    fn restart_stopped(&self, turn: &ActiveTurn) -> Option<OrreryError> {
        self.broken()
            .or_else(|| {
                let closing = self.closing.get();
                closing.then(|| OrreryError::new(ErrorCode::RunState, "the session closed during the restart"))
            })
            .or_else(|| {
                let reason = turn.cancel_reason.borrow();
                let reason = reason.as_deref().filter(|reason| !reason.is_empty());
                reason.map(|reason| OrreryError::plain(reason).attach(RestartCancelled))
            })
    }

    /// A new app-server for the same thread after the last one exited: after the backoff its crash
    /// count calls for, once the old process is gone, with the same policy checks as the open. A
    /// failed restart counts against the budget like an exit.
    pub async fn restart(self: &Rc<Self>, turn: &ActiveTurn) -> Result<()> {
        let stopped = || self.restart_stopped(turn);
        self.back_off().await;
        if let Some(why) = stopped() {
            return Err(why);
        }
        // Two app-servers never own the thread: the last one has to be seen gone first.
        let lost = self.lost.borrow().clone();
        if let Some(lost) = lost {
            self.confirm_gone(&lost, "that exited").await?;
        }
        let outcome = match self.start_replacement(&stopped).await {
            Ok(()) => Ok(()),
            Err(error) => Err(self.failed_restart(error, &stopped).await),
        };
        self.starting.take();
        outcome
    }

    async fn back_off(&self) {
        let backoff = &self.setup.limits.backoff_ms;
        let crashes = self.recent_crashes();
        let wait = match crashes.min(backoff.len()).checked_sub(1) {
            Some(last) => backoff[last],
            None => 0,
        };
        if wait == 0 {
            return;
        }
        let (woken, wake) = Promise::with_resolver();
        *self.wake_restart.borrow_mut() = Some(wake);
        let sleep = match &self.opts().overrides.sleep {
            Some(sleep) => sleep(wait),
            None => Box::pin(tokio::time::sleep(std::time::Duration::from_millis(wait))),
        };
        tokio::select! {
            biased;
            () = sleep => {}
            () = woken => {}
        }
        self.wake_restart.take();
    }

    /// A failure on the replacement itself. A config or sandbox that no longer holds is not a crash to
    /// retry: the session stops. A cancel or close first keeps its own outcome, since it closes the
    /// replacement under whatever request is in flight; any other failure is a failed restart.
    fn refused_replacement(self: &Rc<Self>, error: OrreryError, stopped: Stopped<'_>) -> OrreryError {
        if let Some(why) = stopped() {
            return why;
        }
        if is_config_refusal(&error) {
            self.break_session(error.clone());
        }
        error
    }

    /// The account the replacement runs on, re-read if Codex reported a change since: another account
    /// than the session started on stops the session, before the thread is resumed on it and again
    /// before the replacement is published. No update is left unread when this returns, and nothing
    /// is awaited after that is known.
    async fn check_account(&self, c: &Connection) -> Result<()> {
        loop {
            while c.account_updated.get() {
                if self.reread_account(c).await.is_none() {
                    return Err(self.refusal_plain("Orrery could not read the restarted Codex's account"));
                }
            }
            let (now, then) = (c.account.borrow().clone(), self.session_account.borrow().clone());
            if let (Some(now), Some(then)) = (now, then)
                && let Some(switched) = self.account_refusal(&now, &then)
            {
                return Err(config_refusal(switched));
            }
            if !c.account_updated.get() {
                return Ok(());
            }
        }
    }

    fn refusal_plain(&self, why: &str) -> OrreryError {
        OrreryError::new(ErrorCode::AgentTransport, format!("agent {}: {why}", self.agent_id()))
    }

    async fn start_replacement(self: &Rc<Self>, stopped: Stopped<'_>) -> Result<()> {
        let c = self.connect(true, stopped).await?;
        let refused = |error: OrreryError| self.refused_replacement(error, stopped);
        self.verify_config(&c, None).await.map_err(refused)?;
        // The synchronous `account_updated` test right before thread/resume is sent (and below, right
        // before the replacement is published) fences any update Codex sent during the awaits.
        self.check_account(&c).await.map_err(refused)?;
        // And the same synchronous fence for an environment connection, before the resume and right
        // before the replacement is published.
        self.environment_fence(&c).map_err(config_refusal).map_err(refused)?;
        let thread_id = self.thread_id();
        let resumed = self.resume_on(&c, &thread_id).await.map_err(refused)?;
        let verified = self.verify_config(&c, Some(&thread_id)).await.map_err(refused)?;
        self.check_account(&c).await.map_err(refused)?;
        self.environment_fence(&c).map_err(config_refusal).map_err(refused)?;
        self.foreign_mcp_fence(&c).map_err(refused)?;
        if let Some(late) = stopped() {
            return Err(late);
        }
        *self.conn.borrow_mut() = Some(c.clone());
        self.lost.take();
        // A new process: usage limits start over, and the account is the one just confirmed.
        self.forget_limits();
        self.account_problem.take();
        if resumed.model.is_some() {
            *self.model.borrow_mut() = resumed.model;
        }
        self.logger().info(
            "Codex app-server restarted on the same thread",
            json!({ "threadId": thread_id, "crashes": self.crashes.borrow().len() }),
        );
        self.record_config(&verified);
        self.read_rate_limits_soon(&c);
        Ok(())
    }

    /// A replacement that failed or was cancelled is stopped, and has to be seen gone like an exited
    /// one: otherwise the next prompt could start a third app-server beside it. Returns the restart's
    /// failure.
    async fn failed_restart(self: &Rc<Self>, error: OrreryError, stopped: Stopped<'_>) -> OrreryError {
        let replacement = self.starting.borrow().clone();
        if let Some(replacement) = replacement {
            replacement.close_because("closed after a failed restart");
            if let Err(unconfirmed) = self.confirm_gone(&replacement, "Orrery was starting").await {
                return unconfirmed;
            }
        }
        if let Some(why) = stopped() {
            return why;
        }
        self.crashes.borrow_mut().push_back(self.now());
        let failure = self.refusal(
            ErrorCode::AgentTransport,
            &format!("Orrery could not restart the Codex app-server: {}", error.message()),
            Value::Null,
        );
        if self.recent_crashes() < self.setup.limits.crash_limit {
            return failure;
        }
        self.break_session(self.crash_loop(&failure));
        self.broken().unwrap_or(failure)
    }
}
