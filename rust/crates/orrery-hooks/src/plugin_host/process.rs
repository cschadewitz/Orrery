//! The plugin host's process, the two threads that carry its frames and the one that waits for its end.
//!
//! The threads exist for the calls that a synchronous function of the daemon makes: while one waits,
//! the daemon's own thread is blocked, so nothing on it could read the answer.

use std::collections::HashMap;
use std::io::{self, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use orrery_base::{Json, Result};
use orrery_js::json;
use orrery_sys::process::ChildEnd;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::error::read_error;
use super::frames;

/// How long the host gets to be gone once its output has ended.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How long the output of a host that is gone may stay open without a word. What it wrote is there at once; the
/// end does not come while something that a plugin started has the output too.
const OUTPUT_GRACE: Duration = Duration::from_secs(1);
/// How many bytes of what the host said may wait for the daemon's thread before no more is read. What a plugin
/// says past that, a line of the log in a loop for example, waits in the host's own process.
const MOST_WAITING: usize = 4 * 1024 * 1024;

/// How to start the plugin host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginHostProgram {
    pub node: String,
    /// Loader flags, the host's entry file and nothing else.
    pub args: Vec<String>,
    /// The Node addon that creates a file in the directory that was checked, on macOS and Windows. What it does
    /// is built into this program; a plugin that wraps `fs.bound` calls the functions in its own process.
    pub owned_fs_addon: Option<String>,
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

/// What the daemon's thread and the one that reads from the host both look at.
struct Shared {
    /// The calls that the daemon's thread is blocked on. `None` once the host is gone.
    blocked: Option<HashMap<u64, SyncSender<Answer>>>,
    /// How many bytes of what the host said the daemon's thread has not dealt with.
    waiting: usize,
    /// Whether anybody hears what the host says.
    heard: bool,
    /// How many frames came.
    frames: u64,
    /// Whether the reader waits for the next one.
    reading: bool,
    /// How the reader ended: at the end of the output, or with what is no frame.
    read: Option<io::Result<()>>,
    /// Whether the process is gone.
    exited: bool,
}

impl Shared {
    /// Whether the host may be read from. While the daemon's thread is blocked on a call it deals with
    /// nothing, and the answer comes after whatever the host said before.
    fn reads_on(&self) -> bool {
        self.waiting < MOST_WAITING || !self.heard || self.blocked.as_ref().is_some_and(|calls| !calls.is_empty())
    }
}

/// [`Shared`], and what tells the reader that it has changed.
type Watched = Arc<(Mutex<Shared>, Condvar)>;

/// What the host says, for the daemon's thread.
pub(super) struct Hearing {
    /// Each with the bytes it came in.
    receiver: UnboundedReceiver<(Heard, usize)>,
    shared: Watched,
    /// The bytes of what was given out last, which is dealt with when more is asked for.
    last: usize,
}

impl Hearing {
    pub async fn next(&mut self) -> Option<Heard> {
        let last = std::mem::take(&mut self.last);
        if last > 0 {
            lock(&self.shared.0).waiting -= last;
            self.shared.1.notify_all();
        }
        let (heard, bytes) = self.receiver.recv().await?;
        self.last = bytes;
        Some(heard)
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        lock(&self.shared.0).heard = false;
        self.shared.1.notify_all();
    }
}

pub(super) struct HostProcess {
    child: Arc<Mutex<Child>>,
    /// `None` once the host's input is closed.
    frames: Option<Sender<Vec<u8>>>,
    shared: Watched,
}

impl HostProcess {
    pub fn start(program: &PluginHostProgram) -> io::Result<(HostProcess, Hearing)> {
        let mut command = Command::new(&program.node);
        command.args(&program.args).stdin(Stdio::piped()).stdout(Stdio::piped());
        if let Some(addon) = &program.owned_fs_addon {
            command.env("ORRERY_OWNED_FS_ADDON", addon);
        }
        in_its_own_group(&mut command);
        let mut child = command.spawn()?;
        let end = ChildEnd::of(&child)?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let (stdin, stdout) = pipes.ok_or_else(|| io::Error::other("the plugin host has no pipes"))?;
        let child = Arc::new(Mutex::new(child));
        let shared = Shared {
            blocked: Some(HashMap::new()),
            waiting: 0,
            heard: true,
            frames: 0,
            reading: false,
            read: None,
            exited: false,
        };
        let shared: Watched = Arc::new((Mutex::new(shared), Condvar::new()));
        let (heard, receiver) = unbounded_channel();
        let (frames, queued) = channel();
        thread::Builder::new()
            .name("plugin-host-in".to_owned())
            .spawn(move || write_frames(stdin, &queued))?;
        let reader = Reader {
            child: child.clone(),
            shared: shared.clone(),
            heard: heard.clone(),
        };
        thread::Builder::new()
            .name("plugin-host-out".to_owned())
            .spawn(move || reader.run(stdout))?;
        let watcher = Watcher {
            child: child.clone(),
            shared: shared.clone(),
            heard,
        };
        thread::Builder::new()
            .name("plugin-host-end".to_owned())
            .spawn(move || watcher.run(end))?;
        let hearing = Hearing {
            receiver,
            shared: shared.clone(),
            last: 0,
        };
        let process = HostProcess {
            child,
            frames: Some(frames),
            shared,
        };
        Ok((process, hearing))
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
        lock(&self.shared.0).blocked.as_mut()?.insert(id, answer);
        self.shared.1.notify_all();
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
    shared: Watched,
    heard: UnboundedSender<(Heard, usize)>,
}

impl Reader {
    fn run(self, stdout: ChildStdout) {
        let read = self.read_all(&mut BufReader::new(stdout));
        let (shared, changed) = &*self.shared;
        let mut shared = lock(shared);
        shared.read = Some(read);
        changed.notify_all();
        // The host closed its output, so it is on its way out, or no longer of use.
        let (shared, waited) = changed
            .wait_timeout_while(shared, EXIT_GRACE, |shared| !shared.exited)
            .unwrap_or_else(PoisonError::into_inner);
        drop(shared);
        if waited.timed_out() {
            let _ = lock(&self.child).kill();
        }
    }

    fn next_frame(&self, input: &mut impl io::Read) -> io::Result<Option<(u8, Vec<u8>)>> {
        lock(&self.shared.0).reading = true;
        let frame = frames::read_frame(input);
        let mut shared = lock(&self.shared.0);
        shared.reading = false;
        shared.frames += 1;
        frame
    }

    fn read_all(&self, input: &mut impl io::Read) -> io::Result<()> {
        while let Some((kind, payload)) = self.next_frame(input)? {
            let heard = match (kind, payload.split_first_chunk()) {
                (frames::JSON, _) => match self.message(&payload)? {
                    Some(message) => Heard::Message(message),
                    None => continue,
                },
                (_, Some((stream, bytes))) => Heard::Bytes(u32::from_be_bytes(*stream), bytes.to_vec()),
                (_, None) => return Err(garbled()),
            };
            let shared = lock(&self.shared.0);
            let mut shared = (self.shared.1)
                .wait_while(shared, |shared| !shared.reads_on())
                .unwrap_or_else(PoisonError::into_inner);
            shared.waiting += payload.len();
            // With the lock, so that nothing comes after the end.
            if shared.blocked.is_none() || self.heard.send((heard, payload.len())).is_err() {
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
            (Some(id), Some(_)) => {
                let mut shared = lock(&self.shared.0);
                shared.blocked.as_mut().and_then(|calls| calls.remove(&id))
            }
            _ => None,
        };
        let Some((blocked, answer)) = blocked.zip(answer) else {
            return Ok(Some(message));
        };
        let _ = blocked.send(answer);
        Ok(None)
    }
}

/// Says that the host is gone, once it is and what it said has been read.
struct Watcher {
    child: Arc<Mutex<Child>>,
    shared: Watched,
    heard: UnboundedSender<(Heard, usize)>,
}

impl Watcher {
    fn run(self, end: ChildEnd) {
        end.wait();
        let (shared, changed) = &*self.shared;
        let mut shared = lock(shared);
        shared.exited = true;
        changed.notify_all();
        while shared.read.is_none() {
            let frames = shared.frames;
            let waited = changed.wait_timeout_while(shared, OUTPUT_GRACE, |shared| shared.read.is_none());
            let waited = waited.unwrap_or_else(PoisonError::into_inner);
            shared = waited.0;
            // A reader that waits for the daemon still has something to hand on.
            if waited.1.timed_out() && shared.reading && shared.frames == frames {
                break;
            }
        }
        let how = match (shared.read.take(), lock(&self.child).wait()) {
            (Some(Err(failure)), _) => failure.to_string(),
            (_, Ok(status)) => status.to_string(),
            (_, Err(error)) => error.to_string(),
        };
        // Dropping the senders wakes who is blocked.
        shared.blocked = None;
        let _ = self.heard.send((Heard::Ended(how), 0));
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
