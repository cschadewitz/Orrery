//! Stopping a session's Claude Code (#1120, #1951), on this machine or another (#1130).

use std::cell::{Cell, OnceCell};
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

/// One Claude Code process and what stopping it takes.
pub(super) struct Stopping {
    pub(super) agent_id: String,
    /// Started here, or the one a spare started; either way the session's own from now on.
    pub(super) process: Rc<OwnedClaudeProcess>,
    pub(super) remote: Option<ClaudeSdkRemoteLaunch>,
    pub(super) logger: Rc<dyn Logger>,
    /// Whether stopping this session stops Claude Code's whole process group, not only Claude Code (#1951). A
    /// normal close does not: what Claude started (a dev server, a watcher) keeps running. A stuck or failed
    /// session and a revoked host grant do. On another machine the local process is ssh, whose group always
    /// goes, as before (#1952). On Windows every stop ends Claude Code's own process only (`process`).
    tree: Cell<bool>,
    /// Set once teardown is past its kills: a later ask for the group kills it there and then.
    kills_done: Cell<bool>,
    remote_stopped: OnceCell<Promise<Result<()>>>,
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
            tree: Cell::new(remote.is_some()),
            remote,
            logger,
            kills_done: Cell::new(false),
            remote_stopped: OnceCell::new(),
            terminated: OnceCell::new(),
        }
    }

    /// The whole process group goes too, also when this is asked while a normal close runs.
    pub(super) fn take_the_group(&self) {
        if !self.tree.replace(true) && self.kills_done.get() && self.process.spawned() {
            self.process.kill_group(Signal::KILL);
        }
    }

    /// On another machine, what this launch started there is stopped there too, over a connection of its own
    /// (#1130). A stop that cannot be confirmed is no evidence the process is gone: `terminated` fails and so
    /// does `close`, with reason `remote-cleanup-unconfirmed`.
    pub(super) fn stop_remote(&self) -> Promise<Result<()>> {
        let Some(remote) = &self.remote else {
            return Promise::resolved(Ok(()));
        };
        let start = || {
            let (stop, host, agent_id, logger) = (
                (remote.stop)(),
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
        self.remote_stopped.get_or_init(start).clone()
    }

    /// Settles once the process is gone, and so is what this launch started on another machine, and its group
    /// when this stop is one that takes the group. Asked only once there is a process.
    pub(super) fn terminated(self: &Rc<Self>) -> Promise<Result<()>> {
        let watch = || {
            let stopping = self.clone();
            Promise::spawn(async move {
                stopping.process.exited().await;
                if stopping.tree.get() {
                    stopping.process.kill_group(Signal::KILL);
                }
                stopping.confirmed().await
            })
        };
        self.terminated.get_or_init(watch).clone()
    }

    /// The other machine's evidence that nothing of a started Claude Code runs there.
    pub(super) async fn confirmed(&self) -> Result<()> {
        if self.process.spawned() {
            self.stop_remote().await
        } else {
            Ok(())
        }
    }

    /// Its input has ended: give claude `exit_grace` to exit; then SIGTERM it, and SIGKILL it after
    /// [`TERM_SETTLE`] more. When the stop takes the group, that is SIGKILLed instead of SIGTERM, and again
    /// once claude has exited.
    pub(super) async fn see_out(&self, exit_grace: Duration, abort: &AbortController) {
        let process = &self.process;
        if process.spawned() && !within(exit_grace, process.exited()).await {
            if !self.tree.get() {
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
                    json!({ "agentId": self.agent_id, "group": self.tree.get() }),
                );
                if self.tree.get() {
                    process.kill_group(Signal::KILL);
                } else {
                    process.kill(Signal::KILL);
                }
                abort.abort_default();
                within(KILL_SETTLE, process.exited()).await;
            }
        }
        // What Claude started in its group goes too only when this stop takes the group.
        if process.spawned() && self.tree.get() {
            process.kill_group(Signal::KILL);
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
