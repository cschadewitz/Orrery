//! A daemon that ends with the launcher that started it (#2424), from
//! packages/cli/src/launcher-watch.ts.
//!
//! On a Windows server the scheduled task runs `orrery-daemon.cmd`, whose `cmd.exe` starts this
//! process. Stopping the task ends that `cmd.exe` only, and Windows tells a child nothing, so the
//! launcher asks for this with `ORRERY_STOP_WITH_LAUNCHER=1` and the daemon looks whether its
//! parent still runs. Once it does not, the daemon closes as on SIGTERM, and is ended if closing
//! takes too long; one that has not begun to serve ends at once. A daemon started in its place
//! meanwhile waits for the port to be given up.

use std::cell::{Cell, RefCell};
use std::io::ErrorKind;
use std::rc::Rc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::time::{Instant, sleep};

const LOOK: Duration = Duration::from_millis(250);
/// How long a daemon may take to close once its launcher is gone.
const CLOSE: Duration = Duration::from_secs(20);
/// Longer than `CLOSE`: the daemon before this one is then gone, or it is another program.
const PORT: Duration = Duration::from_secs(25);

pub struct LauncherWatchOptions {
    pub look: Duration,
    pub close: Duration,
    /// Ends this process when it has not closed in time.
    pub end: Rc<dyn Fn()>,
}

impl Default for LauncherWatchOptions {
    fn default() -> Self {
        LauncherWatchOptions {
            look: LOOK,
            close: CLOSE,
            end: Rc::new(|| std::process::exit(1)),
        }
    }
}

/// Ends this process with the process `launcher`. While it still starts, that is at once, as a
/// SIGTERM would, so a start stopped meanwhile never serves. Once `serving`, it has time to close.
#[derive(Clone)]
pub struct LauncherWatch(Rc<Watch>);

struct Watch {
    launcher: u32,
    options: LauncherWatchOptions,
    close: RefCell<Option<Box<dyn FnOnce()>>>,
    gone: Cell<bool>,
}

impl LauncherWatch {
    pub fn new(launcher: u32, options: LauncherWatchOptions) -> Self {
        let watch = LauncherWatch(Rc::new(Watch {
            launcher,
            options,
            close: RefCell::default(),
            gone: Cell::new(false),
        }));
        let timer = watch.clone();
        tokio::task::spawn_local(async move {
            while !timer.0.gone.get() {
                sleep(timer.0.options.look).await;
                timer.look();
            }
        });
        watch
    }

    /// Look now, for a step that must not begin once the launcher is gone.
    pub fn look(&self) {
        let watch = &self.0;
        if watch.gone.get() || running(watch.launcher) {
            return;
        }
        watch.gone.set(true);
        let Some(close) = watch.close.take() else {
            return (watch.options.end)();
        };
        let (after, end) = (watch.options.close, watch.options.end.clone());
        tokio::task::spawn_local(async move {
            sleep(after).await;
            end();
        });
        close();
    }

    /// From now on this process serves: close with `stop` once the launcher is gone.
    pub fn serving(&self, stop: impl FnOnce() + 'static) {
        *self.0.close.borrow_mut() = Some(Box::new(stop));
    }
}

/// The process that started this one.
pub fn parent() -> u32 {
    #[cfg(unix)]
    return std::os::unix::process::parent_id();
    #[cfg(windows)]
    return windows::parent();
}

/// Whether there is such a process, also one this process may not signal.
fn running(pid: u32) -> bool {
    #[cfg(unix)]
    return match i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) {
        Some(pid) => rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH),
        None => false,
    };
    #[cfg(windows)]
    return windows::running(pid);
}

#[cfg(windows)]
mod windows {
    pub(super) fn parent() -> u32 {
        todo!("STORAGE: orrery_sys, the parent of this process")
    }
    pub(super) fn running(_pid: u32) -> bool {
        todo!("STORAGE: orrery_sys, whether a process runs")
    }
}

/// Wait until `port` can be listened on, or `wait` has passed: the caller's own listen then says
/// why not. `waiting` is told once, when the port is in use and the wait begins.
pub async fn port_given_up(host: &str, port: u16, waiting: impl FnOnce()) {
    port_given_up_within(host, port, PORT, LOOK, waiting).await;
}

async fn port_given_up_within(host: &str, port: u16, wait: Duration, look: Duration, waiting: impl FnOnce()) {
    if port == 0 || can_listen(host, port).await {
        return;
    }
    waiting();
    let deadline = Instant::now() + wait;
    loop {
        sleep(look).await;
        if can_listen(host, port).await || Instant::now() >= deadline {
            return;
        }
    }
}

async fn can_listen(host: &str, port: u16) -> bool {
    // Only a port in use is worth waiting for.
    !matches!(TcpListener::bind((host, port)).await, Err(error) if error.kind() == ErrorKind::AddrInUse)
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::{Child, Command};

    use tokio::task::LocalSet;

    use super::*;

    fn launcher() -> Child {
        Command::new("sleep").arg("60").spawn().unwrap()
    }
    fn kill(child: &mut Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    fn counter() -> (Rc<Cell<u32>>, Rc<dyn Fn()>) {
        let count = Rc::new(Cell::new(0));
        let counted = count.clone();
        (count, Rc::new(move || counted.set(counted.get() + 1)))
    }
    async fn until(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline, "waited too long");
            sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn closes_a_serving_process_once_the_launcher_is_gone_and_ends_it_when_that_takes_too_long() {
        LocalSet::new()
            .run_until(async {
                let mut launcher = launcher();
                let ((ended, end), (stopped, stop)) = (counter(), counter());
                let options = LauncherWatchOptions {
                    look: Duration::from_millis(10),
                    close: Duration::from_millis(50),
                    end,
                };
                LauncherWatch::new(launcher.id(), options).serving(move || stop());
                sleep(Duration::from_millis(100)).await;
                assert_eq!(stopped.get(), 0);
                kill(&mut launcher);
                until(|| stopped.get() == 1).await;
                assert_eq!(ended.get(), 0);
                until(|| ended.get() == 1).await;
                assert_eq!(stopped.get(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn ends_a_process_that_is_still_starting_at_once_also_when_only_asked_to_look() {
        LocalSet::new()
            .run_until(async {
                let mut launcher = launcher();
                let (ended, end) = counter();
                let minute = Duration::from_secs(60);
                let watch = LauncherWatch::new(
                    launcher.id(),
                    LauncherWatchOptions {
                        look: minute,
                        close: minute,
                        end,
                    },
                );
                watch.look();
                assert_eq!(ended.get(), 0);
                kill(&mut launcher);
                watch.look();
                watch.look();
                assert_eq!(ended.get(), 1);
            })
            .await;
    }

    #[tokio::test]
    async fn waits_for_the_port_of_the_daemon_before_it_but_not_for_ever() {
        let before = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = before.local_addr().unwrap().port();
        let (told, tell) = counter();
        let start = Instant::now();
        let look = Duration::from_millis(10);
        port_given_up_within("127.0.0.1", port, Duration::from_millis(100), look, || tell()).await;
        assert!(start.elapsed() >= Duration::from_millis(95));
        assert_eq!(told.get(), 1);
        let free = async {
            sleep(Duration::from_millis(50)).await;
            drop(before);
        };
        let start = Instant::now();
        tokio::join!(
            port_given_up_within("127.0.0.1", port, Duration::from_secs(60), look, || ()),
            free
        );
        assert!((Duration::from_millis(50)..Duration::from_secs(10)).contains(&start.elapsed()));
    }
}
