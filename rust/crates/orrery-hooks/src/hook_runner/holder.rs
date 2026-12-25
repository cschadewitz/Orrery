//! Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the holder, a small program
//! of Orrery's that starts a command hook's program from inside its containment, and Orrery's end
//! of the channel to it.
//!
//! Both routes start the holder first, put it inside the containment (a cgroup leaf, or as process
//! 1 of a pid namespace), check from outside that it is there, and only then tell it to start the
//! program. So nothing of the hook's runs outside, and everything it starts is born inside. The
//! holder is Orrery's own program under a hidden argument ([`HOOK_HOLDER_ARGUMENT`]), in an empty
//! environment, with the hook's stdin, stdout and stderr as its own 0, 1 and 2, which the program
//! inherits as they are; it writes nothing to them. Its channel is descriptor 3.
//!
//! On start it refuses to go on (exit 75) if descriptor 3 would pass to a program it starts, and
//! closes every other descriptor it was handed that would. It then says `ready`, starts the program
//! once on `start` with the hook's argument vector, environment and working directory, says `started`,
//! `error` (the program could not be started) or `exited`, and leaves when the channel closes. In a
//! cgroup leaf it is told the leaf's `cgroup.kill` with `start`, and writes `1` there as it leaves, so
//! that a daemon that dies (its end of the channel closes) leaves nothing of the hook's running; a pid
//! namespace needs no such word, since its first process leaving ends it. What the holder says is
//! never taken as the end of anything: each route reads that from the kernel.

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;

use orrery_base::{Json, ProcessExit, Promise, Signal, json};
use orrery_js::json as js;
use orrery_sys::spawn::{ChildExit, ChildHandle, ChildStream, SpawnOptions, UnixStream, spawn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::command_line::HookCommandLine;
use super::containment::ChildOpen;
use super::environment::HookEnv;

/// The argument that makes Orrery's program a holder. `main` hands over to [`hook_holder_main`] on it
/// before it does anything else.
pub const HOOK_HOLDER_ARGUMENT: &str = "__hook-holder";
/// After it, for the probe: end at once.
const PROBE: &str = "probe";

/// The holder's exit code when a program it starts would get its channel.
const NO_CHANNEL: u8 = 75;

/// The program that runs as the holder, and the arguments that make it one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookHolder {
    pub file: String,
    pub args: Vec<String>,
}

impl HookHolder {
    /// This very program; `None` when the system cannot name its file.
    pub fn own() -> Option<Self> {
        Some(HookHolder {
            file: orrery_sys::process::exec_path()?.to_owned(),
            args: vec![HOOK_HOLDER_ARGUMENT.to_owned()],
        })
    }

    pub(super) fn words(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.file.as_str()).chain(self.args.iter().map(String::as_str))
    }

    /// The words that start a holder which ends at once: whether it can run at all.
    pub(super) fn probe_words(&self) -> impl Iterator<Item = &str> {
        self.words().chain(std::iter::once(PROBE))
    }
}

