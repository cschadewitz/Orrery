//! A small SFTP v3 server against the local file system, so the SFTP path is tested without sshd:
//! packages/agents/test/fixtures/fake-sftp-server.ts, as a child process that is only a task.
//!
//! Besides OPEN/CLOSE/READ/WRITE/FSTAT/STAT/MKDIR it answers LSTAT, FSETSTAT (size), READLINK and
//! REALPATH, the last as OpenSSH's sftp_realpath does: links followed, a missing last name allowed.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use orrery_base::node_path::posix;
use orrery_base::{ChildParts, ChildProcess, NodeError, ProcessExit, Promise};
use orrery_sys::fs::{OpenFlags, sync};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

/// The failures to stage.
#[derive(Clone, Default)]
pub struct Knobs {
    /// Exit before answering INIT (no sftp subsystem).
    pub refuse: bool,
    /// Exit after answering this many requests (a dropped session).
    pub drop_after: Option<usize>,
    /// Stop answering (but stay up) after this many requests.
    pub hang_after: Option<usize>,
    /// Answer the request after this many with a truncated ATTRS reply.
    pub malformed_after: Option<usize>,
    /// Report every STAT and FSTAT size as this (a lying or stale size).
    pub stat_size: Option<u64>,
    /// Fail every WRITE at this offset or a later one with "No space left on device".
    pub write_fail_at: Option<u64>,
    /// Exit 255 before answering INIT, printing this (authentication or network failure).
    pub exit_early: Option<&'static str>,
    /// Answer INIT with this version.
    pub version: Option<u32>,
    /// Answer INIT with a truncated VERSION.
    pub short_version: bool,
    /// Never answer INIT.
    pub silent_init: bool,
    /// The first request of this packet type is carried out, then the session drops before its reply
    /// is sent (a reply lost after the effect).
    pub withhold_reply_to: Option<u8>,
    /// Gets "write <offset>", "close" and "write-after-close" lines.
    pub log: Rc<RefCell<Vec<String>>>,
}

const NAME: u8 = 104;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const ATTRS: u8 = 105;
const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_NO_SUCH_FILE: u32 = 2;
const FX_PERMISSION_DENIED: u32 = 3;
const FX_FAILURE: u32 = 4;

/// The server as a child process with these knobs.
pub fn start(knobs: Knobs) -> ChildProcess {
    let (stdin, input) = duplex(1 << 20);
    let (output, stdout) = duplex(1 << 20);
    let (errors, stderr) = duplex(1 << 16);
    let (exited, exit) = Promise::with_resolver();
    let server = orrery_base::spawn({
        let exit = exit.clone();
        async move {
            let code = serve(knobs, input, output, errors).await;
            exit.resolve(ProcessExit::code(code));
        }
    });
    ChildProcess::from_parts(ChildParts {
        pid: None,
        stdin: Some(Box::new(stdin)),
        stdout: Some(Box::new(stdout)),
        stderr: Some(Box::new(stderr)),
        exited,
        kill: Box::new(move |signal| {
            server.abort();
            exit.resolve(ProcessExit::signal(signal));
        }),
    })
}

struct Request {
    id: u32,
    body: Vec<u8>,
    at: usize,
}

impl Request {
    fn take(&mut self, n: usize) -> &[u8] {
        self.at += n;
        &self.body[self.at - n..self.at]
    }
    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take(4).try_into().unwrap())
    }
    fn u64(&mut self) -> u64 {
        u64::from_be_bytes(self.take(8).try_into().unwrap())
    }
    fn bytes(&mut self) -> Vec<u8> {
        let n = self.u32() as usize;
        self.take(n).to_vec()
    }
    fn text(&mut self) -> String {
        String::from_utf8(self.bytes()).unwrap()
    }
}

fn str(data: impl AsRef<[u8]>) -> Vec<u8> {
    let data = data.as_ref();
    [&(data.len() as u32).to_be_bytes(), data].concat()
}

