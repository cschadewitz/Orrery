//! What the hosts share about processes, from packages/agents/src/host.ts: quoting for a remote
//! shell, a child as an [`AgentProcessHandle`], and a child run to completion.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::child_process::{ChildProcess, end_stdin, read_text};
use orrery_base::{OrreryError, Promise, Result, spawn};
use orrery_js::string;
use orrery_sys::process;

use super::host::{AgentProcessHandle, AgentStdio, ExecResult, ProcessExit, Signal};
use crate::acp::MessageStream;
use crate::acp::stream::nd_json_stream;

/// POSIX single-quote escaping for commands sent through a remote shell.
pub fn shell_quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:@%+".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The last lines a process wrote, for diagnostics.
#[derive(Debug)]
pub struct StderrTail {
    lines: std::collections::VecDeque<String>,
    max: usize,
}

impl Default for StderrTail {
    fn default() -> Self {
        Self::new(50)
    }
}

impl StderrTail {
    pub fn new(max: usize) -> Self {
        StderrTail {
            lines: Default::default(),
            max,
        }
    }

    pub fn push(&mut self, chunk: &str) {
        // `chunk.split(/\r?\n/)`: a carriage return that no line feed follows stays.
        let mut rest = Some(chunk);
        while let Some(text) = rest {
            let (line, after) = match text.split_once('\n') {
                Some((line, after)) => (line.strip_suffix('\r').unwrap_or(line), Some(after)),
                None => (text, None),
            };
            rest = after;
            if line.is_empty() {
                continue;
            }
            self.lines.push_back(line.to_owned());
            if self.lines.len() > self.max {
                self.lines.pop_front();
            }
        }
    }

    pub fn text(&self) -> String {
        Vec::from_iter(self.lines.iter().map(String::as_str)).join("\n")
    }
}

/// What to kill for each agent process this one started that has not ended: its own id, or that of the
/// group it leads, below zero. A mutex, for whatever thread the program leaves on.
static RUNNING: Mutex<Option<BTreeSet<i32>>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<BTreeSet<i32>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What of an agent is killed when it is still there at the exit of this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillAtExit {
    Process,
    /// The process group it leads.
    Group,
}

/// Kill `child` when this process exits before it. Closing a session ends its agent in order; this is
/// for an exit that does not wait for that, such as a daemon ended because its closing took too long.
/// A closed stdin alone does not end every agent, and one left behind goes on with its turn.
///
/// Windows does it by itself: every child is in a job that ends with this process
/// ([`orrery_sys::spawn::everywhere`]).
pub fn end_with_this_process(child: &ChildProcess, kill: KillAtExit) {
    let Some(pid) = child.pid().and_then(|pid| i32::try_from(pid).ok()) else {
        return;
    };
    if cfg!(windows) || !child.is_running() {
        return;
    }
    let whom = match kill {
        KillAtExit::Process => pid,
        KillAtExit::Group => -pid,
    };
    let mut pids = running();
    if pids.is_none() {
        process::on_exit(|| {
            for whom in running().take().unwrap_or_default() {
                // One that has ended since is no longer there.
                let _ = process::kill(whom, SIGKILL);
            }
        });
    }
    pids.get_or_insert_default().insert(whom);
    drop(pids);
    let exited = child.exited();
    spawn(async move {
        exited.await;
        if let Some(pids) = running().as_mut() {
            pids.remove(&whom);
        }
    });
}

const SIGKILL: i32 = 9;

/// What a process's stdio is in use as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Acp,
    Raw,
}

/// A child process that runs an agent.
pub struct AgentProcess {
    child: ChildProcess,
    tail: Rc<RefCell<StderrTail>>,
    exited: Promise<Result<ProcessExit>>,
    framing: Cell<Option<Framing>>,
    secret_values: RefCell<Option<Rc<IndexMap<String, String>>>>,
}

impl AgentProcess {
    /// Turn a freshly started child into an [`AgentProcessHandle`]. A child that could not be
    /// started has already failed, in [`ChildProcess::spawn`], so a bad command is not an
    /// unexplained handshake timeout later.
    ///
    /// `before_stream` runs before the child's stdout becomes the ACP stream: a host that has the
    /// process say something first (an SSH host reporting the secrets it read) consumes it there,
    /// and puts back what it did not use. If it fails, the child is killed and the error is the
    /// spawn's.
    pub async fn wrap<E>(
        child: ChildProcess,
        before_stream: impl AsyncFnOnce(&ChildProcess) -> std::result::Result<(), E>,
    ) -> std::result::Result<AgentProcess, E> {
        end_with_this_process(&child, KillAtExit::Process);
        let tail = Rc::new(RefCell::new(StderrTail::default()));
        read_text(child.take_stderr(), {
            let tail = tail.clone();
            move |text| tail.borrow_mut().push(text)
        });
        if let Err(error) = before_stream(&child).await {
            child.kill(Signal::KILL);
            return Err(error);
        }
        let exited = child.exited();
        Ok(AgentProcess {
            child,
            tail,
            exited: Promise::spawn(async move { Ok(exited.await) }),
            framing: Cell::new(None),
            secret_values: RefCell::new(None),
        })
    }

    pub fn set_secret_values(&self, values: IndexMap<String, String>) {
        *self.secret_values.borrow_mut() = Some(Rc::new(values));
    }

    fn take(&self, framing: Framing) -> Result<AgentStdio> {
        let taken = self.framing.get();
        if let Some(taken) = taken {
            return Err(OrreryError::plain(format!(
                "agent process stdio is already in use as {}",
                match taken {
                    Framing::Acp => "an ACP stream",
                    Framing::Raw => "raw stdio",
                }
            )));
        }
        self.framing.set(Some(framing));
        match (self.child.take_stdin(), self.child.take_stdout()) {
            (Some(stdin), Some(stdout)) => Ok(AgentStdio { stdin, stdout }),
            _ => Err(OrreryError::plain("agent process has no stdio")),
        }
    }
}

