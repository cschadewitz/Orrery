//! Stops this process where it has just taken a file lock, for a test that kills it there
//! (packages/integrations/test/journal-crash-barrier.ts). Only with the `faults` feature, which no
//! released program has.
//!
//! The TypeScript daemon is stopped by a module that Node loads before it. That module also names its
//! files in `ORRERY_TEST_LOCK_BARRIER`, for the program that takes the TypeScript daemon's place.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, fs, process, thread};

use orrery_js::json;
use orrery_sys::fs::faults;

const VARIABLE: &str = "ORRERY_TEST_LOCK_BARRIER";

/// Stands at the lock whose path the test writes to the file at `arm`.
struct Barrier {
    /// How this process's own tokens start.
    own: String,
    arm: String,
    /// Written once the process stands still: the lock's owner token.
    ready: String,
    held: AtomicBool,
}

impl Barrier {
    fn from_environment() -> Option<Self> {
        let files = json::parse(&env::var(VARIABLE).ok()?).ok()?;
        let file = |name: &str| Some(files.get(name)?.as_str()?.to_owned());
        Some(Barrier {
            own: format!("owner.{}.", process::id()),
            arm: file("arm")?,
            ready: file("ready")?,
            held: AtomicBool::new(false),
        })
    }

    /// Before a token that has been written is closed, and so before its lock is anybody's.
    fn stop_at(&self, call: &faults::Call<'_>) {
        let token = Path::new(call.path);
        let name = token.file_name().and_then(OsStr::to_str).unwrap_or_default();
        if call.syscall != "close" || !name.starts_with(&self.own) || !name.ends_with(".json") {
            return;
        }
        let chosen = fs::read_to_string(&self.arm).ok();
        if chosen.as_deref().map(Path::new) != token.parent() || self.held.swap(true, Ordering::SeqCst) {
            return;
        }
        // The file appears whole: a reader never sees it empty.
        let partial = format!("{}.tmp", self.ready);
        let told = fs::remove_file(&self.arm)
            .and_then(|()| fs::write(&partial, call.path))
            .and_then(|()| fs::rename(&partial, &self.ready));
        if let Err(error) = told {
            eprintln!("{VARIABLE}: {error}");
        }
        loop {
            thread::park();
        }
    }
}

/// Watches this process's locks until it ends, when a test asked for that.
pub fn watch() {
    if let Some(barrier) = Barrier::from_environment() {
        std::mem::forget(faults::on(move |call| {
            barrier.stop_at(call);
            None
        }));
    }
}
