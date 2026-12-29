//! `node:child_process`: a child, its three streams, and how it ended.
//!
//! [`ChildProcess`] is a handle that can be cloned. The child is waited for by a task of its own,
//! so it is reaped, and `exited` settles, whether or not anyone holds the handle; a child outlives
//! a dropped handle, as in Node. A test makes one from parts instead of a real process.

use std::cell::RefCell;
use std::error::Error as StdError;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::future::{Future, poll_fn};
use std::io;
use std::pin::{Pin, pin};
use std::process::ExitStatus;
use std::rc::Rc;
use std::sync::OnceLock;
use std::task::{Context, Poll, Waker};

use orrery_js::string;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::child_program::{ChildProgram, path_of};
use crate::error::OrreryError;
use crate::in_flight::InFlight;
use crate::node_error::code_of;
use crate::promise::Promise;
use crate::string_decoder::StringDecoder;
use crate::turn::next_turn;

/// `NodeJS.Signals`: a signal by its name.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Signal(&'static str);

impl Signal {
    pub const HUP: Signal = Signal("SIGHUP");
    pub const INT: Signal = Signal("SIGINT");
    pub const KILL: Signal = Signal("SIGKILL");
    pub const QUIT: Signal = Signal("SIGQUIT");
    pub const TERM: Signal = Signal("SIGTERM");

    pub fn as_str(self) -> &'static str {
        self.0
    }

    /// The signal of this name, if this platform has one.
    pub fn parse(name: &str) -> Option<Signal> {
        SIGNALS.iter().find(|(own, _)| *own == name).map(|(own, _)| Signal(own))
    }

    pub fn number(self) -> Option<i32> {
        SIGNALS
            .iter()
            .find(|(own, _)| *own == self.0)
            .map(|(_, number)| *number)
    }

    pub fn from_number(number: i32) -> Option<Signal> {
        SIGNALS
            .iter()
            .find(|(_, own)| *own == number)
            .map(|(own, _)| Signal(own))
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl fmt::Debug for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// `os.constants.signals`, the name Node reports for a number first.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[rustfmt::skip]
const SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", 1), ("SIGINT", 2), ("SIGQUIT", 3), ("SIGILL", 4), ("SIGTRAP", 5), ("SIGABRT", 6), ("SIGIOT", 6),
    ("SIGBUS", 7), ("SIGFPE", 8), ("SIGKILL", 9), ("SIGUSR1", 10), ("SIGSEGV", 11), ("SIGUSR2", 12), ("SIGPIPE", 13),
    ("SIGALRM", 14), ("SIGTERM", 15), ("SIGSTKFLT", 16), ("SIGCHLD", 17), ("SIGCONT", 18), ("SIGSTOP", 19),
    ("SIGTSTP", 20), ("SIGTTIN", 21), ("SIGTTOU", 22), ("SIGURG", 23), ("SIGXCPU", 24), ("SIGXFSZ", 25),
    ("SIGVTALRM", 26), ("SIGPROF", 27), ("SIGWINCH", 28), ("SIGIO", 29), ("SIGPOLL", 29), ("SIGPWR", 30),
    ("SIGSYS", 31),
];
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
#[rustfmt::skip]
const SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", 1), ("SIGINT", 2), ("SIGQUIT", 3), ("SIGILL", 4), ("SIGTRAP", 5), ("SIGABRT", 6), ("SIGIOT", 6),
    ("SIGFPE", 8), ("SIGKILL", 9), ("SIGBUS", 10), ("SIGSEGV", 11), ("SIGSYS", 12), ("SIGPIPE", 13), ("SIGALRM", 14),
    ("SIGTERM", 15), ("SIGURG", 16), ("SIGSTOP", 17), ("SIGTSTP", 18), ("SIGCONT", 19), ("SIGCHLD", 20),
    ("SIGTTIN", 21), ("SIGTTOU", 22), ("SIGIO", 23), ("SIGXCPU", 24), ("SIGXFSZ", 25), ("SIGVTALRM", 26),
    ("SIGPROF", 27), ("SIGWINCH", 28), ("SIGINFO", 29), ("SIGUSR1", 30), ("SIGUSR2", 31),
];
#[cfg(windows)]
#[rustfmt::skip]
const SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", 1), ("SIGINT", 2), ("SIGQUIT", 3), ("SIGILL", 4), ("SIGFPE", 8), ("SIGKILL", 9), ("SIGSEGV", 11),
    ("SIGTERM", 15), ("SIGBREAK", 21), ("SIGABRT", 22), ("SIGWINCH", 28),
];