impl AgentProcessHandle for AgentProcess {
    fn stream(&self) -> Result<MessageStream> {
        let AgentStdio { stdin, stdout } = self.take(Framing::Acp)?;
        Ok(nd_json_stream(stdin, stdout))
    }

    fn stdio(&self) -> Option<Result<AgentStdio>> {
        Some(self.take(Framing::Raw))
    }

    fn pid(&self) -> Option<u32> {
        self.child.pid()
    }

    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.exited.clone()
    }

    fn stderr_tail(&self) -> String {
        self.tail.borrow().text()
    }

    fn kill(&self, signal: Signal) -> Result<()> {
        // A signal that did not arrive found the process already gone.
        self.child.kill(signal);
        Ok(())
    }

    fn secret_values(&self) -> Option<Rc<IndexMap<String, String>>> {
        self.secret_values.borrow().clone()
    }
}

/// A limit in milliseconds as `setTimeout` takes it; `None` never passes.
async fn after(ms: Option<u64>) {
    match ms {
        Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
        None => std::future::pending().await,
    }
}

/// Wait for `child`'s exit status, killing it at `timeout_ms`; its output is not read. `None` when
/// it was killed, by its time limit or by anything else.
pub async fn child_exit_status(child: &ChildProcess, timeout_ms: u64) -> Option<i32> {
    tokio::select! {
        biased;
        exit = child.exited() => exit.code,
        () = after(Some(timeout_ms)) => {
            child.kill(Signal::KILL);
            child.exited().await;
            None
        }
    }
}

/// Run a child to completion, collecting stdout and stderr.
///
/// Shared by every host's `exec`; hosts differ only in how they build the argv. `stdin` is always
/// closed, otherwise a command that reads from it (`cat > file`) would hang forever.
///
/// Writes to stdin are best-effort: a command that never reads it (or has already exited) breaks
/// the pipe, which is not an error for us - the exit code and output are what matter.
///
/// Normally this is done when the output has ended too, not at the exit. On timeout the child is
/// killed with SIGKILL - a SIGTERM the command may ignore would leave us waiting - and then its
/// exit is enough, because a grandchild that survived the kill (`sh -c` forks one) still holds the
/// stdout pipe open, and its end would not come until it finished, which is exactly what the
/// timeout exists to prevent.
pub async fn collect_child_process(child: &ChildProcess, stdin: Option<String>, timeout_ms: Option<i64>) -> ExecResult {
    let collected = || Rc::new(RefCell::new(String::new()));
    let (stdout, stderr) = (collected(), collected());
    let into = |text: &Rc<RefCell<String>>| {
        let text = text.clone();
        move |chunk: &str| text.borrow_mut().push_str(chunk)
    };
    let stdout_ended = read_text(child.take_stdout(), into(&stdout));
    let stderr_ended = read_text(child.take_stderr(), into(&stderr));
    let stdin = stdin.unwrap_or_default();
    end_stdin(child.take_stdin(), string::to_utf8(&stdin).into_owned().into_bytes());
    let closed = Promise::spawn({
        let exited = child.exited();
        async move {
            let exit = exited.await;
            stdout_ended.await;
            stderr_ended.await;
            exit
        }
    });
    let limit = timeout_ms.and_then(|ms| u64::try_from(ms).ok()).filter(|ms| *ms > 0);
    let exit = tokio::select! {
        biased;
        exit = closed.clone() => exit,
        () = after(limit) => {
            // A child that had already exited is not waited for any less: only one this kills.
            if child.is_running() {
                child.kill(Signal::KILL);
                child.exited().await
            } else {
                closed.await
            }
        }
    };
    let taken = |text: Rc<RefCell<String>>| text.borrow().clone();
    ExecResult {
        code: exit.code,
        stdout: taken(stdout),
        stderr: taken(stderr),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Each expected text is what the TypeScript `StderrTail` gives.
    #[test]
    fn keeps_a_carriage_return_that_ends_no_line() {
        let cases: [(usize, &[&str], &str); 10] = [
            (50, &["50%\r"], "50%\r"),
            (50, &["\r"], "\r"),
            (50, &["10%\r20%\r", "\nend\n"], "10%\r20%\r\nend"),
            (50, &["10%\r", "20%\r", "30%\r"], "10%\r\n20%\r\n30%\r"),
            (50, &["error\r", "\n"], "error\r"),
            (50, &["a\r\r\nb"], "a\r\nb"),
            (50, &["\r\n"], ""),
            (50, &["\n\r"], "\r"),
            (50, &["last\r"], "last\r"),
            (2, &["fatal: x\n", "\r", "\r"], "\r\n\r"),
        ];
        for (max, chunks, expected) in cases {
            let mut tail = StderrTail::new(max);
            for chunk in chunks {
                tail.push(chunk);
            }
            assert_eq!(tail.text(), expected, "{chunks:?}");
        }
    }

    #[test]
    fn quotes_only_what_a_shell_would_read() {
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("/w/a-b_c.d=1:2@3%4+5"), "/w/a-b_c.d=1:2@3%4+5");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("é"), "'é'");
        assert_eq!(shell_quote("a\n"), "'a\n'");
    }

    #[test]
    fn keeps_the_last_lines() {
        let mut tail = StderrTail::new(2);
        tail.push("one\r\n\ntwo\nthr");
        tail.push("ee\n");
        assert_eq!(tail.text(), "thr\nee");
    }
}
