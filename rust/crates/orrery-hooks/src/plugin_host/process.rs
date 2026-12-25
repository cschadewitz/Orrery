//! The plugin host's process and the two threads that carry its frames.
//!
//! The threads exist for the calls that a synchronous function of the daemon makes: while one waits,
//! the daemon's own thread is blocked, so nothing on it could read the answer.

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use orrery_base::{Json, Result};
use orrery_js::json;
use tokio::sync::mpsc::UnboundedSender;

use super::error::read_error;
use super::frames;

/// How long the host gets to be gone once its output has ended.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// How to start the plugin host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginHostProgram {
    pub node: String,
    /// Loader flags, the host's entry file and nothing else.
    pub args: Vec<String>,
}

/// What the host's side said, in order.
pub(super) enum Heard {
    Message(Json),
    Bytes(u32, Vec<u8>),
    /// The host is gone: how it ended. Nothing comes after this.
    Ended(String),
}

/// The answer to a call: `None` is `undefined`.
pub type Answer = Result<Option<Json>>;

/// The calls that the daemon's thread is blocked on. `None` once the host is gone.
type Blocked = Arc<Mutex<Option<HashMap<u64, SyncSender<Answer>>>>>;

pub(super) struct HostProcess {
    child: Arc<Mutex<Child>>,
    /// `None` once the host's input is closed.
    frames: Option<Sender<Vec<u8>>>,
    blocked: Blocked,
}

impl HostProcess {
    pub fn start(program: &PluginHostProgram, heard: UnboundedSender<Heard>) -> io::Result<HostProcess> {
        let mut command = Command::new(&program.node);
        command.args(&program.args).stdin(Stdio::piped()).stdout(Stdio::piped());
        in_its_own_group(&mut command);
        let mut child = command.spawn()?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let (stdin, stdout) = pipes.ok_or_else(|| io::Error::other("the plugin host has no pipes"))?;
        let child = Arc::new(Mutex::new(child));
        let blocked: Blocked = Arc::new(Mutex::new(Some(HashMap::new())));
        let (frames, queued) = channel();
        thread::Builder::new()
            .name("plugin-host-in".to_owned())
            .spawn(move || write_frames(stdin, &queued))?;
        let reader = Reader {
            child: child.clone(),
            blocked: blocked.clone(),
            heard,
        };
        thread::Builder::new()
            .name("plugin-host-out".to_owned())
            .spawn(move || reader.run(stdout))?;
        Ok(HostProcess {
            child,
            frames: Some(frames),
            blocked,
        })
    }

    pub fn send(&self, frame: Vec<u8>) {
        if let Some(frames) = &self.frames {
            // A host that is gone reads nothing: `Heard::Ended` says so.
            let _ = frames.send(frame);
        }
    }

    /// Hand the answer to call `id` to the receiver instead of `heard`. `None`: the host is gone.
    pub fn block_on(&self, id: u64) -> Option<Receiver<Answer>> {
        let (answer, answered) = sync_channel(1);
        lock(&self.blocked).as_mut()?.insert(id, answer);
        Some(answered)
    }

    /// Close the host's input, which ends it.
    pub fn close(&mut self) {
        self.frames = None;
    }

    pub fn kill(&self) {
        // An error is a process that is gone already.
        let _ = lock(&self.child).kill();
    }
}

struct Reader {
    child: Arc<Mutex<Child>>,
    blocked: Blocked,
    heard: UnboundedSender<Heard>,
}

impl Reader {
    fn run(self, stdout: ChildStdout) {
        let failure = self.read_all(&mut BufReader::new(stdout)).err();
        let exit = self.wait();
        // Dropping the senders wakes who is blocked.
        lock(&self.blocked).take();
        let how = match (failure, exit) {
            (Some(failure), _) => failure.to_string(),
            (None, Ok(status)) => status.to_string(),
            (None, Err(error)) => error.to_string(),
        };
        let _ = self.heard.send(Heard::Ended(how));
    }

    fn read_all(&self, input: &mut impl io::Read) -> io::Result<()> {
        while let Some((kind, payload)) = frames::read_frame(input)? {
            let heard = match (kind, payload.split_first_chunk()) {
                (frames::JSON, _) => match self.message(&payload)? {
                    Some(message) => Heard::Message(message),
                    None => continue,
                },
                (_, Some((stream, bytes))) => Heard::Bytes(u32::from_be_bytes(*stream), bytes.to_vec()),
                (_, None) => return Err(garbled()),
            };
            if self.heard.send(heard).is_err() {
                break;
            }
        }
        Ok(())
    }

    /// The message, unless it is the answer somebody is blocked on.
    fn message(&self, payload: &[u8]) -> io::Result<Option<Json>> {
        let message = json::parse_slice(payload).map_err(|_| garbled())?;
        let id = message.get("id").and_then(Json::as_u64);
        let answer = answer_of(&message);
        let blocked = match (id, &answer) {
            (Some(id), Some(_)) => lock(&self.blocked).as_mut().and_then(|calls| calls.remove(&id)),
            _ => None,
        };
        let Some((blocked, answer)) = blocked.zip(answer) else {
            return Ok(Some(message));
        };
        let _ = blocked.send(answer);
        Ok(None)
    }

    /// The host closed its output, so it is on its way out, or no longer of use.
    fn wait(&self) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + EXIT_GRACE;
        loop {
            // Locked for an instant at a time, so that `kill` gets through.
            if let Some(status) = lock(&self.child).try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let mut child = lock(&self.child);
                let _ = child.kill();
                return child.wait();
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// What a `result` or an `error` answers.
pub(super) fn answer_of(message: &Json) -> Option<Answer> {
    match message.get("op")?.as_str()? {
        "result" => Some(Ok(message.get("value").cloned())),
        "error" => Some(Err(read_error(message.get("error").unwrap_or(&Json::Null)))),
        _ => None,
    }
}

fn garbled() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "it sent what is no message")
}

fn write_frames(stdin: ChildStdin, queued: &Receiver<Vec<u8>>) {
    let mut stdin = BufWriter::new(stdin);
    while let Ok(first) = queued.recv() {
        // Whatever else is waiting goes out in the same write.
        let sent = std::iter::once(first)
            .chain(queued.try_iter())
            .try_for_each(|frame| stdin.write_all(&frame));
        if sent.and_then(|()| stdin.flush()).is_err() {
            return;
        }
    }
}

/// No thread panics while it holds one of these locks.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ctrl-C in the daemon's terminal is for the daemon, which decides when the host ends.
fn in_its_own_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(command, CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
}