/// The arguments of the `exit` event: a code, or the signal that ended the child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessExit {
    /// The system's own number. What is shown of it, or sent, is [`exit_code`](Self::exit_code).
    pub code: Option<i32>,
    pub signal: Option<Signal>,
}

impl ProcessExit {
    pub fn code(code: i32) -> Self {
        ProcessExit {
            code: Some(code),
            signal: None,
        }
    }

    pub fn signal(signal: Signal) -> Self {
        ProcessExit {
            code: None,
            signal: Some(signal),
        }
    }

    /// `code`, as Node gives it. Windows' codes are unsigned: a crash there is `3221225477`.
    pub fn exit_code(&self) -> Option<i64> {
        self.code.map(exit_code)
    }

    /// `signal ?? \`exit ${code}\``, as the messages about a lost child have it.
    pub fn describe(&self) -> String {
        match (self.signal, self.exit_code()) {
            (Some(signal), _) => signal.to_string(),
            (None, Some(code)) => format!("exit {code}"),
            (None, None) => "exit null".to_owned(),
        }
    }
}

/// An exit code as Node gives it.
fn exit_code(code: i32) -> i64 {
    if cfg!(windows) {
        i64::from(code.cast_unsigned())
    } else {
        i64::from(code)
    }
}

/// The child was never started: what Node's `error` event carries, `spawn ssh ENOENT`, or what `spawn` throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnError {
    /// `error.code`: `ENOENT`, `EACCES`, …
    pub code: &'static str,
    pub file: String,
}

impl SpawnError {
    pub fn new(file: &str, error: &io::Error) -> Self {
        SpawnError {
            code: code_of(error),
            file: file.to_owned(),
        }
    }

    /// Whether Node says so in the child's `error` event, and names the program. Its `spawn` throws every other
    /// failure: a listener for that event never hears of it, and the text has no name.
    pub fn is_event(&self) -> bool {
        matches!(self.code, "EACCES" | "EAGAIN" | "EMFILE" | "ENFILE" | "ENOENT")
    }

    /// Whether there is no such program (or no such working directory: Node does not say which).
    pub fn not_found(&self) -> bool {
        self.code == "ENOENT"
    }
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_event() {
            write!(f, "spawn {} {}", self.file, self.code)
        } else {
            write!(f, "spawn {}", self.code)
        }
    }
}

impl StdError for SpawnError {}

impl From<SpawnError> for OrreryError {
    fn from(error: SpawnError) -> Self {
        OrreryError::foreign(error)
    }
}

/// What one of the child's streams is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stdio {
    #[default]
    Pipe,
    Ignore,
    Inherit,
}

impl From<Stdio> for std::process::Stdio {
    fn from(stdio: Stdio) -> Self {
        match stdio {
            Stdio::Pipe => std::process::Stdio::piped(),
            Stdio::Ignore => std::process::Stdio::null(),
            Stdio::Inherit => std::process::Stdio::inherit(),
        }
    }
}

/// The options of `spawn` that Orrery uses. The default is three pipes and this process's own
/// directory and environment.
#[derive(Clone, Debug, Default)]
pub struct SpawnOptions {
    pub cwd: Option<String>,
    /// The child's whole environment; `None` for this process's own. A later entry replaces an
    /// earlier one of the same name.
    pub env: Option<Vec<(String, String)>>,
    pub stdin: Stdio,
    pub stdout: Stdio,
    pub stderr: Stdio,
    /// `windowsHide`: no console window for the child. Nothing elsewhere.
    pub windows_hide: bool,
    /// `detached`: the child leads a session and process group of its own. A signal to this process's group
    /// (Ctrl-C in a terminal) does not reach it, and it cannot ask the person at the terminal.
    pub detached: bool,
}

/// What a start asks of the system that only `unsafe` code can, of which this crate has none.
/// `orrery_sys::spawn` has it.
#[derive(Clone, Copy)]
pub struct NativeStart {
    /// Before the start: every signal gets its default action, and a detached child a session of its own.
    pub before: fn(&mut std::process::Command, detached: bool),
    /// After it, for a child that is not detached: it ends with this process, which Windows does not see to.
    pub after: fn(&tokio::process::Child),
}

static NATIVE: OnceLock<NativeStart> = OnceLock::new();

