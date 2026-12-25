//! Being told to stop, as a Node program that listens once for `SIGINT` and `SIGTERM` is: the first one
//! asks it to end, and from then on both have their default action, so a second one ends it at once.

use orrery_base::{OrreryError, Result};
#[cfg(unix)]
use tokio::signal::unix::SignalKind;

/// The signals that stop the daemon. Until this exists they have their default action.
pub struct StopSignals {
    #[cfg(unix)]
    streams: [tokio::signal::unix::Signal; 2],
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
}

#[cfg(unix)]
impl StopSignals {
    pub fn listen() -> Result<StopSignals> {
        use tokio::signal::unix::signal;
        let listen = |kind| signal(kind).map_err(OrreryError::foreign);
        Ok(StopSignals {
            streams: [listen(SignalKind::interrupt())?, listen(SignalKind::terminate())?],
        })
    }

    pub async fn told(&mut self) {
        let [interrupt, terminate] = &mut self.streams;
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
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
    pub fn listen() -> Result<StopSignals> {
        Ok(StopSignals {
            ctrl_c: tokio::signal::windows::ctrl_c().map_err(OrreryError::foreign)?,
        })
    }

    pub async fn told(&mut self) {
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
