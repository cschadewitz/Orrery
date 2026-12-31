//! Stopping the work an ended parent run left on a remote (#2606). From
//! packages/daemon/src/delegation/cleanup.ts.
//!
//! A session settles its own delegation, but only while it lives: a remote that could not be reached for the
//! length of a cancel, or that refused the credential mid-step, keeps running work nobody waits for. This looks
//! at the receipts (`receipts`) from the daemon itself, and settles what is left once the remote answers again:
//!
//! - a `cancel-pending` receipt, whatever its parent run does now: the cancel was already decided;
//! - any other receipt that is not settled, once its parent run has ended and no session of that run is open
//!   here. An ended run is never taken up again, so nothing will follow that work.
//!
//! It acts only on the workspace the receipt was made in, as the remote's current enrollment names it, and
//! proves the daemon there like a session does. So it also stops the work of an earlier enrollment, whose
//! credential may be gone. A key can be fenced only by the principal that sent it. A run can be cancelled by any
//! principal that may control it there: the same one under a new credential, as a renewed enrollment is, or one
//! that is not limited to its own runs. To another such a run is not there; it goes on, and its receipt stays
//! open.
//!
//! Nothing is dialled while there is nothing to settle. A remote that cannot be reached is tried again after a
//! wait that doubles up to `MAX_WAIT_MS`; a session that opens there, or a new enrollment, ends the wait.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures_util::future::join_all;
use orrery_base::{AbortController, AbortSignal, Clock, Logger, Promise, Result, json, silent_logger, system_clock};
use orrery_contracts::agents::AgentSession;
use orrery_model::RemoteDaemonSpec;
use tokio::time::{MissedTickBehavior, interval};

use crate::daemon_session::{SettleLeft, settle_left_delegations};
use crate::enrollment::{Enrollment, enrollment_in_progress, read_enrollment};
use crate::factory::{MakeTunnel, connect_enrolled, tunnel_transport};
use crate::purposes::DEFAULT_PURPOSE;
use crate::receipts::{DelegationReceipt, DelegationReceiptState, DelegationReceipts, ParentActive};
use crate::remote::{remote_files, remote_profile};
use crate::remote_client::js_string;

/// How often the receipts are looked at.
const LOOK_MS: u64 = 5_000;
/// The first wait after a remote could not be settled with, and the longest.
const FIRST_WAIT_MS: i64 = 5_000;
const MAX_WAIT_MS: i64 = 5 * 60_000;

/// The delegated sessions open in this process, by parent run.
#[derive(Default)]
pub struct DelegationActivity {
    runs: RefCell<HashMap<String, usize>>,
    /// How many sessions each remote has had.
    opened: RefCell<HashMap<String, u64>>,
}

impl DelegationActivity {
    /// A session to `remote_id` opened for `run_id`; it is over once every process of it has ended.
    pub fn opened(self: &Rc<Self>, remote_id: &str, run_id: Option<String>, session: &Rc<dyn AgentSession>) {
        *self.opened.borrow_mut().entry(remote_id.to_owned()).or_default() += 1;
        let Some(run_id) = run_id else { return };
        *self.runs.borrow_mut().entry(run_id.clone()).or_default() += 1;
        let (activity, terminated, closed) = (self.clone(), session.terminated(), session.closed());
        drop(Promise::spawn(async move {
            match terminated {
                Some(terminated) => drop(terminated.await),
                None => closed.await,
            }
            let mut runs = activity.runs.borrow_mut();
            if let Some(left) = runs.get_mut(&run_id) {
                *left -= 1;
                if *left == 0 {
                    runs.remove(&run_id);
                }
            }
        }));
    }

    /// Whether a session of this parent run is open here.
    pub fn has(&self, run_id: &str) -> bool {
        self.runs.borrow().contains_key(run_id)
    }

    /// How many sessions opened to a remote so far: one more says that it can be reached.
    fn sessions(&self, remote_id: &str) -> u64 {
        self.opened.borrow().get(remote_id).copied().unwrap_or_default()
    }
}

