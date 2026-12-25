//! One ssh on its way in: its deadline, what it says until the server is authenticated, and the
//! refusal it ends with when it never gets there.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ChildProcess, ProcessExit, Promise, Resolver, Signal, StringDecoder, Timeout};
use orrery_js::regexp;
use orrery_js::string;
use orrery_js::uri::Url;
use tokio::io::AsyncReadExt;

use super::refusal::{TunnelRefusal, TunnelRefusalCode, classify_ssh_failure};

const STDERR_TAIL: isize = 16 * 1024;
/// How long output may keep flowing after ssh exited.
const DRAIN_MS: u64 = 2_000;

/// The approval link in a Tailscale SSH check-mode banner (#1228), or `None` for any other line. The
/// server holds a login under a `check` rule and sends, before authentication: `# Tailscale SSH
/// requires an additional check.` then `# To authenticate, visit: <url>`. ssh prints banners on
/// stderr, and any server can print one, so the banner proves nothing: only an https URL with no
/// credentials whose origin is one of `origins` (the tailnet's control plane, an explicit policy) is
/// taken.
pub fn login_approval_url(line: &str, origins: &[String]) -> Option<String> {
    let line = regexp!(r"^#?\s*To authenticate, visit:\s*(https:\/\/\S{1,2000})\s*$").exec(line)?;
    let url = Url::parse(line.get(1)?).ok()?;
    let origin = url.origin().ascii_serialization();
    let taken = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().unwrap_or("").is_empty()
        && origins.contains(&origin);
    taken.then(|| url.into())
}

/// Printed once the server is authenticated against its pin and the person's key accepted, and, for a
/// forward, once it is bound: with `ExitOnForwardFailure` a forward that could not bind is fatal
/// before this line.
pub(super) fn is_session(line: &str) -> bool {
    line.starts_with("debug1: Entering interactive session")
}

pub(super) type Outcome<T> = Result<T, TunnelRefusal>;

/// An ssh with something to settle: `T` once it has it, or why it was refused.
pub(super) struct Login<T> {
    pub child: ChildProcess,
    settled: Resolver<Outcome<T>>,
    deadline: RefCell<Option<Timeout>>,
    /// The last lines ssh printed, to classify.
    tail: RefCell<String>,
    origins: Vec<String>,
    asked: Cell<bool>,
}

impl<T: Clone + 'static> Login<T> {
    /// `origins`: the control planes whose approval pages count.
    pub fn new(child: ChildProcess, timeout_ms: u64, origins: Vec<String>) -> Rc<Self> {
        let login = Rc::new(Login {
            child,
            settled: Promise::with_resolver().1,
            deadline: RefCell::new(None),
            tail: RefCell::new(String::new()),
            origins,
            asked: Cell::new(false),
        });
        let late = login.clone();
        let deadline = Timeout::new(timeout_ms, move || late.refuse(TunnelRefusalCode::Timeout));
        login.deadline.replace(Some(deadline));
        login
    }

    pub fn outcome(&self) -> Promise<Outcome<T>> {
        self.settled.promise()
    }

    pub fn is_settled(&self) -> bool {
        self.settled.is_settled()
    }

    /// The first call wins.
    pub fn settle(&self, outcome: Outcome<T>) {
        self.clear_deadline();
        self.settled.resolve(outcome);
    }

    pub fn clear_deadline(&self) {
        self.deadline.take();
    }

    /// Settle with a refusal, and end the ssh.
    pub fn refuse(&self, code: TunnelRefusalCode) {
        self.settle(Err(code.into()));
        self.child.kill(Signal::TERM);
    }

    /// Remember a line ssh printed.
    pub fn heard(&self, line: &str) {
        let mut tail = self.tail.borrow_mut();
        let all = format!("{tail}{line}\n");
        *tail = string::slice(&all, -STDERR_TAIL, None);
    }

    /// What ssh's last lines say went wrong.
    pub fn failure(&self) -> TunnelRefusalCode {
        classify_ssh_failure(&self.tail.borrow())
    }

    /// Whether this line asks for the login to be approved in a browser (#1228). Nobody can be asked
    /// here, so it refuses the login at once instead of waiting out its deadline.
    pub fn asks_approval(&self, line: &str) -> bool {
        if self.asked.get() || login_approval_url(line, &self.origins).is_none() {
            return false;
        }
        self.asked.set(true);
        self.refuse(TunnelRefusalCode::ApprovalNeeded);
        true
    }
}

/// Hand over each line `child` prints on its standard error, without the newline.
pub(super) async fn read_lines(child: &ChildProcess, mut on_line: impl FnMut(&str)) {
    let Some(mut stderr) = child.take_stderr() else {
        return;
    };
    let mut decoder = StringDecoder::default();
    let mut buffer = String::new();
    let mut chunk = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        buffer.push_str(&decoder.write(&chunk[..read]));
        while let Some(end) = buffer.find('\n') {
            let line = &buffer[..end];
            on_line(line.strip_suffix('\r').unwrap_or(line));
            buffer.drain(..=end);
        }
        if buffer.len() > STDERR_TAIL.unsigned_abs() {
            buffer = string::slice(&buffer, -STDERR_TAIL, None);
        }
    }
}

/// Wait until `child` has exited and `reading` its output is through, at most [`DRAIN_MS`] longer.
/// `on_exit` runs as soon as it has exited. `None` when its output kept flowing.
pub(super) async fn until_drained(
    child: &ChildProcess,
    reading: impl Future<Output = ()>,
    on_exit: impl FnOnce(),
) -> Option<ProcessExit> {
    let mut reading = std::pin::pin!(reading);
    let mut exited = child.exited();
    // Only reads are raced here: whichever ends first, the other goes on.
    let exit = tokio::select! {
        biased;
        exit = &mut exited => Some(exit),
        () = &mut reading => None,
    };
    let Some(exit) = exit else {
        let exit = exited.await;
        on_exit();
        return Some(exit);
    };
    on_exit();
    let drained = tokio::time::timeout(Duration::from_millis(DRAIN_MS), reading).await;
    drained.is_ok().then_some(exit)
}

/// End `child` and wait until it is gone: SIGKILL when it does not go by itself.
pub(super) async fn stop(child: ChildProcess) {
    if !child.is_running() {
        return;
    }
    child.kill(Signal::TERM);
    let stubborn = child.clone();
    let hard = Timeout::new(3_000, move || stubborn.kill(Signal::KILL));
    child.exited().await;
    drop(hard);
}