/// Start every child this way from now on. The program calls it before anything else; in a test that does
/// not, a child inherits what signals are ignored, and `detached` makes only a process group.
pub fn start_natively(native: NativeStart) {
    // The first stays: there is only one that anything gives.
    let _ = NATIVE.set(native);
}

/// `uv_spawn`, for what `spawn` and `execFile` have in common.
pub(crate) fn start(mut command: tokio::process::Command, detached: bool) -> io::Result<tokio::process::Child> {
    let native = NATIVE.get();
    match native {
        Some(native) => (native.before)(command.as_std_mut(), detached),
        #[cfg(unix)]
        None if detached => {
            command.process_group(0);
        }
        None => {}
    }
    let child = command.spawn()?;
    if let Some(native) = native
        && !detached
    {
        (native.after)(&child);
    }
    Ok(child)
}

/// `process.env`, as strings.
pub fn process_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        // Windows keeps each drive's directory in variables like `=C:`. Node does not show them.
        .filter(|(name, _)| !name.starts_with('='))
        .collect()
}

/// The variables without which Windows programs do not start or find their own system. From libuv's
/// `required_vars`.
const REQUIRED_ENV: [&str; 11] = [
    "HOMEDRIVE",
    "HOMEPATH",
    "LOGONSERVER",
    "PATH",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "USERDOMAIN",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

/// What a child started with an environment of its own gets beside it: on Windows, as from libuv, those
/// of this process's variables that a program cannot do without and `given` does not name. Nothing
/// elsewhere.
pub fn required_env<'a>(given: impl IntoIterator<Item = &'a OsStr>) -> Vec<(&'static str, OsString)> {
    if cfg!(windows) {
        required_beside(given, |name| std::env::var_os(name))
    } else {
        Vec::new()
    }
}

fn required_beside<'a>(
    given: impl IntoIterator<Item = &'a OsStr>,
    own: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let given: Vec<&OsStr> = given.into_iter().collect();
    REQUIRED_ENV
        .into_iter()
        .filter(|name| !given.iter().any(|given| given.eq_ignore_ascii_case(name)))
        .filter_map(|name| Some((name, own(name)?)))
        .collect()
}

pub type ChildStdin = Box<dyn AsyncWrite + Unpin>;
pub type ChildOutput = Box<dyn AsyncRead + Unpin>;

/// A write to the standard input of a child that has exited. Its text is Node's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StdinDestroyed;

impl StdinDestroyed {
    /// Whether a write failed because of this.
    pub fn is(error: &io::Error) -> bool {
        error.get_ref().is_some_and(|inner| inner.is::<StdinDestroyed>())
    }
}

impl fmt::Display for StdinDestroyed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Cannot call write after a stream was destroyed")
    }
}

impl StdError for StdinDestroyed {}

/// The pipe to a child's standard input, which is closed when the child exits, whoever holds it.
///
/// Node destroys `child.stdin` just before the `exit` event. A child may have left a process behind
/// that inherited its input, as `bash` does with a server it runs and does not `exec`: that one
/// reads the end of its input then and stops. Held open, the pipe would keep it, and the secrets in
/// its environment, for as long as the session has its other end.
#[derive(Clone)]
pub struct StdinPipe(Rc<OpenStdin>);

struct OpenStdin {
    /// `None` once closed.
    stream: RefCell<Option<ChildStdin>>,
    /// Whoever waits for room in the pipe.
    writer: RefCell<Option<Waker>>,
}

impl StdinPipe {
    /// `stream` as the child's standard input, and what closes it at the child's exit.
    pub fn new(stream: impl AsyncWrite + Unpin + 'static) -> (ChildStdin, StdinPipe) {
        let pipe = StdinPipe(Rc::new(OpenStdin {
            stream: RefCell::new(Some(Box::new(stream))),
            writer: RefCell::default(),
        }));
        (Box::new(PipedStdin(pipe.clone())), pipe)
    }

    /// `child.stdin.destroy()`: a write that waits for room fails, and so does every later one.
    pub fn close(&self) {
        self.0.stream.take();
        if let Some(writer) = self.0.writer.take() {
            writer.wake();
        }
    }