/// The holder's `main`: `args` are the arguments after [`HOOK_HOLDER_ARGUMENT`].
pub fn hook_holder_main(args: &[String]) -> ExitCode {
    // Nothing of the holder's own may reach the hook's stderr.
    std::panic::set_hook(Box::new(|_| {}));
    if args.first().is_some_and(|arg| arg == PROBE) {
        return ExitCode::SUCCESS;
    }
    let Some(channel) = orrery_sys::inherited::take_channel(3) else {
        return ExitCode::from(NO_CHANNEL);
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    let Ok(runtime) = runtime else {
        return ExitCode::FAILURE;
    };
    let hold = async {
        let kill_on_leave = RefCell::new(None);
        if channel.set_nonblocking(true).is_ok()
            && let Ok(channel) = UnixStream::from_std(channel)
        {
            hold(channel, &kill_on_leave).await;
        }
        // In a cgroup leaf: everything in it ends with the holder, Orrery gone or not.
        if let Some(kill) = kill_on_leave.into_inner() {
            let _ = std::fs::write(kill, "1");
        }
    };
    tokio::task::LocalSet::new().block_on(&runtime, hold);
    // Leaving is what ends the namespace: do not wait for anything still open here.
    std::process::exit(0)
}

/// Serve the channel until it closes, or says something that is not a message.
async fn hold(channel: UnixStream, kill_on_leave: &RefCell<Option<String>>) {
    let (reader, mut writer) = channel.into_split();
    let mut lines = Lines::new(reader);
    let mut asked = false;
    let mut running: Option<Promise<ChildExit>> = None;
    if !say(&mut writer, json!({ "ready": std::process::id() })).await {
        return;
    }
    loop {
        let line = tokio::select! {
            line = lines.next() => line,
            exit = end_of(running.clone()) => {
                running = None;
                let signal = exit.signal.and_then(Signal::from_number).map(Signal::as_str);
                if !say(&mut writer, json!({ "exited": { "code": exit.code, "signal": signal } })).await {
                    return;
                }
                continue;
            }
        };
        let Some(Ok(message)) = line.map(|line| js::parse(&line)) else {
            return;
        };
        if message["op"] != "start" || asked {
            continue;
        }
        asked = true;
        if let Some(kill) = message["killOnLeave"].as_str() {
            *kill_on_leave.borrow_mut() = Some(kill.to_owned());
        }
        let said = match start(&message) {
            Ok(started) => {
                running = Some(started.exited());
                json!({ "started": started.pid() })
            }
            Err(code) => json!({ "error": code }),
        };
        if !say(&mut writer, said).await {
            return;
        }
    }
}

/// The program's end; never, while there is no program.
async fn end_of(running: Option<Promise<ChildExit>>) -> ChildExit {
    match running {
        Some(running) => running.await,
        None => std::future::pending().await,
    }
}

fn start(message: &Json) -> Result<ChildHandle, String> {
    let text = |value: &Json| value.as_str().map(str::to_owned);
    let (Some(file), Some(args), Some(env)) = (
        text(&message["file"]),
        message["args"].as_array(),
        message["env"].as_object(),
    ) else {
        return Err("an error".to_owned());
    };
    let options = SpawnOptions {
        cwd: text(&message["cwd"]).map(Into::into),
        env: Some(
            env.iter()
                .filter_map(|(name, value)| Some((name.into(), value.as_str()?.into())))
                .collect(),
        ),
        stdin: ChildStream::Inherit,
        stdout: ChildStream::Inherit,
        stderr: ChildStream::Inherit,
        ..SpawnOptions::default()
    };
    match spawn(file, args.iter().filter_map(Json::as_str), options) {
        Ok(child) => Ok(child.handle),
        Err(error) => Err(error.code.to_owned()),
    }
}

async fn say(writer: &mut OwnedWriteHalf, message: Json) -> bool {
    writer.write_all(line_of(&message).as_bytes()).await.is_ok()
}

fn line_of(message: &Json) -> String {
    let mut line = js::stringify(message);
    line.push('\n');
    line
}

/// The lines of a stream, each without its end. An unfinished last line is not one.
struct Lines {
    reader: OwnedReadHalf,
    waiting: Vec<u8>,
}

impl Lines {
    fn new(reader: OwnedReadHalf) -> Self {
        Lines {
            reader,
            waiting: Vec::new(),
        }
    }

    /// `None` at the end of the stream, or when it cannot be read. Cancelling this loses nothing.
    async fn next(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.waiting.iter().position(|byte| *byte == b'\n') {
                let line = String::from_utf8_lossy(&self.waiting[..end]).into_owned();
                self.waiting.drain(..=end);
                return Some(line);
            }
            if !matches!(self.reader.read_buf(&mut self.waiting).await, Ok(1..)) {
                return None;
            }
        }
    }
}

/// What the holder says, as Orrery hears it. Each is called at most once, in this order.
pub(super) trait HookHolderEvents {
    fn ready(&self);
    fn started(&self);
    /// The program could not be started (`ENOENT` and the like), or the holder said something unreadable.
    fn failed(&self, reason: &str);
    fn exited(&self, exit: ProcessExit);
}

/// Orrery's end of the channel.
pub(super) struct HookHolderChannel {
    /// What is still to be written. Gone once the channel is to end.
    queue: RefCell<Option<mpsc::UnboundedSender<String>>>,
    writing: AbortHandle,
    reading: RefCell<Option<AbortHandle>>,
}

/// The part that listens: it starts once whoever is called exists.
pub(super) struct HookHolderListener {
    reader: OwnedReadHalf,
    open: Rc<ChildOpen>,
}

