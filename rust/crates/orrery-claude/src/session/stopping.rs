//! Stopping a session's Claude Code (#1120, #1951), on this machine or another (#1130).

use std::cell::{Cell, OnceCell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::Signal;
use orrery_base::{AbortController, Logger, OrreryError, Promise, Result, json};

use crate::process::OwnedClaudeProcess;
use crate::remote::{ClaudeSdkRemoteLaunch, claude_sdk_remote_cleanup_unconfirmed};

/// How long a claude that outlived its input's end has to exit on SIGTERM before it is SIGKILLed.
const TERM_SETTLE: Duration = Duration::from_secs(2);
/// How long cleanup waits for the exit after the kill before it gives up observing it.
const KILL_SETTLE: Duration = Duration::from_secs(1);

/// Whether `work` settles in time.
async fn within(time: Duration, work: impl Future) -> bool {
    tokio::time::timeout(time, work).await.is_ok()
}

/// One stop on the other machine: its outcome is evidence only for what that stop took.
#[derive(Clone)]
pub(super) struct RemoteStop {
    /// Whether it takes what Claude Code started too.
    everything: bool,
    outcome: Promise<Result<()>>,
}

/// One Claude Code process and what stopping it takes.
pub(super) struct Stopping {
    pub(super) agent_id: String,
    /// Started here, or the one a spare started; either way the session's own from now on.
    pub(super) process: Rc<OwnedClaudeProcess>,
    pub(super) remote: Option<ClaudeSdkRemoteLaunch>,
    pub(super) logger: Rc<dyn Logger>,
    /// Whether stopping this session stops everything Claude Code started, not only Claude Code (#1951,
    /// `kill_tree`). A normal close does not: what Claude started (a dev server, a watcher) keeps running. A
    /// stuck or failed session and a revoked host grant do. On another machine this is about what runs there
    /// (#1952): the local process is ssh, whose group always goes. On Windows every stop ends Claude Code's own process only
    /// (`process`).
    tree: Cell<bool>,
    /// Whether Orrery ends this session. On another machine, a Claude Code that ended before that takes
    /// everything.
    closing: Cell<bool>,
    /// Set once teardown is past its kills: a later ask for everything kills it there and then.
    kills_done: Cell<bool>,
    /// The last stop on the other machine.
    remote_stopped: RefCell<Option<RemoteStop>>,
    terminated: OnceCell<Promise<Result<()>>>,
}

impl Stopping {
    pub(super) fn new(
        agent_id: &str,
        process: Rc<OwnedClaudeProcess>,
        remote: Option<ClaudeSdkRemoteLaunch>,
        logger: Rc<dyn Logger>,
    ) -> Self {
        Self {
            agent_id: agent_id.to_owned(),
            process,
            tree: Cell::new(false),
            closing: Cell::new(false),
            remote,
            logger,
            kills_done: Cell::new(false),
            remote_stopped: RefCell::new(None),
            terminated: OnceCell::new(),
        }
    }

    /// What Claude Code started goes too, also when this is asked while a normal close runs.
    pub(super) fn take_everything(&self) {
        if !self.tree.replace(true) && self.kills_done.get() && self.process.spawned() {
            self.process.kill_tree();
            self.stop_remote();
        }
    }

    /// Orrery ends this session from here on. The other machine is told whether that is a normal close, which
    /// goes ahead of the input's end.
    pub(super) fn close(&self) {
        self.closing.set(true);
        if let Some(remote) = &self.remote {
            (remote.leave_on_end)(!self.tree.get());
        }
    }

    /// Whether Orrery's own process goes with its group: what Claude started goes too, or it is ssh.
    fn takes_group(&self) -> bool {
        self.tree.get() || self.remote.is_some()
    }

    /// On another machine, Claude Code is stopped there too, over a connection of its own (#1130), with what it
    /// started unless this is a normal close. A stop that cannot be confirmed is no evidence the process is gone: `terminated` fails and so
    /// does `close`, with reason `remote-cleanup-unconfirmed`.
    pub(super) fn stop_remote(&self) -> RemoteStop {
        let Some(remote) = &self.remote else {
            return RemoteStop {
                everything: true,
                outcome: Promise::resolved(Ok(())),
            };
        };
        let everything = self.tree.get() || !self.closing.get();
        let mut stopped = self.remote_stopped.borrow_mut();
        if let Some(asked) = stopped.as_ref().filter(|asked| asked.everything || !everything) {
            return asked.clone();
        }
        let outcome = {
            let (stop, host, agent_id, logger) = (
                (remote.stop)(everything),
                remote.host_id.clone(),
                self.agent_id.clone(),
                self.logger.clone(),
            );
            Promise::spawn(async move {
                stop.await.map_err(|reason| {
                    logger.warn(
                        "Orrery could not confirm that Claude Code stopped on the remote host",
                        json!({ "agentId": agent_id, "host": host, "reason": reason }),
                    );
                    claude_sdk_remote_cleanup_unconfirmed(&agent_id, &host, &reason)
                })
            })
        };
        let stop = RemoteStop { everything, outcome };
        *stopped = Some(stop.clone());
        stop
    }

    /// Settles once the process is gone, and so is what this launch started on another machine, and what it
    /// started here when this stop is one that takes everything. Asked only once there is a process.
    pub(super) fn terminated(self: &Rc<Self>) -> Promise<Result<()>> {
        let watch = || {
            let stopping = self.clone();
            Promise::spawn(async move {
                stopping.process.exited().await;
                if stopping.takes_group() {
                    stopping.process.kill_tree();
                }
                stopping.confirmed().await
            })
        };
        self.terminated.get_or_init(watch).clone()
    }

    /// The other machine's evidence that Claude Code, and after any but a normal close also what it started,
    /// does not run there.
    pub(super) async fn confirmed(&self) -> Result<()> {
        if !self.process.spawned() {
            return Ok(());
        }
        loop {
            let asked = self.stop_remote();
            let outcome = asked.outcome.await;
            // Everything was asked for meanwhile: that stop is the one that counts, not this one.
            if asked.everything || !self.tree.get() {
                return outcome;
            }
        }
    }

    /// Its input has ended: give claude `exit_grace` to exit; then SIGTERM it, and SIGKILL it after
    /// [`TERM_SETTLE`] more. When the stop takes everything, it and what it started are SIGKILLed instead of
    /// SIGTERM, and again once claude has exited.
    pub(super) async fn see_out(&self, exit_grace: Duration, abort: &AbortController) {
        let process = &self.process;
        if process.spawned() && !within(exit_grace, process.exited()).await {
            // On another machine the local process is ssh: it goes, and the stop there asks Claude Code first.
            if !self.takes_group() {
                self.logger.warn(
                    "claude did not exit after its input ended; stopping it",
                    json!({ "agentId": self.agent_id }),
                );
                process.kill(Signal::TERM);
                within(TERM_SETTLE, process.exited()).await;
            }
            if !process.exit_observed() {
                self.logger.warn(
                    "claude did not exit; killing it",
                    json!({ "agentId": self.agent_id, "everything": self.tree.get() }),
                );
                if self.takes_group() {
                    process.kill_tree();
                } else {
                    process.kill(Signal::KILL);
                }
                abort.abort_default();
                within(KILL_SETTLE, process.exited()).await;
            }
        }
        // What Claude started goes too only when this stop takes everything.
        if process.spawned() && self.takes_group() {
            process.kill_tree();
        }
        self.kills_done.set(true);
        abort.abort_default();
    }

    /// What a failed open attaches: the exit it could not observe, or that there is nothing left.
    pub(super) fn exit_evidence(self: &Rc<Self>) -> Promise<Result<()>> {
        if self.process.spawned() && !self.process.exit_observed() {
            self.terminated()
        } else {
            Promise::resolved(Ok(()))
        }
    }

    /// An error of the session's agent.
    pub(super) fn error(&self, code: orrery_base::ErrorCode, what: &str) -> OrreryError {
        OrreryError::new(code, format!("agent {}: {what}", self.agent_id))
    }
}