pub struct DelegationCleanupOptions {
    /// The config's remotes, read at each look.
    pub remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
    pub config_dir: String,
    /// Where delegation receipts are kept: the store's `delegations/`.
    pub receipts_dir: String,
    /// Whether a parent run is still going on. A failure leaves its delegations alone for now.
    pub parent_active: ParentActive,
    pub activity: Rc<DelegationActivity>,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    /// Test seam: the tunnel for a profile.
    pub tunnel: Option<MakeTunnel>,
    /// Test seam: how often a cancelled run is read.
    pub poll_ms: Option<i64>,
    /// Test seam: how often the receipts are looked at.
    pub look_ms: Option<u64>,
}

impl DelegationCleanupOptions {
    pub fn new(
        remotes: Rc<dyn Fn() -> Vec<RemoteDaemonSpec>>,
        config_dir: impl Into<String>,
        receipts_dir: impl Into<String>,
        parent_active: ParentActive,
    ) -> Self {
        DelegationCleanupOptions {
            remotes,
            config_dir: config_dir.into(),
            receipts_dir: receipts_dir.into(),
            parent_active,
            activity: Rc::default(),
            logger: silent_logger(),
            clock: system_clock(),
            tunnel: None,
            poll_ms: None,
            look_ms: None,
        }
    }
}

struct Waiting {
    /// Not before this time.
    until: i64,
    /// How long the next failure waits.
    next: i64,
    /// The enrollment the last attempt was made under.
    credential_id: String,
    /// The sessions that had opened there by then.
    sessions: u64,
}

/// Whether `receipt` can be settled under `enrollment`: the same workspace, and an identity that may.
fn settleable_under(receipt: &DelegationReceipt, enrollment: &Enrollment) -> bool {
    receipt.binding.workspace_id == enrollment.workspace_id
        && (receipt.remote_run_id.is_some() || receipt.binding.principal_id == enrollment.principal_id)
}

/// The daemon's looks at what is left. None starts any more once this is dropped.
pub struct DelegationCleanup {
    stop: AbortController,
    looks: Promise<()>,
}

impl DelegationCleanup {
    pub fn start(options: DelegationCleanupOptions) -> Self {
        let stop = AbortController::new();
        let cleaner = Cleaner {
            receipts: DelegationReceipts::new(&options.receipts_dir),
            options,
            waiting: RefCell::default(),
            stop: stop.signal(),
        };
        DelegationCleanup {
            looks: Promise::spawn(async move { cleaner.run().await }),
            stop,
        }
    }

    /// Stop looking and give up what is under way; its receipts stay for the next start.
    pub async fn close(self) {
        self.stop.abort_default();
        self.looks.clone().await;
    }
}

impl Drop for DelegationCleanup {
    fn drop(&mut self) {
        self.stop.abort_default();
    }
}

struct Cleaner {
    options: DelegationCleanupOptions,
    receipts: DelegationReceipts,
    waiting: RefCell<HashMap<String, Waiting>>,
    stop: AbortSignal,
}

impl Cleaner {
    async fn run(&self) {
        let mut ticks = interval(Duration::from_millis(self.options.look_ms.unwrap_or(LOOK_MS)));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let failing = Cell::new(false);
        while self.stop.race(ticks.tick()).await.is_ok() {
            match self.look().await {
                Ok(()) => failing.set(false),
                // Once each time it starts to fail, not at every look.
                Err(error) if !failing.replace(true) => {
                    let fields = json!({ "error": js_string(&error) });
                    let logger = &self.options.logger;
                    logger.warn("delegation receipts could not be looked at", fields);
                }
                Err(_) => {}
            }
        }
    }

    async fn look(&self) -> Result<()> {
        let remotes = (self.options.remotes)();
        if remotes.is_empty() {
            return Ok(());
        }
        let mut left = self.left().await?;
        self.waiting.borrow_mut().retain(|id, _| left.contains_key(id));
        // Side by side: one remote that does not answer never holds up another.
        let settling = remotes
            .iter()
            .filter_map(|remote| left.remove(&remote.id).map(|found| self.settle(remote, found)));
        join_all(settling).await;
        Ok(())
    }