    /// `None` when it is closed.
    fn poll<T>(
        &self,
        cx: &mut Context<'_>,
        poll: impl FnOnce(Pin<&mut ChildStdin>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Option<Poll<io::Result<T>>> {
        let mut stream = self.0.stream.borrow_mut();
        let polled = poll(Pin::new(stream.as_mut()?), cx);
        if polled.is_pending() {
            *self.0.writer.borrow_mut() = Some(cx.waker().clone());
        }
        Some(polled)
    }
}

struct PipedStdin(StdinPipe);

impl AsyncWrite for PipedStdin {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        self.0
            .poll(cx, |stream, cx| stream.poll_write(cx, data))
            .unwrap_or_else(|| Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, StdinDestroyed))))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0
            .poll(cx, |stream, cx| stream.poll_flush(cx))
            .unwrap_or(Poll::Ready(Ok(())))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0
            .poll(cx, |stream, cx| stream.poll_shutdown(cx))
            .unwrap_or(Poll::Ready(Ok(())))
    }
}

/// Dropped by whoever took it: the child reads the end of its input.
impl Drop for PipedStdin {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A child in parts: what [`ChildProcess::from_parts`] puts together.
pub struct ChildParts {
    pub pid: Option<u32>,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildOutput>,
    pub stderr: Option<ChildOutput>,
    pub exited: Promise<ProcessExit>,
    /// Send a signal. Called only while the child runs.
    pub kill: Box<dyn Fn(Signal)>,
}

struct Inner {
    pid: Option<u32>,
    stdin: RefCell<Option<ChildStdin>>,
    stdout: RefCell<Option<ChildOutput>>,
    stderr: RefCell<Option<ChildOutput>>,
    exited: Promise<ProcessExit>,
    kill: Box<dyn Fn(Signal)>,
}

#[derive(Clone)]
pub struct ChildProcess(Rc<Inner>);

impl ChildProcess {
    /// `spawn(file, args, options)`. The child runs when this returns: Node says so in the
    /// `spawn` event, and a failure in the `error` event.
    pub fn spawn(
        file: &str,
        args: &[impl AsRef<str>],
        options: &SpawnOptions,
    ) -> std::result::Result<ChildProcess, SpawnError> {
        let env = options.env.iter().flatten();
        let path = path_of(env.map(|(name, value)| (name.as_ref(), value.as_ref())));
        let cwd = options.cwd.as_deref().map(OsStr::new);
        let program = ChildProgram::find(file.as_ref(), cwd, path).map_err(|error| SpawnError::new(file, &error))?;
        let args = args.iter().map(|arg| string::to_utf8(arg.as_ref()).into_owned());
        Self::start(file, program.command(args).into(), options)
    }

    /// `spawn(command, { shell: true })`: `/bin/sh -c`, or `cmd.exe /d /s /c` on Windows.
    pub fn spawn_shell(command_line: &str, options: &SpawnOptions) -> std::result::Result<ChildProcess, SpawnError> {
        #[cfg(not(windows))]
        let (file, command) = {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.arg("-c").arg(command_line);
            ("/bin/sh".to_owned(), command)
        };
        #[cfg(windows)]
        let (file, command) = {
            let named = std::env::var("comspec").ok().filter(|file| !file.is_empty());
            let file = named.unwrap_or_else(|| "cmd.exe".to_owned());
            let mut command = tokio::process::Command::new(&file);
            let program = file.rsplit('\\').next().unwrap_or(&file).to_ascii_lowercase();
            if matches!(&*program, "cmd" | "cmd.exe") {
                command.raw_arg(format!("/d /s /c \"{command_line}\""));
            } else {
                command.arg("-c").arg(command_line);
            }
            (file, command)
        };
        Self::start(&file, command, options)
    }

    fn start(
        file: &str,
        mut command: tokio::process::Command,
        options: &SpawnOptions,
    ) -> std::result::Result<ChildProcess, SpawnError> {
        // An empty one is this process's own.
        if let Some(cwd) = options.cwd.as_ref().filter(|cwd| !cwd.is_empty()) {
            command.current_dir(cwd);
        }
        if let Some(env) = &options.env {
            command.env_clear();
            command.envs(required_env(env.iter().map(|(name, _)| name.as_ref())));
            command.envs(child_env(env));
        }
        command.stdin(options.stdin);
        command.stdout(options.stdout);
        command.stderr(options.stderr);
        #[cfg(windows)]
        {
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // A detached child has no console at all, and Windows ignores the last flag beside it.
            let mut flags = 0;
            if options.detached {
                flags |= DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
            }
            if options.windows_hide {
                flags |= CREATE_NO_WINDOW;
            }
            command.creation_flags(flags);
        }
        let mut child = start(command, options.detached).map_err(|error| SpawnError::new(file, &error))?;
        let pid = child.id();
        let (stdin, input) = child.stdin.take().map(StdinPipe::new).unzip();
        let stdout = child.stdout.take().map(|stream| Box::new(stream) as ChildOutput);
        let stderr = child.stderr.take().map(|stream| Box::new(stream) as ChildOutput);
        let running = Rc::new(Running {
            child: RefCell::new(child),
            #[cfg(windows)]
            killed: std::cell::Cell::new(None),
        });
        let exited = Promise::spawn({
            let running = running.clone();
            let in_flight = InFlight::new();
            async move {
                let exit = running.wait().await;
                drop(in_flight);
                // Node looks at its signals last: all that follows from the end of the child's output,
                // such as an answer to its last words, comes before `exit`. The first turn takes up an
                // end that is there by now, the second waits for what follows from it.
                next_turn().await;
                next_turn().await;
                if let Some(input) = input {
                    input.close();
                }
                exit
            }
        });
        Ok(Self::from_parts(ChildParts {
            pid,
            stdin,
            stdout,
            stderr,
            exited,
            kill: Box::new(move |signal| running.kill(signal)),
        }))
    }

