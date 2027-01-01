//! A daemon that ends with the launcher that started it (#2424), from
//! packages/cli/src/launcher-watch.ts.
//!
//! On a Windows server the scheduled task runs `orrery-daemon.cmd`, whose `cmd.exe` starts this
//! process. Stopping the task ends that `cmd.exe` only, and Windows tells a child nothing, so the
//! launcher asks for this with `ORRERY_STOP_WITH_LAUNCHER=1` and the daemon looks whether its
//! parent still runs. Once it does not, the daemon closes as on SIGTERM, and is ended if closing
//! takes too long; one that has not begun to serve ends at once. A daemon started in its place
//! meanwhile waits for the port to be given up.
//!
//! A CLI that runs this program as its child names the process to end with: its own launcher, or itself.
//!
//! The desktop app's own daemon ends the same way when the app is gone, crashed or not. The app asks
//! for it with `ORRERY_STOP_WITH_OWNER=1` and holds the other end of this process's standard input, which
//! it never writes to: the system closes that pipe with the app. A process id could be another program's
//! by then. Without the variable standard input means nothing, so a terminal's or a server's daemon stays.

use std::cell::{Cell, RefCell};
use std::io::{ErrorKind, Read};
use std::rc::Rc;
use std::time::Duration;

use orrery_server::http::listen_tcp;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep};

const LOOK: Duration = Duration::from_millis(250);
/// How long a daemon may take to close once its launcher is gone.
const CLOSE: Duration = Duration::from_secs(20);
/// What the app gives its daemon before it kills it (`stopTimeoutMs`): a reopened app is waiting for the runs.
const OWNER_CLOSE: Duration = Duration::from_secs(5);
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
            end: Rc::new(|| orrery_sys::process::exit(1)),
        }
    }
}

/// Ends this process once. While it still starts, that is at once, as a SIGTERM would, so a start stopped
/// meanwhile never serves. Once `serving`, it has time to close.
struct Ending {
    within: Duration,
    end: Rc<dyn Fn()>,
    close: RefCell<Option<Box<dyn FnOnce()>>>,
    begun: Cell<bool>,
}

impl Ending {
    fn new(within: Duration, end: Rc<dyn Fn()>) -> Rc<Self> {
        Rc::new(Ending {
            within,
            end,
            close: RefCell::default(),
            begun: Cell::new(false),
        })
    }

    fn begin(&self) {
        if self.begun.replace(true) {
            return;
        }
        let Some(close) = self.close.take() else {
            return (self.end)();
        };
        let (within, end) = (self.within, self.end.clone());
        tokio::task::spawn_local(async move {
            sleep(within).await;
            end();
        });
        close();
    }

    fn serving(&self, stop: impl FnOnce() + 'static) {
        *self.close.borrow_mut() = Some(Box::new(stop));
    }
}

/// Ends this process with the process `launcher`.
#[derive(Clone)]
pub struct LauncherWatch {
    launcher: i32,
    ending: Rc<Ending>,
}

impl LauncherWatch {
    pub fn new(launcher: i32, options: LauncherWatchOptions) -> Self {
        let watch = LauncherWatch {
            launcher,
            ending: Ending::new(options.close, options.end),
        };
        let timer = watch.clone();
        tokio::task::spawn_local(async move {
            while !timer.ending.begun.get() {
                sleep(options.look).await;
                timer.look();
            }
        });
        watch
    }

    /// Look now, for a step that must not begin once the launcher is gone.
    pub fn look(&self) {
        if !self.ending.begun.get() && !orrery_sys::process::alive(self.launcher) {
            self.ending.begin();
        }
    }

    /// From now on this process serves: close with `stop` once the launcher is gone.
    pub fn serving(&self, stop: impl FnOnce() + 'static) {
        self.ending.serving(stop);
    }
}

/// Ends this process, in the same way, once `pipe` has ended.
pub struct OwnerWatch(Rc<Ending>);

impl OwnerWatch {
    /// The desktop app's end of this process's standard input.
    pub fn stdin() -> Self {
        OwnerWatch::new(std::io::stdin(), OWNER_CLOSE, Rc::new(|| orrery_sys::process::exit(1)))
    }

    /// `close` is how long this process may take to close, `end` ends it when it has not.
    fn new(pipe: impl Read + Send + 'static, close: Duration, end: Rc<dyn Fn()>) -> Self {
        let ending = Ending::new(close, end);
        let (told, ended) = oneshot::channel();
        // Only a stream that is read reports its end, and a thread reads every kind of it on every system. The
        // thread keeps no closed daemon running.
        let reader = std::thread::Builder::new().name("owner".to_owned());
        let reading = reader.spawn(move || {
            read_to_end(pipe);
            _ = told.send(());
        });
        // With no thread for it, the pipe is as good as ended: this daemon could not end with its owner.
        drop(reading);
        let watched = ending.clone();
        tokio::task::spawn_local(async move {
            _ = ended.await;
            watched.begin();
        });
        OwnerWatch(ending)
    }

