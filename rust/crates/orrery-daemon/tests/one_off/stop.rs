//! A daemon that stops during a start: from one of its writes on, every write fails, as if the process had
//! ended before it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Call};
use orrery_testkit::TempWorkspace;

/// What a start writes: the workflow, protected inputs and events, the journal of admissions, the runs'
/// logs, and who owns which run.
const WRITTEN: [&str; 5] = [
    "/private-workflows/",
    "/private-execution/",
    "/admission-retries/",
    "/runs/",
    "/ownership.json",
];

/// Where a call puts something for good: a document in its place, or a line in a log. Locks go on
/// working, as those of a process that ended are free.
fn written(call: &Call<'_>) -> Option<String> {
    let place = match call.syscall {
        "rename" | "link" => call.dest?,
        "write" if call.path.ends_with(".jsonl") => call.path,
        _ => return None,
    };
    let place = place.replace('\\', "/");
    (WRITTEN.iter().any(|part| place.contains(part)) && !place.contains(".lock")).then_some(place)
}

#[derive(Default)]
struct Writes {
    made: AtomicUsize,
    allowed: AtomicUsize,
}

/// The writes in one directory.
pub struct Stop {
    writes: Arc<Writes>,
    _guard: faults::Guard,
}

impl Stop {
    /// The daemon over `dir` ends before its `n`th write from now on, counted from 0. The next daemon there
    /// writes once this is dropped.
    pub fn before(dir: &TempWorkspace, n: usize) -> Self {
        let writes = Arc::new(Writes {
            made: AtomicUsize::new(0),
            allowed: AtomicUsize::new(n),
        });
        let (counted, dir) = (writes.clone(), dir.path().to_str().unwrap().replace('\\', "/"));
        let guard = faults::on(move |call| {
            let own = written(call).is_some_and(|place| place.starts_with(&dir));
            let ended = || counted.made.fetch_add(1, Ordering::SeqCst) >= counted.allowed.load(Ordering::SeqCst);
            (own && ended()).then(|| NodeError::of("EIO", call.syscall))
        });
        Stop { writes, _guard: guard }
    }

    /// The writes it made or tried.
    pub fn writes(&self) -> usize {
        self.writes.made.load(Ordering::SeqCst)
    }
}
