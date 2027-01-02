//! The `artifact-present` watcher must not queue work faster than the host can answer it: on an SSH
//! host every presence check is a fresh `ssh` process, and a fixed interval that ignores the previous
//! check stacks them up without bound (issue #18). From packages/engine/test/artifact-watcher.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{HostFileSystem, ReadBytesOptions, WriteBytesSource};
use orrery_engine::executors::agent_step::{ArtifactWatcher, watch_for_artifacts};
use orrery_testkit::{local_paused, settle};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

/// A file system whose `exists_many` takes `latency_ms` and counts overlapping calls.
struct SlowFs {
    latency_ms: u64,
    /// The answer to a call, by its number from 1.
    answer: fn(usize) -> Result<Vec<bool>>,
    calls: Cell<usize>,
    in_flight: Cell<usize>,
    max_concurrent: Cell<usize>,
    batches: RefCell<Vec<usize>>,
}

impl SlowFs {
    fn new(latency_ms: u64, answer: fn(usize) -> Result<Vec<bool>>) -> Rc<Self> {
        Rc::new(SlowFs {
            latency_ms,
            answer,
            calls: Cell::default(),
            in_flight: Cell::default(),
            max_concurrent: Cell::default(),
            batches: RefCell::default(),
        })
    }

    /// Watch `paths`, and count how often they were reported present.
    fn watch(self: &Rc<Self>, paths: &[&str], poll_ms: Option<i64>) -> (ArtifactWatcher, Rc<Cell<usize>>) {
        let paths = paths.iter().map(|path| (*path).to_owned()).collect();
        let fired = Rc::new(Cell::new(0));
        let count = fired.clone();
        let present = move || count.set(count.get() + 1);
        (watch_for_artifacts(self.clone(), paths, present, poll_ms), fired)
    }
}

#[async_trait(?Send)]
impl HostFileSystem for SlowFs {
    async fn read_file(&self, _: &str) -> Result<String> {
        Err(OrreryError::plain("unused"))
    }

    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        Err(OrreryError::plain("unused"))
    }

    async fn write_file(&self, _: &str, _: &str) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }

    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }

    async fn exists(&self, _: &str) -> Result<bool> {
        Err(OrreryError::plain("unused"))
    }

    async fn mkdirp(&self, _: &str) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }

    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.in_flight.set(self.in_flight.get() + 1);
        self.max_concurrent
            .set(self.max_concurrent.get().max(self.in_flight.get()));
        self.batches.borrow_mut().push(paths.len());
        self.calls.set(self.calls.get() + 1);
        let call = self.calls.get();
        sleep(Duration::from_millis(self.latency_ms)).await;
        self.in_flight.set(self.in_flight.get() - 1);
        (self.answer)(call)
    }
}

fn connection_closed() -> Result<Vec<bool>> {
    Err(OrreryError::plain("ssh: connection closed"))
}

/// `vi.advanceTimersByTimeAsync(ms)`.
async fn advance(ms: u64) {
    sleep(Duration::from_millis(ms)).await;
    settle().await;
}

#[test]
fn never_overlaps_checks_when_the_host_answers_slower_than_the_poll_interval() {
    local_paused(async {
        // 2 s per check against a 1.5 s base interval: a fixed interval would have a second check in
        // flight before the first returned.
        let fs = SlowFs::new(2000, |_| Ok(vec![false, false]));
        let (watcher, fired) = fs.watch(&["/w/a.md", "/w/b.md"], None);
        advance(8000).await;
        watcher.stop();

        assert_eq!(fired.get(), 0, "nothing exists yet");
        assert_eq!(fs.max_concurrent.get(), 1);
        // Eight seconds of controlled time at >= 2 s latency + >= 1.5 s wait per round.
        assert_eq!(fs.calls.get(), 2);
        // One round trip for the whole set, not one per path.
        assert_eq!(*fs.batches.borrow(), [2, 2]);
    });
}

#[test]
fn checks_every_1500_ms_unless_a_poll_interval_is_given() {
    local_paused(async {
        // The production cadence: the end-to-end tests shorten it, so this is where it stays pinned.
        let fs = SlowFs::new(0, |_| Ok(vec![false]));
        let (watcher, fired) = fs.watch(&["/w/a.md"], None);
        advance(1499).await;
        assert_eq!(fs.calls.get(), 0);
        advance(1).await;
        assert_eq!(fs.calls.get(), 1);
        watcher.stop();
        assert_eq!(fired.get(), 0, "never present");
    });
}

#[test]
fn uses_a_given_poll_interval_for_its_first_check_and_for_backing_off_after_an_error() {
    local_paused(async {
        let fs = SlowFs::new(0, |call| {
            if call == 1 {
                connection_closed()
            } else {
                Ok(vec![false])
            }
        });
        let (watcher, fired) = fs.watch(&["/w/a.md"], Some(100));
        advance(99).await;
        assert_eq!(fs.calls.get(), 0);
        advance(1).await;
        // Fails at about 100 ms, and backs off to twice the interval.
        assert_eq!(fs.calls.get(), 1);
        advance(150).await;
        assert_eq!(fs.calls.get(), 1);
        advance(70).await;
        assert_eq!(fs.calls.get(), 2);
        watcher.stop();
        assert_eq!(fired.get(), 0, "never present");
    });
}

#[test]
fn fires_once_when_every_path_exists_and_stops_polling_afterwards() {
    local_paused(async {
        let fs = SlowFs::new(0, |call| Ok(vec![true, call >= 2]));
        let (watcher, fired) = fs.watch(&["/w/a.md", "/w/b.md"], None);
        advance(5000).await;
        watcher.stop();

        assert_eq!(fired.get(), 1);
        assert_eq!(fs.calls.get(), 2);
    });
}

#[test]
fn keeps_watching_through_host_errors_instead_of_giving_up() {
    local_paused(async {
        let fs = SlowFs::new(0, |call| if call == 1 { connection_closed() } else { Ok(vec![true]) });
        let (watcher, fired) = fs.watch(&["/w/a.md"], None);
        advance(6000).await;
        watcher.stop();

        // The first failed, backed off, and the second succeeded.
        assert_eq!(fs.calls.get(), 2);
        assert_eq!(fired.get(), 1);
    });
}

#[test]
fn stops_scheduling_after_the_caller_cancels() {
    local_paused(async {
        let fs = SlowFs::new(0, |_| Ok(vec![false]));
        let (watcher, fired) = fs.watch(&["/w/a.md"], None);
        watcher.stop();
        advance(4000).await;

        assert_eq!(fs.calls.get(), 0);
        assert_eq!(fired.get(), 0, "never present");
    });
}

#[test]
fn does_not_publish_or_reschedule_a_check_that_finishes_after_cancellation() {
    local_paused(async {
        let fs = SlowFs::new(2000, |_| Ok(vec![true]));
        let (watcher, fired) = fs.watch(&["/w/a.md"], None);
        advance(1500).await;
        assert_eq!(fs.calls.get(), 1);
        watcher.stop();
        advance(8000).await;
        assert_eq!(fired.get(), 0);
        assert_eq!(fs.calls.get(), 1);
        // The watch gave the file system back, so no timer of it is left.
        assert_eq!(Rc::strong_count(&fs), 1);
    });
}