/// A reply that is not a failure of the file system.
enum Answer {
    Status(u32, &'static str),
    Body(u8, Vec<u8>),
}

async fn serve(knobs: Knobs, mut input: DuplexStream, mut output: DuplexStream, mut errors: DuplexStream) -> i32 {
    if knobs.refuse || knobs.exit_early.is_some() {
        // A process takes longer to start than its client does to write INIT into the pipe.
        let _ = input.read_u32().await;
    }
    if knobs.refuse {
        errors
            .write_all(b"subsystem request failed on channel 0\n")
            .await
            .unwrap();
        return 1;
    }
    if let Some(why) = knobs.exit_early {
        errors.write_all(format!("{why}\n").as_bytes()).await.unwrap();
        return 255;
    }
    let mut files = Files {
        knobs: knobs.clone(),
        open: HashMap::new(),
        closed: HashSet::new(),
        next: 1,
    };
    let mut withhold = knobs.withhold_reply_to;
    let mut answered = 0;
    let is_past = |limit: Option<usize>, answered: usize| limit.is_some_and(|limit| answered >= limit);
    while let Ok(length) = input.read_u32().await {
        let mut packet = vec![0; length as usize];
        if input.read_exact(&mut packet).await.is_err() {
            break;
        }
        let kind = packet[0];
        let reply = if kind == 1 {
            if knobs.silent_init {
                continue;
            }
            let version = knobs.version.unwrap_or(3).to_be_bytes();
            let version = if knobs.short_version { &[0, 0] } else { &version[..] };
            [&[2], version].concat()
        } else {
            let mut request = Request {
                id: 0,
                body: packet,
                at: 1,
            };
            request.id = request.u32();
            let id = request.id.to_be_bytes();
            if is_past(knobs.drop_after, answered) {
                return 1;
            }
            if is_past(knobs.hang_after, answered) {
                continue;
            }
            let malformed = is_past(knobs.malformed_after, answered);
            answered += 1;
            if malformed {
                // ATTRS that promises a size and then ends: undecodable.
                [&[ATTRS], &id[..], &1u32.to_be_bytes()].concat()
            } else {
                let done = files.handle(kind, request);
                if withhold.take_if(|withheld| *withheld == kind).is_some() {
                    return 1;
                }
                let status = |code: u32, message: &str| {
                    let code = code.to_be_bytes();
                    [&[STATUS], &id[..], &code, &str(message), &str("")].concat()
                };
                match done {
                    Ok(Answer::Body(kind, body)) => [&[kind], &id[..], &body].concat(),
                    Ok(Answer::Status(code, message)) => status(code, message),
                    Err(error) => {
                        let (code, message) = match error.code {
                            "ENOENT" => (FX_NO_SUCH_FILE, "No such file".to_owned()),
                            "ENOTDIR" => (FX_NO_SUCH_FILE, error.to_string()),
                            "EACCES" => (FX_PERMISSION_DENIED, error.to_string()),
                            _ => (FX_FAILURE, error.to_string()),
                        };
                        status(code, &message)
                    }
                }
            }
        };
        if output.write_all(&str(reply)).await.is_err() {
            break;
        }
    }
    0
}

struct Files {
    knobs: Knobs,
    open: HashMap<String, sync::File>,
    closed: HashSet<String>,
    next: u32,
}

impl Files {
    fn log(&self, line: impl Into<String>) {
        self.knobs.log.borrow_mut().push(line.into());
    }

    fn handle(&mut self, kind: u8, mut request: Request) -> Result<Answer, NodeError> {
        const OK: Answer = Answer::Status(FX_OK, "");
        const BAD_HANDLE: Answer = Answer::Status(FX_FAILURE, "bad handle");
        let named = request.text();
        Ok(match kind {
            // OPEN
            3 => {
                let asked = request.u32();
                let flags = match asked {
                    _ if asked & 0x02 == 0 => OpenFlags::R,
                    _ if asked & 0x20 != 0 => OpenFlags::WX,
                    _ if asked & 0x10 != 0 => OpenFlags::W,
                    _ if asked & 0x08 != 0 => OpenFlags::A_PLUS,
                    _ => OpenFlags::R_PLUS,
                };
                let file = sync::open(&named, flags)?;
                let handle = self.next.to_string();
                self.next += 1;
                self.open.insert(handle.clone(), file);
                Answer::Body(HANDLE, str(handle))
            }
            // CLOSE
            4 => match self.open.remove(&named) {
                None => BAD_HANDLE,
                Some(file) => {
                    self.closed.insert(named);
                    self.log("close");
                    file.close()?;
                    OK
                }
            },
            // READ
            5 => {
                let (at, length) = (request.u64(), request.u32());
                let mut data = vec![0; length as usize];
                match self.open[&named].read(&mut data, Some(at))? {
                    0 => Answer::Status(FX_EOF, "EOF"),
                    read => Answer::Body(DATA, str(&data[..read])),
                }
            }
            // WRITE
            6 => {
                let (at, data) = (request.u64(), request.bytes());
                let Some(file) = self.open.get(&named) else {
                    if self.closed.contains(&named) {
                        self.log("write-after-close");
                    }
                    return Ok(BAD_HANDLE);
                };
                self.log(format!("write {at}"));
                if self.knobs.write_fail_at.is_some_and(|limit| at >= limit) {
                    return Ok(Answer::Status(FX_FAILURE, "No space left on device"));
                }
                file.write(&data, Some(at))?;
                OK
            }
            // LSTAT, FSTAT, STAT
            7 => attrs(&sync::lstat(&named)?, None),
            8 => attrs(&self.open[&named].stat()?, self.knobs.stat_size),
            17 => attrs(&sync::stat(&named)?, self.knobs.stat_size),
            // FSETSTAT
            10 => {
                if request.u32() & 1 != 0 {
                    self.open[&named].truncate(request.u64())?;
                }
                OK
            }
            // MKDIR
            14 => {
                sync::mkdir(&named)?;
                OK
            }
            // REALPATH
            16 => name(&real_path(&named)?.replace('\\', "/")),
            // READLINK
            19 => name(&sync::readlink(&named)?),
            _ => Answer::Status(8, "unsupported"),
        })
    }
}

/// OpenSSH's sftp_realpath: links followed; a missing last component is allowed.
fn real_path(path: &str) -> Result<String, NodeError> {
    match sync::realpath(path) {
        Err(error) if error.is("ENOENT") && sync::lstat(path).is_err() => Ok(posix::join(&[
            &sync::realpath(posix::dirname(path))?,
            posix::basename(path),
        ])),
        real => real,
    }
}

fn name(path: &str) -> Answer {
    let entry = [&1u32.to_be_bytes()[..], &str(path), &str(path), &0u32.to_be_bytes()];
    Answer::Body(NAME, entry.concat())
}

fn attrs(stat: &orrery_sys::fs::Stat, size: Option<u64>) -> Answer {
    let size = size.unwrap_or(stat.size).to_be_bytes();
    let flags = 5u32.to_be_bytes();
    Answer::Body(ATTRS, [&flags[..], &size, &stat.mode.to_be_bytes()].concat())
}
