//! Fakes and fixtures shared by the crates' tests: a local runtime, a recording logger, temporary
//! workspaces, an agent session. The clock that a test moves is `orrery_base::FakeClock`.
//!
//! Piece: LEAD. See rust/PORTING.md. Add here what a second crate's tests need too.

pub mod agents;
pub mod bare_remote;
pub mod claims;
pub mod fake_github;
mod logger;
mod matching;
pub mod scripted_agent;
mod session;
mod workspace;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use orrery_base::Json;
use tokio::sync::oneshot;
use tokio::task::LocalSet;
use tokio::time::{Instant, sleep};

pub use logger::{Line, Lines};
pub use matching::assert_includes;
pub use scripted_agent::{ScriptedAgent, ScriptedAgents};
pub use session::FakeSession;
#[cfg(unix)]
pub use workspace::write_program;
pub use workspace::{TempWorkspace, real_path, without_old_names};

/// The id of a process that has ended: this test program's own, which only listed its tests.
pub fn ended_process() -> u32 {
    let mut listing = Command::new(std::env::current_exe().expect("this program"))
        .arg("--list")
        .stdout(Stdio::null())
        .spawn()
        .expect("a process");
    listing.wait().expect("its end");
    listing.id()
}

/// The answer to `ask`, a call to a daemon that has just started. Such a one goes through the admissions, and what
/// comes meanwhile waits 100 ms for their list, as in the TypeScript daemon. A disk may take longer: the call has
/// done nothing then, and is made again as a person would.
pub fn past_the_first_look(mut ask: impl FnMut() -> Json) -> Json {
    let begun = std::time::Instant::now();
    loop {
        let answer = ask();
        let error = &answer["error"];
        let held = error["code"] == "STORE_LOCK_TIMEOUT"
            && (error["details"]["path"].as_str())
                .is_some_and(|path| Path::new(path).ends_with("admission-retries/catalog.lock"));
        if !held || begun.elapsed() > Duration::from_secs(30) {
            return answer;
        }
    }
}

/// How long a test may take, on a slow machine too.
const LONGEST_TEST: Duration = Duration::from_secs(600);

/// Run a test as the daemon runs: on one thread, where `spawn_local` works. One that waits for what never
/// comes fails after ten minutes.
///
/// ```
/// orrery_testkit::local(async {
///     assert_eq!(tokio::task::spawn_local(async { 1 }).await.unwrap(), 1);
/// });
/// ```
pub fn local<T>(test: impl Future<Output = T>) -> T {
    may_open_as_many_files_as_the_daemon();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    LocalSet::new().block_on(&runtime, on_the_heap(within(LONGEST_TEST, test)))
}

/// `local` with Tokio's clock stopped. It jumps to the next timer whenever nothing else can run,
/// so a test of a long wait takes no time. Not for tests with real files, sockets or processes:
/// the clock jumps while those are still busy.
pub fn local_paused<T>(test: impl Future<Output = T>) -> T {
    may_open_as_many_files_as_the_daemon();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("a runtime");
    LocalSet::new().block_on(&runtime, on_the_heap(within(LONGEST_TEST, test)))
}

/// The daemon raises this limit as it starts. macOS begins with 256, which one test that keeps many connections open
/// takes from all that run beside it.
fn may_open_as_many_files_as_the_daemon() {
    #[cfg(unix)]
    orrery_sys::process::raise_open_file_limit();
}

/// Vitest gives every test a limit. Without one, a test whose wait never ends holds the whole run, and what
/// fails after it is never seen. The time is real, also where a test stops Tokio's clock.
async fn within<T>(limit: Duration, test: impl Future<Output = T>) -> T {
    let (late, is_late) = oneshot::channel();
    // Dropped with this future, when the test ends or fails: then the thread ends too.
    let (_ended, end) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if end.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            let _ = late.send(());
        }
    });
    tokio::select! {
        biased;
        out = test => out,
        Ok(()) = is_late => panic!("the test has not ended after {limit:?}: it waits for what never comes"),
    }
}

/// `block_on` hands its future down through several frames by value, and that of a test which starts a
/// daemon has more than 100 KB: a test thread's 2 MB of stack is for the code under test.
fn on_the_heap<T>(test: impl Future<Output = T>) -> Pin<Box<impl Future<Output = T>>> {
    Box::pin(test)
}

/// Whether the shell finds `timeout`, which the line around Orrery's hook for Codex runs it with. macOS has none:
/// there the line blocks every call, and Orrery opens no Codex with the hook.
pub fn has_timeout() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = cfg!(target_os = "linux") || std::env::split_paths(&path).any(|dir| dir.join("timeout").is_file());
    if !found {
        eprintln!("skipped: no `timeout` on this machine");
    }
    found
}

/// The repository's checkout.
pub fn repository() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(3).expect("the repository").to_owned()
}

/// Let every task that can run now run, as awaiting an already resolved promise does a few times
/// over in the TypeScript tests.
pub async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

/// `vi.waitFor`: wait until `ready` holds, for at most five seconds.
#[track_caller]
pub fn until(ready: impl Fn() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(
                Instant::now() < deadline,
                "still not so after five seconds, at {caller}"
            );
            sleep(Duration::from_millis(5)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn stopped_time_passes_only_when_nothing_else_can_run() {
        let started = std::time::Instant::now();
        local_paused(async {
            let done = Rc::new(Cell::new(false));
            let task = done.clone();
            tokio::task::spawn_local(async move {
                sleep(Duration::from_secs(3600)).await;
                task.set(true);
            });
            settle().await;
            assert!(!done.get());
            sleep(Duration::from_secs(3601)).await;
            assert!(done.get());
        });
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[should_panic(expected = "the test has not ended after 50ms")]
    fn a_test_that_waits_for_what_never_comes_fails() {
        local_paused(within(Duration::from_millis(50), std::future::pending::<()>()));
    }
}