impl HookHolderChannel {
    /// `open`: held until the channel has closed.
    pub fn new(control: UnixStream, open: Rc<ChildOpen>) -> (Self, HookHolderListener) {
        let (reader, mut writer) = control.into_split();
        let (queue, mut queued) = mpsc::unbounded_channel::<String>();
        let writing = orrery_base::spawn(async move {
            while let Some(line) = queued.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let channel = HookHolderChannel {
            queue: RefCell::new(Some(queue)),
            writing: writing.abort_handle(),
            reading: RefCell::default(),
        };
        (channel, HookHolderListener { reader, open })
    }

    /// Hear the holder, telling `on` what it says.
    pub fn listen(&self, listener: HookHolderListener, on: Rc<dyn HookHolderEvents>) {
        let HookHolderListener { reader, open } = listener;
        let writing = self.writing.clone();
        let reading = orrery_base::spawn(async move {
            let _open = open;
            let mut lines = Lines::new(reader);
            let mut heard = Heard::default();
            while let Some(line) = lines.next().await {
                if !heard.hear(&line, &*on) {
                    // Whatever else it says is read and dropped.
                    while lines.next().await.is_some() {}
                    break;
                }
            }
            // The holder's end is closed: so is this one.
            writing.abort();
        });
        *self.reading.borrow_mut() = Some(reading.abort_handle());
    }

    /// Tell the holder to start `line` in `cwd` with exactly `env`.
    pub fn start(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv, kill_on_leave: Option<&str>) {
        let mut start = json!({
            "op": "start",
            "file": line.file,
            "args": line.args,
            "cwd": cwd,
            "env": env,
        });
        if let Some(kill) = kill_on_leave {
            start["killOnLeave"] = kill.into();
        }
        if let Some(queue) = &*self.queue.borrow() {
            let _ = queue.send(line_of(&start));
        }
    }

    /// Send what is queued, then say that nothing more comes. The holder leaves on it.
    pub fn end(&self) {
        self.queue.borrow_mut().take();
    }

    /// Close this end now. The holder leaves on it.
    pub fn destroy(&self) {
        self.end();
        self.writing.abort();
        if let Some(reading) = &*self.reading.borrow() {
            reading.abort();
        }
    }
}

#[derive(Default)]
struct Heard {
    ready: bool,
    started: bool,
    exited: bool,
}

impl Heard {
    /// Pass one line on. False once the holder has failed, and nothing it says counts any more.
    fn hear(&mut self, said: &str, on: &dyn HookHolderEvents) -> bool {
        let Ok(Json::Object(message)) = js::parse(said) else {
            on.failed("the holder said something Orrery cannot read");
            return false;
        };
        if message.contains_key("ready") && !self.ready {
            self.ready = true;
            on.ready();
        } else if message.contains_key("started") && self.ready && !self.started {
            self.started = true;
            on.started();
        } else if let Some(error) = message.get("error").filter(|_| self.ready && !self.started) {
            on.failed(error.as_str().unwrap_or("an error"));
            return false;
        } else if let Some(exit) = message.get("exited").filter(|_| self.started && !self.exited) {
            self.exited = true;
            on.exited(ProcessExit {
                code: exit["code"].as_i64().and_then(|code| code.try_into().ok()),
                signal: exit["signal"].as_str().and_then(Signal::parse),
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    impl HookHolderEvents for Log {
        fn ready(&self) {
            self.0.borrow_mut().push("ready".into());
        }
        fn started(&self) {
            self.0.borrow_mut().push("started".into());
        }
        fn failed(&self, reason: &str) {
            self.0.borrow_mut().push(format!("failed {reason}"));
        }
        fn exited(&self, exit: ProcessExit) {
            self.0
                .borrow_mut()
                .push(format!("exited {:?} {:?}", exit.code, exit.signal.map(Signal::as_str)));
        }
    }

    fn heard(lines: &[&str]) -> Vec<String> {
        let (log, mut heard) = (Log::default(), Heard::default());
        for line in lines {
            if !heard.hear(line, &log) {
                break;
            }
        }
        log.0.into_inner()
    }

    #[test]
    fn each_word_counts_once_and_only_in_its_order() {
        assert_eq!(
            heard(&[
                r#"{"started":7}"#,
                r#"{"exited":{"code":0,"signal":null}}"#,
                r#"{"ready":1}"#,
                r#"{"ready":1}"#,
                r#"{"exited":{"code":0,"signal":null}}"#,
                r#"{"started":7}"#,
                r#"{"error":"ENOENT"}"#,
                r#"{"other":1}"#,
                r#"{"exited":{"code":null,"signal":"SIGKILL"}}"#,
                r#"{"exited":{"code":0,"signal":null}}"#,
            ]),
            ["ready", "started", "exited None Some(\"SIGKILL\")"]
        );
        assert_eq!(
            heard(&[r#"{"ready":1}"#, r#"{"error":"ENOENT"}"#, r#"{"started":7}"#]),
            ["ready", "failed ENOENT"]
        );
        for unreadable in ["{", "7", "null", ""] {
            assert_eq!(
                heard(&[unreadable, r#"{"ready":1}"#]),
                ["failed the holder said something Orrery cannot read"]
            );
        }
    }
}
