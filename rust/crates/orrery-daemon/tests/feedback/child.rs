//! The daemon process of the failure matrix, from packages/cli/test/feedback-pipeline-child.ts: this
//! test program itself, running [`daemon`] over a world's store until the pipeline reaches a named
//! point, where it kills itself. That runs no destructor and releases no lease or lock, so the store
//! holds exactly what a crash there leaves behind.

use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::json;
use orrery_js::json::{parse, stringify};
use orrery_testkit::local;
use tokio::process::Command;
use tokio::time::timeout;

use crate::daemon::{FeedbackDaemon, FeedbackDaemonOptions};
use crate::world::{FeedbackWorld, FeedbackWorldFacts};

const ORDERS: &str = "ORRERY_TEST_FEEDBACK_DAEMON";
/// It says so when it never reached the point.
const DONE: &str = "@@done";
/// Windows has no signal to send oneself: the child exits there, which runs no destructor either.
const KILLED: i32 = 87;
const DEADLINE: Duration = Duration::from_secs(120);

fn die() -> ! {
    #[cfg(unix)]
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
    std::process::exit(KILLED)
}

/// Not a test of its own: the other process, which [`crash_at`] starts with its orders.
#[test]
fn daemon() {
    let Ok(orders) = std::env::var(ORDERS) else { return };
    let orders = parse(&orders).unwrap();
    let point = orders["point"].as_str().unwrap().to_owned();
    let options = FeedbackDaemonOptions {
        fence: orders["fence"].as_i64(),
        skew_ms: orders["skewMs"].as_i64().unwrap(),
        is_bound: orders["bound"].as_bool().unwrap(),
        at: Some(Rc::new(move |reached: &str| {
            if reached == point {
                die();
            }
        })),
        ..FeedbackDaemonOptions::default()
    };
    let world = FeedbackWorldFacts::read(&PathBuf::from(orders["root"].as_str().unwrap()));
    local(async move {
        let daemon = FeedbackDaemon::open(&world, options).await;
        for _ in 0..3 {
            daemon.cycle().await;
        }
    });
    println!("\n{DONE}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crash {
    Killed,
    /// The point was never reached.
    Done,
}

/// Run one daemon process over the world until it dies at `point`, or ends without reaching it. The
/// world's GitHub answers it from this thread, so this waits without holding the thread up.
pub async fn crash_at(world: &FeedbackWorld, point: &str, bound: bool) -> Crash {
    let orders = json!({
        "root": world.root,
        "fence": 2,
        "skewMs": crate::failure_matrix::HOUR,
        "point": point,
        "bound": bound,
    });
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child::daemon", "--nocapture", "--test-threads=1"])
        .env(ORDERS, stringify(&orders))
        .env("ORRERY_EXPERIMENTAL", "feedback-triggers")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let ended = timeout(DEADLINE, child)
        .await
        .expect("the daemon process ends")
        .unwrap();
    #[cfg(unix)]
    let killed = std::os::unix::process::ExitStatusExt::signal(&ended.status) == Some(9);
    #[cfg(not(unix))]
    let killed = ended.status.code() == Some(KILLED);
    if killed {
        return Crash::Killed;
    }
    let (out, errors) = (
        String::from_utf8_lossy(&ended.stdout),
        String::from_utf8_lossy(&ended.stderr),
    );
    assert!(
        ended.status.success() && out.contains(DONE),
        "the daemon process failed: {}\n{out}\n{errors}",
        ended.status
    );
    Crash::Done
}
