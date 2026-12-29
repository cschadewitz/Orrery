//! Stops this process where it has just taken a file lock, for a test that kills it there
//! (packages/integrations/test/journal-crash-barrier.ts). Only with the `faults` feature, which no
//! released program has.
//!
//! The TypeScript daemon is stopped by a module that Node loads before it. That module also names its
//! files in `ORRERY_TEST_LOCK_BARRIER`, for the program that takes the TypeScript daemon's place.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, fs, io, thread};

use orrery_js::json;
use orrery_sys::fs::faults;

const VARIABLE: &str = "ORRERY_TEST_LOCK_BARRIER";

/// Stands at the lock whose path the test writes to the file at `arm`.
struct Barrier {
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
            arm: file("arm")?,
            ready: file("ready")?,
            held: AtomicBool::new(false),
        })
    }

    /// Makes the rename that publishes the chosen lock, with its owner token in it (#2491), and stands still
    /// before the lock is anybody's. A hook is asked before the call, so the rename is made here.
    fn stop_at(&self, call: &faults::Call<'_>) -> io::Result<()> {
        let Some(lock) = call.dest.filter(|_| call.syscall == "rename") else {
            return Ok(());
        };
        let Some(chosen) = fs::read_to_string(&self.arm).ok() else {
            return Ok(());
        };
        if Path::new(&chosen) != Path::new(lock) || self.held.load(Ordering::SeqCst) {
            return Ok(());
        }
        let Some(token) = fs::read_dir(call.path)?.next() else {
            return Ok(());
        };
        fs::rename(call.path, lock)?;
        self.held.store(true, Ordering::SeqCst);
        fs::remove_file(&self.arm)?;
        // The file appears whole: a reader never sees it empty.
        let partial = format!("{}.tmp", self.ready);
        fs::write(
            &partial,
            Path::new(lock).join(token?.file_name()).to_string_lossy().as_bytes(),
        )?;
        fs::rename(&partial, &self.ready)?;
        loop {
            thread::park();
        }
    }
}

/// Watches this process's locks until it ends, when a test asked for that.
pub fn watch() {
    if let Some(barrier) = Barrier::from_environment() {
        std::mem::forget(faults::on(move |call| {
            if let Err(error) = barrier.stop_at(call) {
                eprintln!("{VARIABLE}: {error}");
            }
            None
        }));
    }
}