    pub fn from_parts(parts: ChildParts) -> Self {
        ChildProcess(Rc::new(Inner {
            pid: parts.pid,
            stdin: RefCell::new(parts.stdin),
            stdout: RefCell::new(parts.stdout),
            stderr: RefCell::new(parts.stderr),
            exited: parts.exited,
            kill: parts.kill,
        }))
    }

    pub fn pid(&self) -> Option<u32> {
        self.0.pid
    }

    /// The child's standard input, for whoever takes it first. Dropping it closes it.
    pub fn take_stdin(&self) -> Option<ChildStdin> {
        self.0.stdin.borrow_mut().take()
    }

    pub fn take_stdout(&self) -> Option<ChildOutput> {
        self.0.stdout.borrow_mut().take()
    }

    pub fn take_stderr(&self) -> Option<ChildOutput> {
        self.0.stderr.borrow_mut().take()
    }

    /// Give a stream back, for whoever takes it next: `stdout.unshift(rest)` is a reader that starts
    /// with `rest`.
    pub fn put_stdin(&self, stdin: ChildStdin) {
        *self.0.stdin.borrow_mut() = Some(stdin);
    }

    pub fn put_stdout(&self, stdout: ChildOutput) {
        *self.0.stdout.borrow_mut() = Some(stdout);
    }

    /// The `exit` event. Output may still be on its way: `close` is this and the end of both
    /// output streams.
    pub fn exited(&self) -> Promise<ProcessExit> {
        self.0.exited.clone()
    }

    /// `child.exitCode === null && child.signalCode === null`.
    pub fn is_running(&self) -> bool {
        !self.0.exited.is_settled()
    }

    /// Send `signal` unless the child has already exited (`killIfRunning` in the TypeScript).
    /// Node's `child.killed` is not consulted, and not kept: it is set by the first `kill()`, so
    /// a guard on it would turn a later SIGKILL into nothing while the child is still alive.
    pub fn kill(&self, signal: Signal) {
        if self.is_running() {
            (self.0.kill)(signal);
        }
    }

    pub fn same_as(&self, other: &ChildProcess) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for ChildProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildProcess")
            .field("pid", &self.0.pid)
            .field("exited", &self.0.exited.peek())
            .finish()
    }
}

/// `output.on("data", on_chunk)`: hand over what the child writes, as it comes. The promise settles
/// at the end of the stream, or when reading it fails: a child that is gone needs no other word.
pub fn read_chunks(output: Option<ChildOutput>, mut on_chunk: impl FnMut(&[u8]) + 'static) -> Promise<()> {
    let Some(mut output) = output else {
        return Promise::resolved(());
    };
    Promise::spawn(async move {
        let mut buffer = vec![0; 64 * 1024];
        while let Ok(n @ 1..) = output.read(&mut buffer).await {
            on_chunk(&buffer[..n]);
        }
    })
}

/// [`read_chunks`] after `setEncoding("utf8")`: each chunk as text, a character never cut in two.
pub fn read_text(output: Option<ChildOutput>, on_text: impl FnMut(&str) + 'static) -> Promise<()> {
    let on_text = Rc::new(RefCell::new(on_text));
    let decoder = Rc::new(RefCell::new(StringDecoder::default()));
    let ended = read_chunks(output, {
        let (on_text, decoder) = (on_text.clone(), decoder.clone());
        move |chunk| {
            let text = decoder.borrow_mut().write(chunk);
            if !text.is_empty() {
                on_text.borrow_mut()(&text);
            }
        }
    });
    Promise::spawn(async move {
        ended.await;
        let rest = decoder.borrow_mut().end();
        if !rest.is_empty() {
            on_text.borrow_mut()(&rest);
        }
    })
}

