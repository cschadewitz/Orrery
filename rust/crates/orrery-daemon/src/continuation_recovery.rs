//! Takes up what an earlier daemon was asked to go on with and did not finish: at start, and then every
//! 5 s for as long as the daemon serves. From `serveDaemon` in packages/cli/src/commands/index.ts.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Logger, Promise, caught};
use orrery_server::DaemonHandle;
use tokio::time::interval;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::first_run_recovery::first_run_requires_explicit_continuation_recovery;
use crate::recovery_log::ContinuationRecoveryLog;

const EVERY: Duration = Duration::from_secs(5);

/// Whether a person has to ask for work that had not ended to be taken up again: after a closed update
/// start, and in an app workspace whose first run has yet to recover.
pub fn explicit_recovery(closed: bool, config_dir: &str) -> bool {
    closed || first_run_requires_explicit_continuation_recovery(Path::new(config_dir))
}

/// The sweeps of one daemon. None starts any more once this is dropped.
pub struct ContinuationRecovery {
    stop: Option<DropGuard>,
    sweeps: Promise<()>,
}

impl ContinuationRecovery {
    /// `None` where nothing is taken up without being asked ([`explicit_recovery`]), and for a daemon that
    /// admits no continuations.
    pub fn start(daemon: &DaemonHandle, explicit: bool, logger: Rc<dyn Logger>) -> Option<Self> {
        let recover = daemon.recover_continuations.clone().filter(|_| !explicit)?;
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let sweeps = Promise::spawn(async move {
            // One line per change of state, never one per tick (#1197).
            let log = ContinuationRecoveryLog::new(logger);
            let mut ticks = interval(EVERY);
            while stopped.run_until_cancelled(ticks.tick()).await.is_some() {
                match caught(recover()).await {
                    Ok(()) => log.passed(),
                    Err(error) => log.failed(&error),
                }
                // A sweep that takes longer than a tick is not followed by another at once.
                ticks.reset();
            }
        });
        Some(ContinuationRecovery {
            stop: Some(stop.drop_guard()),
            sweeps,
        })
    }

    /// Starts no further sweep. What this returns ends with the one under way.
    pub fn stop(self) -> Promise<()> {
        drop(self.stop);
        self.sweeps
    }
}
