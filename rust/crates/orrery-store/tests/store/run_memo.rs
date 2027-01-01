//! What is kept of a run's log between two lists (#2683), and what makes it be read again.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, FakeClock, OrreryError, Result};
use orrery_store::{EventStore, InMemoryEventStore, JsonlEventStore, RunMemo};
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

#[tokio::test(flavor = "local")]
async fn sees_what_another_process_wrote_and_a_log_that_was_replaced() {
    let dir = TempDir::new();
    let store = jsonl(&dir);
    store.append(run_started(RUN)).await.unwrap();
    let file = std::path::Path::new(&dir.path()).join("runs").join("run_a.jsonl");
    let first = store.revision(RUN).await.unwrap();
    let line = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{line}{}", line.replace("\"seq\":0", "\"seq\":1"))).unwrap();
    let second = store.revision(RUN).await.unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(store.revision(RUN).await.unwrap(), None);
    std::fs::write(&file, format!("{line}{}", line.replace("\"seq\":0", "\"seq\":2"))).unwrap();
    let third = store.revision(RUN).await.unwrap();
    assert!(first != second && second != third && third != first);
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