/// `stdin.end(data)`, where a child that never reads it, or is gone, is not an error.
pub fn end_stdin(stdin: Option<ChildStdin>, data: Vec<u8>) {
    let Some(mut stdin) = stdin else { return };
    crate::async_local::spawn(async move {
        if stdin.write_all(&data).await.is_ok() {
            let _ = stdin.shutdown().await;
        }
    });
}

/// `child.stdin` as a stream that queues: [`write`](Self::write) returns at once, and what is
/// written is sent in order. A child that is gone, or does not read, is not an error here; its exit
/// says so. Dropping the queue ends the stream once everything in it is sent.
pub struct StdinQueue {
    queued: mpsc::UnboundedSender<Vec<u8>>,
    sending: tokio::task::AbortHandle,
}

impl StdinQueue {
    pub fn new(stdin: Option<ChildStdin>) -> Self {
        let (queued, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
        let sending = crate::async_local::spawn(async move {
            let Some(mut stdin) = stdin else { return };
            while let Some(data) = queue.recv().await {
                if stdin.write_all(&data).await.is_err() {
                    return;
                }
            }
            let _ = stdin.shutdown().await;
        });
        StdinQueue {
            queued,
            sending: sending.abort_handle(),
        }
    }

    pub fn write(&self, data: impl Into<Vec<u8>>) {
        let _ = self.queued.send(data.into());
    }

    /// Close the stream now, without what is still queued.
    pub fn destroy(&self) {
        self.sending.abort();
    }
}

/// On Windows names that differ only by case are one variable, and Node keeps the first in order.
#[cfg(windows)]
fn child_env(env: &[(String, String)]) -> Vec<(String, String)> {
    let mut last: Vec<(String, String)> = Vec::with_capacity(env.len());
    for (name, value) in env {
        match last.iter_mut().find(|(own, _)| own == name) {
            Some(entry) => entry.1.clone_from(value),
            None => last.push((name.clone(), value.clone())),
        }
    }
    last.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    let mut seen = std::collections::HashSet::new();
    last.retain(|(name, _)| seen.insert(name.to_uppercase()));
    last
}

#[cfg(not(windows))]
fn child_env(env: &[(String, String)]) -> impl Iterator<Item = (&String, &String)> {
    env.iter().map(|(name, value)| (name, value))
}

struct Running {
    child: RefCell<tokio::process::Child>,
    /// Windows has no signals: the child is terminated, and Node reports the one it was sent.
    #[cfg(windows)]
    killed: std::cell::Cell<Option<Signal>>,
}

impl Running {
    async fn wait(self: Rc<Self>) -> ProcessExit {
        // The wait is made anew for each poll, so nothing holds the child between polls and `kill`
        // can reach it. It is cancel safe: what it has learned is kept in the child.
        let status = poll_fn(|cx| {
            let mut child = self.child.borrow_mut();
            pin!(child.wait()).poll(cx)
        })
        .await;
        match status {
            Ok(status) => self.exit_of(status),
            // Not a child of this process any more: it is gone, and how it ended is not known.
            Err(_) => ProcessExit {
                code: None,
                signal: None,
            },
        }
    }

    #[cfg(unix)]
    fn exit_of(&self, status: ExitStatus) -> ProcessExit {
        use std::os::unix::process::ExitStatusExt;
        ProcessExit {
            code: status.code(),
            signal: status.signal().and_then(Signal::from_number),
        }
    }

    #[cfg(windows)]
    fn exit_of(&self, status: ExitStatus) -> ProcessExit {
        match self.killed.get() {
            Some(signal) => ProcessExit::signal(signal),
            None => ProcessExit {
                code: status.code(),
                signal: None,
            },
        }
    }

    #[cfg(unix)]
    fn kill(&self, signal: Signal) {
        // `id` is `None` once the child was reaped, so the number cannot be another process's.
        let pid = self.child.borrow().id().and_then(|pid| i32::try_from(pid).ok());
        let (Some(pid), Some(number)) = (pid.and_then(rustix::process::Pid::from_raw), signal.number()) else {
            return;
        };
        if let Some(signal) = rustix::process::Signal::from_named_raw(number) {
            // It may have exited since: that is what the caller wanted.
            let _ = rustix::process::kill_process(pid, signal);
        }
    }

