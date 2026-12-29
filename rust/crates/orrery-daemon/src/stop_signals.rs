//! Being told to stop, as a Node program that listens once for `SIGINT` and `SIGTERM` is: the first one
//! asks it to end, and from then on both have their default action, so a second one ends it at once.
//!
//! A CLI whose child this program is hands on what it is told, as a signal of its own (`HANDED_ON` in
//! packages/cli/src/rust-daemon.ts): whoever signals every process of a terminal or of a service has
//! reached this one too, and one request must not count as two.

use orrery_base::{OrreryError, Result};
#[cfg(unix)]
use tokio::signal::unix::{Signal, SignalKind, signal};

/// The signals that stop the daemon. Until this exists they have their default action.
pub struct StopSignals {
    #[cfg(unix)]
    streams: [Signal; 2],
    #[cfg(unix)]
    handed_on: Option<Signal>,
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
}

#[cfg(unix)]
impl StopSignals {
    /// `of_cli` is whether this program is the child of a CLI.
    pub fn listen(of_cli: bool) -> Result<StopSignals> {
        let listen = |kind| signal(kind).map_err(OrreryError::foreign);
        let handed_on = of_cli.then(|| listen(SignalKind::user_defined2())).transpose()?;
        Ok(StopSignals {
            streams: [listen(SignalKind::interrupt())?, listen(SignalKind::terminate())?],
            handed_on,
        })
    }

    pub async fn told(mut self) {
        let Some(handed_on) = &mut self.handed_on else {
            return sent(&mut self.streams).await;
        };
        tokio::select! {
            () = sent(&mut self.streams) => {}
            _ = handed_on.recv() => {
                // What the CLI was sent may only now be on its way to this process.
                tokio::task::spawn_local(async move { sent(&mut self.streams).await });
            }
        }
    }
}

#[cfg(unix)]
async fn sent([interrupt, terminate]: &mut [Signal; 2]) {
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
}

#[cfg(unix)]
impl Drop for StopSignals {
    fn drop(&mut self) {
        for signal in [SignalKind::interrupt(), SignalKind::terminate()] {
            orrery_sys::process::default_action(signal.as_raw_value());
        }
    }
}

#[cfg(windows)]
impl StopSignals {
    /// A Ctrl+C reaches every process of the console by itself, so a CLI hands nothing on.
    pub fn listen(_of_cli: bool) -> Result<StopSignals> {
        Ok(StopSignals {
            ctrl_c: tokio::signal::windows::ctrl_c().map_err(OrreryError::foreign)?,
        })
    }

    pub async fn told(mut self) {
        self.ctrl_c.recv().await;
    }
}

/// Tokio keeps its handler for as long as the program runs, so the default action is done here.
#[cfg(windows)]
impl Drop for StopSignals {
    fn drop(&mut self) {
        const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;
        if let Ok(mut ctrl_c) = tokio::signal::windows::ctrl_c() {
            tokio::task::spawn_local(async move {
                ctrl_c.recv().await;
                std::process::exit(STATUS_CONTROL_C_EXIT.cast_signed());
            });
        }
    }
}