    /// What is left to settle on each remote.
    async fn left(&self) -> Result<HashMap<String, Vec<DelegationReceipt>>> {
        let mut by_remote: HashMap<String, Vec<DelegationReceipt>> = HashMap::new();
        for receipt in self.receipts.open()?.receipts {
            if receipt.state != DelegationReceiptState::CancelPending
                && (self.options.activity.has(&receipt.parent_run_id)
                    || (self.options.parent_active)(&receipt.parent_run_id)
                        .await
                        .unwrap_or(true))
            {
                continue;
            }
            by_remote.entry(receipt.profile.clone()).or_default().push(receipt);
        }
        Ok(by_remote)
    }

    async fn settle(&self, remote: &RemoteDaemonSpec, found: Vec<DelegationReceipt>) {
        let files = remote_files(&self.options.config_dir, remote);
        if self.stop.aborted() || enrollment_in_progress(&files.enrollment_file) {
            return;
        }
        // For a record that cannot be read, whatever delegates there refuses and says so; nothing can be
        // settled under it.
        let Ok(Some(record)) = read_enrollment(&files.enrollment_file, DEFAULT_PURPOSE) else {
            return;
        };
        let mine: Vec<_> = found
            .into_iter()
            .filter(|receipt| settleable_under(receipt, &record))
            .collect();
        if mine.is_empty() {
            return;
        }
        let sessions = self.options.activity.sessions(&remote.id);
        let now = self.options.clock.now();
        let mut wait = FIRST_WAIT_MS;
        if let Some(before) = self.waiting.borrow().get(&remote.id)
            && before.credential_id == record.credential_id
        {
            // A session that opened there since proves the remote answers: its wait is over.
            if now < before.until && before.sessions == sessions {
                return;
            }
            wait = before.next;
        }
        let count = mine.len();
        let settled = self.settle_with(remote, mine).await;
        if self.stop.aborted() {
            return;
        }
        let logger = &self.options.logger;
        let open = *settled.as_ref().unwrap_or(&count);
        if open < count {
            let fields = json!({ "remote": remote.id, "delegations": count - open });
            logger.info("work left on a remote by ended runs was stopped", fields);
        }
        if open == 0 {
            self.waiting.borrow_mut().remove(&remote.id);
            return;
        }
        self.waiting.borrow_mut().insert(
            remote.id.clone(),
            Waiting {
                until: self.options.clock.now() + wait,
                next: (wait * 2).min(MAX_WAIT_MS),
                credential_id: record.credential_id,
                sessions,
            },
        );
        // Said once for each time it starts, not at every attempt.
        if wait == FIRST_WAIT_MS {
            let mut fields = json!({ "remote": remote.id, "delegations": open });
            if let Err(error) = settled {
                fields["error"] = json!(error.message());
            }
            logger.warn(
                "work left on a remote by ended runs is not stopped yet; it is tried again",
                fields,
            );
        }
    }

    /// How many of `found` are still open after one attempt.
    async fn settle_with(&self, remote: &RemoteDaemonSpec, found: Vec<DelegationReceipt>) -> Result<usize> {
        let profile = remote_profile(remote)?;
        let files = remote_files(&self.options.config_dir, remote);
        let tunnel = self.options.tunnel.as_ref();
        let connected = connect_enrolled(remote, &profile, &files, tunnel, Some(&self.stop)).await?;
        let count = found.len();
        let allowed: Vec<_> = found
            .into_iter()
            .filter(|receipt| settleable_under(receipt, &connected.enrollment))
            .collect();
        // An enrollment that changed since it was first read may not settle all of them: those stay open.
        let kept = count - allowed.len();
        let left = SettleLeft {
            profile: remote.id.clone(),
            remote_name: profile.name,
            transport: tunnel_transport(connected.tunnel),
            token: connected.token,
            workspace_id: connected.enrollment.workspace_id,
            principal_id: connected.enrollment.principal_id,
            receipts: self.receipts.clone(),
            logger: self.options.logger.clone(),
            clock: self.options.clock.clone(),
            poll_ms: self.options.poll_ms.filter(|ms| *ms != 0),
            stop: self.stop.clone(),
        };
        Ok(kept + settle_left_delegations(left, allowed).await?)
    }
}