    #[cfg(windows)]
    fn kill(&self, signal: Signal) {
        // The ones libuv takes; Node refuses the others.
        if ![Signal::TERM, Signal::KILL, Signal::INT, Signal::QUIT].contains(&signal) {
            return;
        }
        let mut child = self.child.borrow_mut();
        // `start_kill` also succeeds for one that has ended by itself, and that one keeps its exit code.
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        if child.start_kill().is_ok() {
            self.killed.set(Some(signal));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    async fn local<T>(work: impl Future<Output = T>) -> T {
        tokio::task::LocalSet::new().run_until(work).await
    }

    #[cfg(unix)]
    async fn output_of(child: &ChildProcess) -> String {
        let mut text = String::new();
        child.take_stdout().unwrap().read_to_string(&mut text).await.unwrap();
        text
    }

    #[test]
    fn an_environment_of_its_own_is_completed_with_what_windows_programs_need() {
        let own = |name: &str| (name != "LOGONSERVER").then(|| OsString::from(format!("own {name}")));
        let names = |given: &[&str]| -> Vec<&str> {
            let added = required_beside(given.iter().map(OsStr::new), own);
            assert!(added.iter().all(|(name, value)| *value == *format!("own {name}")));
            added.into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(
            names(&["OTHER", "Path", "systemroot"]),
            [
                "HOMEDRIVE",
                "HOMEPATH",
                "SYSTEMDRIVE",
                "TEMP",
                "USERDOMAIN",
                "USERNAME",
                "USERPROFILE",
                "WINDIR"
            ]
        );
        assert_eq!(names(&[]).len(), 10);
        assert_eq!(required_env([]).is_empty(), !cfg!(windows));
    }

    #[test]
    fn names_signals_both_ways() {
        assert_eq!(Signal::parse("SIGTERM"), Some(Signal::TERM));
        assert_eq!(Signal::from_number(9), Some(Signal::KILL));
        assert_eq!(Signal::KILL.number(), Some(9));
        assert_eq!(Signal::parse("TERM"), None);
        assert_eq!(ProcessExit::signal(Signal::TERM).describe(), "SIGTERM");
        assert_eq!(ProcessExit::code(3).describe(), "exit 3");
    }

    #[tokio::test]
    async fn a_missing_program_fails_with_nodes_words() {
        local(async {
            let none: &[&str] = &[];
            let error = ChildProcess::spawn("no-such-program", none, &SpawnOptions::default()).unwrap_err();
            assert_eq!(error.to_string(), "spawn no-such-program ENOENT");
            assert!(error.not_found());
        })
        .await;
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use pretty_assertions::assert_eq;
        use tokio::sync::oneshot;

        #[tokio::test]
        async fn reports_the_exit_and_carries_the_streams() {
            local(async {
                let child = ChildProcess::spawn("cat", &["-"], &SpawnOptions::default()).unwrap();
                assert!(child.is_running());
                let mut stdin = child.take_stdin().unwrap();
                stdin.write_all(b"hello").await.unwrap();
                stdin.shutdown().await.unwrap();
                drop(stdin);
                assert_eq!(output_of(&child).await, "hello");
                assert_eq!(child.exited().await, ProcessExit::code(0));
                assert!(!child.is_running());
                child.kill(Signal::KILL);
                assert!(child.take_stdin().is_none());
            })
            .await;
        }

        #[tokio::test]
        async fn a_later_signal_still_reaches_a_child_that_ignored_the_first() {
            local(async {
                let script = "trap '' TERM; echo ready; while :; do sleep 0.05; done";
                let child = ChildProcess::spawn_shell(script, &SpawnOptions::default()).unwrap();
                let mut stdout = child.take_stdout().unwrap();
                let mut ready = [0; 6];
                stdout.read_exact(&mut ready).await.unwrap();
                child.kill(Signal::TERM);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                assert!(child.is_running());
                child.kill(Signal::KILL);
                assert_eq!(child.exited().await, ProcessExit::signal(Signal::KILL));
            })
            .await;
        }

        #[tokio::test]
        async fn sends_what_is_queued_in_order_and_then_ends_the_stream() {
            local(async {
                let none: &[&str] = &[];
                let child = ChildProcess::spawn("cat", none, &SpawnOptions::default()).unwrap();
                let stdin = StdinQueue::new(child.take_stdin());
                stdin.write("one ");
                stdin.write("two");
                drop(stdin);
                assert_eq!(output_of(&child).await, "one two");
                assert_eq!(child.exited().await, ProcessExit::code(0));

                let child = ChildProcess::spawn("cat", none, &SpawnOptions::default()).unwrap();
                let stdin = StdinQueue::new(child.take_stdin());
                stdin.destroy();
                stdin.write("dropped");
                assert_eq!(output_of(&child).await, "");
            })
            .await;
        }

        /// `child.stdin` is destroyed at the exit in Node.
        #[tokio::test]
        async fn closes_the_input_of_a_child_that_left_another_reading_it() {
            local(async {
                // The one left behind says so once it has read the end of its input. A shell gives a
                // background command an empty input unless it is told otherwise.
                let script = "exec 3<&0; (cat <&3 >/dev/null; echo ended) & exit 4";
                let child = ChildProcess::spawn_shell(script, &SpawnOptions::default()).unwrap();
                let mut stdin = child.take_stdin().unwrap();
                assert_eq!(output_of(&child).await, "ended\n");
                assert_eq!(child.exited().await, ProcessExit::code(4));
                let error = stdin.write_all(b"late").await.unwrap_err();
                assert!(StdinDestroyed::is(&error));
                assert_eq!(error.to_string(), "Cannot call write after a stream was destroyed");
                stdin.shutdown().await.unwrap();
            })
            .await;
        }

        /// An answer to the last words of a child that has gone fails as a write to a pipe that nobody
        /// reads, if it fails, however far it is from the reader to the writer.
        #[tokio::test]
        async fn what_follows_from_the_end_of_its_output_comes_before_its_exit() {
            const ALONE: &str = "ORRERY_TEST_ALONE";
            const NAME: &str = "what_follows_from_the_end_of_its_output_comes_before_its_exit";
            if std::env::var_os(ALONE).is_none() {
                // A program that another test starts at the same time has these pipes too, for a moment.
                let output = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &format!("child_process::tests::unix::{NAME}")])
                    .env(ALONE, "1")
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
                return;
            }
            local(async {
                for _ in 0..50 {
                    let child = ChildProcess::spawn_shell("printf half", &SpawnOptions::default()).unwrap();
                    let mut stdin = child.take_stdin().unwrap();
                    let (ended, end) = oneshot::channel();
                    let (told, answer) = oneshot::channel();
                    let output = child.take_stdout();
                    crate::spawn(async move {
                        read_chunks(output, |_| ()).await;
                        ended.send(()).unwrap();
                    });
                    crate::spawn(async move {
                        end.await.unwrap();
                        told.send(()).unwrap();
                    });
                    answer.await.unwrap();
                    // The system may close the child's output a moment before its input.
                    if let Err(error) = stdin.write_all(b"What?").await {
                        assert_eq!(error.raw_os_error(), Some(32), "{error}");
                    }
                    assert_eq!(child.exited().await, ProcessExit::code(0));
                }
            })
            .await;
        }

        #[tokio::test]
        async fn a_write_that_waits_for_room_fails_at_the_exit() {
            local(async {
                let script = "exec 3<&0; sleep 5 <&3 >/dev/null & echo $!; sleep 0.1";
                let child = ChildProcess::spawn_shell(script, &SpawnOptions::default()).unwrap();
                let mut stdin = child.take_stdin().unwrap();
                let error = stdin.write_all(&vec![0; 1 << 20]).await.unwrap_err();
                assert!(StdinDestroyed::is(&error));
                assert!(!child.is_running());
                let mut left = [0; 16];
                let n = child.take_stdout().unwrap().read(&mut left).await.unwrap();
                let pid = std::str::from_utf8(&left[..n]).unwrap().trim();
                ChildProcess::spawn("kill", &[pid], &SpawnOptions::default()).unwrap();
            })
            .await;
        }

        #[tokio::test]
        async fn runs_in_the_directory_and_environment_it_is_given() {
            local(async {
                let options = SpawnOptions {
                    cwd: Some("/".to_owned()),
                    env: Some(vec![
                        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
                        ("GREETING".to_owned(), "first".to_owned()),
                        ("GREETING".to_owned(), "second".to_owned()),
                    ]),
                    ..SpawnOptions::default()
                };
                let child =
                    ChildProcess::spawn_shell("pwd; echo $GREETING; echo ${HOME-none}; exit 3", &options).unwrap();
                assert_eq!(output_of(&child).await, "/\nsecond\nnone\n");
                assert_eq!(child.exited().await, ProcessExit::code(3));
            })
            .await;
        }
    }
}
