//! Takes up what an earlier daemon was asked to go on with and did not finish: at start, and then every
//! 5 s for as long as the daemon serves. From `serveDaemon` in packages/cli/src/commands/index.ts.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Logger, Promise};
use orrery_server::DaemonHandle;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::first_run_recovery::first_run_requires_explicit_continuation_recovery;
use crate::recovery_log::ContinuationRecoveryLog;

const EVERY: Duration = Duration::from_secs(5);

/// The sweeps of one daemon. None starts any more once this is dropped.
pub struct ContinuationRecovery {
    stop: Option<DropGuard>,
    sweeps: Promise<()>,
}

impl ContinuationRecovery {
    /// `None` where nothing is taken up without being asked: a daemon that admits no continuations, a
    /// closed update start, and an app workspace whose first run has yet to recover.
    pub fn start(daemon: &DaemonHandle, closed: bool, config_dir: &str, logger: Rc<dyn Logger>) -> Option<Self> {
        let recover = daemon.recover_continuations.clone()?;
        if closed || first_run_requires_explicit_continuation_recovery(Path::new(config_dir)) {
            return None;
        }
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let sweeps = Promise::spawn(async move {
            // One line per change of state, never one per tick (#1197).
            let log = ContinuationRecoveryLog::new(logger);
            let mut ticks = interval(EVERY);
            // A sweep that takes longer than a tick is not followed by another at once.
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            while stopped.run_until_cancelled(ticks.tick()).await.is_some() {
                match recover().await {
                    Ok(()) => log.passed(),
                    Err(error) => log.failed(&error),
                }
            }
        });
        Some(ContinuationRecovery {
            stop: Some(stop.drop_guard()),
            sweeps,
        })
    }

    /// Starts no further sweep.
    pub fn stop(&mut self) {
        self.stop = None;
    }

    /// Waits for the sweep under way, after [`Self::stop`].
    pub async fn finished(self) {
        self.sweeps.await;
    }
}
