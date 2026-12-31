//! Whether anything is left in a process group, as a signal-0 probe of it finds.

/// What a probe finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessGroupFound {
    Alive,
    /// Only on ESRCH.
    Gone,
    Unknown,
}

pub fn probe_process_group(pgid: u32) -> ProcessGroupFound {
    // No process groups there: the probe's ESRCH would say nothing about what Claude started (#1803).
    if cfg!(windows) {
        return ProcessGroupFound::Unknown;
    }
    let Ok(pgid) = i32::try_from(pgid) else {
        return ProcessGroupFound::Unknown;
    };
    match orrery_sys::process::kill(-pgid, 0) {
        Ok(()) => ProcessGroupFound::Alive,
        Err(error) if error.is("ESRCH") => ProcessGroupFound::Gone,
        // EPERM (a member Orrery may not signal) or anything else proves nothing.
        Err(_) => ProcessGroupFound::Unknown,
    }
}
