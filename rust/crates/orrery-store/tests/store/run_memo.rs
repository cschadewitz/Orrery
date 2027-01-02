//! What is kept of a run's log between two lists (#2683), and what makes it be read again.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{ErrorCode, FakeClock, OrreryError, Result};
use orrery_store::{EventStore, InMemoryEventStore, JsonlEventStore, RunMemo, of_each_run};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, run_started};

const RUN: &str = "run_a";

fn jsonl(dir: &TempDir) -> JsonlEventStore {
    JsonlEventStore::new(dir.path(), Rc::new(FakeClock::new()), None)
}

#[tokio::test(flavor = "local")]
async fn reads_a_runs_log_once_until_it_changes() {
    let dir = TempDir::new();
    let stores: [Rc<dyn EventStore>; 2] = [
        Rc::new(InMemoryEventStore::new(Rc::new(FakeClock::new()))),
        Rc::new(jsonl(&dir)),
    ];
    for store in stores {
        let (memo, reads) = (RunMemo::<usize>::default(), Cell::new(0));
        let read = async || {
            reads.set(reads.get() + 1);
            Ok(store.read(RUN).await?.len())
        };
        // No log: nothing to keep an answer by.
        assert_eq!(memo.get(&*store, RUN, read).await.unwrap(), 0);
        assert_eq!(memo.get(&*store, RUN, read).await.unwrap(), 0);
        assert_eq!(reads.get(), 2);
        store.append(run_started(RUN)).await.unwrap();
        let both = futures_util::join!(memo.get(&*store, RUN, read), memo.get(&*store, RUN, read));
        assert_eq!((both.0.unwrap(), both.1.unwrap()), (1, 1));
        assert_eq!(memo.get(&*store, RUN, read).await.unwrap(), 1);
        assert_eq!(reads.get(), 3);
        store.append(run_started(RUN)).await.unwrap();
        assert_eq!(memo.get(&*store, RUN, read).await.unwrap(), 2);
        assert_eq!(reads.get(), 4);
    }
}

/// Waits until a file written in `dir` now gets a later time than `file` has: a clock step is some ms on some kernels.
fn next_clock_step(dir: &Path, file: &Path) {
    let modified = |file: &Path| std::fs::metadata(file).unwrap().modified().unwrap();
    let (last, probe) = (modified(file), dir.join("clock"));
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        std::fs::write(&probe, "now").unwrap();
        if modified(&probe) > last {
            return;
        }
        assert!(Instant::now() < until, "the file system's clock did not move on");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[tokio::test(flavor = "local")]
async fn sees_what_another_process_wrote_and_a_log_that_was_replaced() {
    let dir = TempDir::new();
    let store = jsonl(&dir);
    store.append(run_started(RUN)).await.unwrap();
    let root = dir.path();
    let file = Path::new(&root).join("runs").join("run_a.jsonl");
    let first = store.revision(RUN).await.unwrap();
    let line = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{line}{}", line.replace("\"seq\":0", "\"seq\":1"))).unwrap();
    let second = store.revision(RUN).await.unwrap();
    // Put in its place by a rename, as the store's own rewrite does: another file, whatever the clock says.
    let scratch = file.with_extension("jsonl.rewrite");
    std::fs::write(&scratch, format!("{line}{}", line.replace("\"seq\":0", "\"seq\":2"))).unwrap();
    std::fs::rename(&scratch, &file).unwrap();
    let third = store.revision(RUN).await.unwrap();
    // Removed and made again, which only something other than Orrery does. The new file often gets the
    // old one's inode, so only its times tell, and those are no finer than the file system's clock.
    next_clock_step(Path::new(&root), &file);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(store.revision(RUN).await.unwrap(), None);
    std::fs::write(&file, format!("{line}{}", line.replace("\"seq\":0", "\"seq\":3"))).unwrap();
    let fourth = store.revision(RUN).await.unwrap();
    assert_eq!(HashSet::from([first, second, third, fourth]).len(), 4);
}

#[tokio::test(flavor = "local")]
async fn keeps_no_failure_and_holds_no_more_than_its_bound() {
    let store = InMemoryEventStore::new(Rc::new(FakeClock::new()));
    for run in [RUN, "run_b"] {
        store.append(run_started(run)).await.unwrap();
    }
    let (memo, reads) = (RunMemo::<&str>::holding(1), Cell::new(0));
    let refused = async || Result::<&str>::Err(OrreryError::new(ErrorCode::RunState, "unreadable"));
    memo.get(&store, RUN, refused).await.unwrap_err();
    let read = async || {
        reads.set(reads.get() + 1);
        Ok("read")
    };
    for run in [RUN, RUN, "run_b", RUN] {
        assert_eq!(memo.get(&store, run, read).await.unwrap(), "read");
    }
    assert_eq!(reads.get(), 3);
}

#[tokio::test(flavor = "local")]
async fn a_look_at_each_run_answers_in_order_and_fails_with_the_first_that_cannot_be_read() {
    let ids: Vec<String> = (0..40).map(|at| format!("run-{at}")).collect();
    let slower = async |id: &str| {
        if id.ends_with('3') {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let seen = of_each_run(ids.clone(), async |id: String| {
        slower(&id).await;
        Ok((id != "run-7").then_some(id))
    });
    let others: Vec<_> = ids.iter().filter(|id| *id != "run-7").cloned().collect();
    assert_eq!(seen.await.unwrap(), others);

    let begun = Cell::new(0);
    let refused = of_each_run(ids, async |id: String| -> Result<Option<()>> {
        begun.set(begun.get() + 1);
        slower(&id).await;
        match id.as_str() {
            "run-3" | "run-9" => Err(OrreryError::new(ErrorCode::RunState, id)),
            _ => Ok(None),
        }
    });
    assert_eq!(refused.await.unwrap_err().message(), "run-3");
    assert_eq!(begun.get(), 16, "the sixteen begun together, and no more");
}