    /// From now on this process serves: close with `stop` once the pipe has ended.
    pub fn serving(&self, stop: impl FnOnce() + 'static) {
        self.0.serving(stop);
    }
}

/// What this process ends with, as far as it was asked to.
pub struct EndsWith {
    pub launcher: Option<LauncherWatch>,
    pub owner: Option<OwnerWatch>,
}

impl EndsWith {
    /// From now on this process serves: close with `stop` once one of them is gone.
    pub fn serving(&self, stop: impl Fn() + Clone + 'static) {
        if let Some(launcher) = &self.launcher {
            launcher.serving(stop.clone());
        }
        if let Some(owner) = &self.owner {
            owner.serving(stop);
        }
    }
}

/// Read until `pipe` has ended or fails, and keep nothing of it.
fn read_to_end(mut pipe: impl Read) {
    let mut unread = [0; 512];
    loop {
        match pipe.read(&mut unread) {
            Ok(0) => return,
            Err(error) if error.kind() != ErrorKind::Interrupted => return,
            _ => {}
        }
    }
}

/// The process that started this one.
pub fn parent() -> i32 {
    orrery_sys::process::parent().cast_signed()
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
    // Only a port in use is worth waiting for. Asked as the daemon listens: of a name's first address.
    !listen_tcp(host, port)
        .await
        .is_err_and(|error| error.is_errno("EADDRINUSE"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::Write as _;
    use std::process::{Child, Command};

    use orrery_testkit::{local, until};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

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
    #[test]
    fn closes_a_serving_process_once_the_launcher_is_gone_and_ends_it_when_that_takes_too_long() {
        local(async {
            let mut launcher = launcher();
            let ((ended, end), (stopped, stop)) = (counter(), counter());
            let options = LauncherWatchOptions {
                look: Duration::from_millis(10),
                close: Duration::from_millis(50),
                end,
            };
            LauncherWatch::new(launcher.id().cast_signed(), options).serving(move || stop());
            sleep(Duration::from_millis(100)).await;
            assert_eq!(stopped.get(), 0);
            kill(&mut launcher);
            until(|| stopped.get() == 1).await;
            assert_eq!(ended.get(), 0);
            until(|| ended.get() == 1).await;
            assert_eq!(stopped.get(), 1);
        });
    }

    #[test]
    fn ends_a_process_that_is_still_starting_at_once_also_when_only_asked_to_look() {
        local(async {
            let mut launcher = launcher();
            let (ended, end) = counter();
            let minute = Duration::from_secs(60);
            let watch = LauncherWatch::new(
                launcher.id().cast_signed(),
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
        });
    }

    #[test]
    fn closes_a_serving_process_once_the_owners_pipe_ends_and_ends_it_when_that_takes_too_long() {
        local(async {
            let (pipe, mut owner) = std::io::pipe().unwrap();
            let ((ended, end), (stopped, stop)) = (counter(), counter());
            OwnerWatch::new(pipe, Duration::from_millis(50), end).serving(move || stop());
            owner.write_all(b"not an end").unwrap();
            sleep(Duration::from_millis(100)).await;
            assert_eq!((stopped.get(), ended.get()), (0, 0));
            drop(owner);
            until(|| stopped.get() == 1).await;
            assert_eq!(ended.get(), 0);
            until(|| ended.get() == 1).await;
            assert_eq!(stopped.get(), 1);
        });
    }

    #[test]
    fn ends_a_process_that_is_still_starting_at_once_when_its_owner_is_gone() {
        local(async {
            let (pipe, owner) = std::io::pipe().unwrap();
            let (ended, end) = counter();
            let _watch = OwnerWatch::new(pipe, Duration::from_secs(60), end);
            drop(owner);
            until(|| ended.get() == 1).await;
        });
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

    #[tokio::test]
    async fn asks_for_the_address_of_a_name_that_the_daemon_listens_on() {
        let before = listen_tcp("localhost", 0).await.unwrap();
        // Where the name has a second address, that one is free.
        let port = before.local_addr().unwrap().port();
        assert!(!can_listen("localhost", port).await);
        drop(before);
        // A program that another test starts holds the listener too, until it is itself.
        let free = async {
            while !can_listen("localhost", port).await {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(10), free).await.unwrap();
    }
}
