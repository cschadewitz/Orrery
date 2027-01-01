//! A minimal SFTP (protocol version 3) client over a byte stream.
//!
//! `SshHost` opens it on `ssh -s <host> sftp`, so the channel inherits everything the operator
//! configured for the ACP transport (ssh config, keys, ProxyJump, BatchMode) and needs nothing
//! beyond the server's stock `sftp-server`. Only what `HostFileSystem` uses is implemented: open,
//! read, write, close, stat and mkdir.
//!
//! Requests are pipelined: every call gets an id and any number may be in flight, so a batch of
//! stats or the read window of a large file costs round trips, not processes. Replies are matched
//! by id. Incoming packets are bounded ([`MAX_PACKET`]), so a confused or hostile peer cannot make
//! us buffer without limit.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::error::Error as StdError;
use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use futures_util::future::join_all;
use orrery_base::child_process::{ChildOutput, ChildStdin};
use orrery_base::node_error::code_of;
use orrery_base::{AbortSignal, OrreryError, Promise, Resolver, spawn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

const SSH_FXP_INIT: u8 = 1;
const SSH_FXP_VERSION: u8 = 2;
const SSH_FXP_OPEN: u8 = 3;
const SSH_FXP_CLOSE: u8 = 4;
const SSH_FXP_READ: u8 = 5;
const SSH_FXP_WRITE: u8 = 6;
const SSH_FXP_LSTAT: u8 = 7;
const SSH_FXP_FSTAT: u8 = 8;
const SSH_FXP_FSETSTAT: u8 = 10;
const SSH_FXP_MKDIR: u8 = 14;
const SSH_FXP_REALPATH: u8 = 16;
const SSH_FXP_STAT: u8 = 17;
const SSH_FXP_READLINK: u8 = 19;
const SSH_FXP_STATUS: u8 = 101;
const SSH_FXP_HANDLE: u8 = 102;
const SSH_FXP_DATA: u8 = 103;
const SSH_FXP_NAME: u8 = 104;
const SSH_FXP_ATTRS: u8 = 105;

/// How many links a remote resolution follows before giving up, as the kernel's `ELOOP` does.
pub const SFTP_MAX_LINK_HOPS: u32 = 40;

pub const SSH_FX_OK: u32 = 0;
pub const SSH_FX_EOF: u32 = 1;
pub const SSH_FX_NO_SUCH_FILE: u32 = 2;
pub const SSH_FX_PERMISSION_DENIED: u32 = 3;
pub const SSH_FX_FAILURE: u32 = 4;

pub const SSH_FXF_READ: u32 = 0x01;
pub const SSH_FXF_WRITE: u32 = 0x02;
pub const SSH_FXF_CREAT: u32 = 0x08;
pub const SSH_FXF_TRUNC: u32 = 0x10;
/// With CREAT: fail if the name exists, a link included (O_EXCL).
pub const SSH_FXF_EXCL: u32 = 0x20;

const ATTR_SIZE: u32 = 0x1;
const ATTR_UIDGID: u32 = 0x2;
const ATTR_PERMISSIONS: u32 = 0x4;
const ATTR_ACMODTIME: u32 = 0x8;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// Bytes asked for per READ / sent per WRITE: the size every server must accept.
pub const CHUNK: usize = 32 * 1024;
/// Requests kept in flight while streaming one file.
pub const WINDOW: usize = 64;
/// Largest incoming packet accepted: a full CHUNK of data plus generous headroom.
pub const MAX_PACKET: usize = 256 * 1024;
/// Largest file [`read_all`] will buffer: V8's longest string, which is what bounds
/// `HostFileSystem.readFile` in the TypeScript. Enforced before reading rather than after.
pub const MAX_READ_BYTES: u64 = 0x1fff_ffe8;
/// A request with no reply after this long fails the whole session (see [`SftpClientOptions`]).
pub const REQUEST_TIMEOUT_MS: u64 = 60_000;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SftpAttrs {
    pub size: Option<u64>,
    pub permissions: Option<u32>,
}

impl SftpAttrs {
    fn is(self, kind: u32) -> bool {
        self.permissions.is_some_and(|mode| mode & S_IFMT == kind)
    }

    pub fn is_directory(self) -> bool {
        self.is(S_IFDIR)
    }

    /// An ordinary file: not a directory, link, FIFO or device. Unknown when the server sends no mode.
    pub fn is_regular_file(self) -> bool {
        self.is(S_IFREG)
    }

    /// A symbolic link (from LSTAT).
    pub fn is_symlink(self) -> bool {
        self.is(S_IFLNK)
    }
}

/// `SftpStatusError` and `SftpConnectionError` with their subclasses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SftpError {
    /// The server answered with a non-OK status.
    Status { status: u32, message: String },
    /// A read past its byte limit (`SftpReadLimitError`), by the size the server reported or by what it
    /// went on to send. `size` is the reported one, when that is what was over.
    ReadLimit { message: String, size: Option<u64> },
    /// The caller stopped a read: no further piece is asked for.
    Aborted,
    /// The channel went away (process exit, stream error, malformed packet) with requests outstanding.
    Lost(String),
    /// The owner closed the session on purpose: calls on it are cancelled, never retried.
    Closed,
    /// The remote positively refused the SFTP subsystem (OpenSSH's "subsystem request failed"): the
    /// one failure that sends calls to the per-command path.
    Unavailable(String),
}

impl SftpError {
    pub fn status(status: u32, message: impl Into<String>) -> Self {
        let message = message.into();
        SftpError::Status {
            status,
            message: if message.is_empty() {
                format!("sftp status {status}")
            } else {
                message
            },
        }
    }

    fn malformed() -> Self {
        SftpError::Lost("malformed sftp packet".to_owned())
    }

    /// `instanceof SftpConnectionError`: not an answer from the server.
    pub fn is_connection(&self) -> bool {
        matches!(self, SftpError::Lost(_) | SftpError::Closed | SftpError::Unavailable(_))
    }

    /// The server's own "no such file".
    pub fn is_missing(&self) -> bool {
        matches!(self, SftpError::Status { status, .. } if *status == SSH_FX_NO_SUCH_FILE)
    }
}

impl fmt::Display for SftpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SftpError::Status { message, .. }
            | SftpError::ReadLimit { message, .. }
            | SftpError::Lost(message)
            | SftpError::Unavailable(message) => message,
            SftpError::Aborted => "the read was stopped",
            SftpError::Closed => "sftp session closed",
        })
    }
}

impl StdError for SftpError {}

impl From<SftpError> for OrreryError {
    fn from(error: SftpError) -> Self {
        OrreryError::foreign(error)
    }
}

type Result<T> = std::result::Result<T, SftpError>;

/// The SFTP version this client speaks; servers answer INIT with theirs, and OpenSSH's is 3.
pub const SFTP_VERSION: u32 = 3;

#[derive(Clone, Debug)]
enum Reply {
    Status { status: u32, message: String },
    Handle(Bytes),
    Data(Bytes),
    Attrs(SftpAttrs),
    Name(Vec<String>),
}

impl Reply {
    fn packet_type(&self) -> u8 {
        match self {
            Reply::Status { .. } => SSH_FXP_STATUS,
            Reply::Handle(_) => SSH_FXP_HANDLE,
            Reply::Data(_) => SSH_FXP_DATA,
            Reply::Attrs(_) => SSH_FXP_ATTRS,
            Reply::Name(_) => SSH_FXP_NAME,
        }
    }

    fn unexpected(self) -> SftpError {
        match self {
            Reply::Status { status, message } => SftpError::status(status, message),
            other => SftpError::status(
                SSH_FX_FAILURE,
                format!("unexpected sftp reply type {}", other.packet_type()),
            ),
        }
    }

    fn expect_ok(self) -> Result<()> {
        match self {
            Reply::Status { status: SSH_FX_OK, .. } => Ok(()),
            other => Err(other.unexpected()),
        }
    }

    fn expect_handle(self) -> Result<Bytes> {
        match self {
            Reply::Handle(handle) => Ok(handle),
            other => Err(other.unexpected()),
        }
    }

    fn expect_attrs(self) -> Result<SftpAttrs> {
        match self {
            Reply::Attrs(attrs) => Ok(attrs),
            other => Err(other.unexpected()),
        }
    }

    fn expect_one_name(self) -> Result<String> {
        match self {
            Reply::Name(names) => match <[String; 1]>::try_from(names) {
                Ok([name]) => Ok(name),
                Err(names) => Err(SftpError::Lost(format!("sftp NAME reply with {} names", names.len()))),
            },
            other => Err(other.unexpected()),
        }
    }
}

struct Pending {
    reply: Resolver<Result<Reply>>,
    deadline: AbortHandle,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SftpClientOptions {
    /// Deadline for every request after the handshake. One that passes fails the session, which
    /// settles every waiter with a connection error; a server that stops answering cannot leave
    /// an operation (and so the session) busy for ever. Default [`REQUEST_TIMEOUT_MS`].
    pub request_timeout_ms: Option<u64>,
}

/// A packet being written, its length still to come.
struct Writer(Vec<u8>);

impl Writer {
    fn new(kind: u8) -> Self {
        Writer(vec![0, 0, 0, 0, kind])
    }

    fn u32(mut self, n: u32) -> Self {
        self.0.extend_from_slice(&n.to_be_bytes());
        self
    }

    fn u64(mut self, n: u64) -> Self {
        self.0.extend_from_slice(&n.to_be_bytes());
        self
    }

    fn bytes(self, data: &[u8]) -> Self {
        // Every string here is a path, a handle or a chunk: far below 4 GiB.
        let mut out = self.u32(data.len() as u32);
        out.0.extend_from_slice(data);
        out
    }

    fn packet(mut self) -> Vec<u8> {
        let length = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&length.to_be_bytes());
        self.0
    }
}

struct Reader(Bytes);

impl Reader {
    fn need(&self, n: usize) -> Result<()> {
        if self.0.remaining() < n {
            return Err(SftpError::malformed());
        }
        Ok(())
    }

    fn byte(&mut self) -> Result<u8> {
        self.need(1)?;
        Ok(self.0.get_u8())
    }

    fn u32(&mut self) -> Result<u32> {
        self.need(4)?;
        Ok(self.0.get_u32())
    }

    fn u64(&mut self) -> Result<u64> {
        self.need(8)?;
        Ok(self.0.get_u64())
    }

    fn bytes(&mut self) -> Result<Bytes> {
        let n = self.u32()? as usize;
        self.need(n)?;
        Ok(self.0.split_to(n))
    }

    fn str(&mut self) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.bytes()?).into_owned())
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        self.need(n)?;
        self.0.advance(n);
        Ok(())
    }

    fn attrs(&mut self) -> Result<SftpAttrs> {
        let flags = self.u32()?;
        let mut attrs = SftpAttrs::default();
        if flags & ATTR_SIZE != 0 {
            attrs.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            self.skip(8)?;
        }
        if flags & ATTR_PERMISSIONS != 0 {
            attrs.permissions = Some(self.u32()?);
        }
        if flags & ATTR_ACMODTIME != 0 {
            self.skip(8)?;
        }
        if flags & ATTR_EXTENDED != 0 {
            let n = u64::from(self.u32()?);
            for _ in 0..2 * n {
                self.bytes()?;
            }
        }
        Ok(attrs)
    }
}

struct State {
    buf: BytesMut,
    next_id: u32,
    pending: HashMap<u32, Pending>,
    version: Option<Resolver<Result<u32>>>,
    failure: Option<SftpError>,
}

struct Inner {
    state: RefCell<State>,
    output: mpsc::UnboundedSender<Vec<u8>>,
    closed: Resolver<SftpError>,
    input_ended: Resolver<()>,
    request_timeout_ms: u64,
}

/// One SFTP session over `input` (server -> us) and `output` (us -> server). The owner supplies
/// the streams and decides what to do when `closed` settles.
#[derive(Clone)]
pub struct SftpClient(Rc<Inner>);

impl SftpClient {
    /// The owner reports the end of the channel through [`fail`](Self::fail), with whatever
    /// diagnostics it has (an ssh process's stderr, say).
    pub fn new(mut input: ChildOutput, mut output: ChildStdin, options: SftpClientOptions) -> Self {
        let (packets, mut queued) = mpsc::unbounded_channel::<Vec<u8>>();
        let (closed, closed_by) = Promise::with_resolver();
        let (_, input_ended) = Promise::with_resolver();
        let client = SftpClient(Rc::new(Inner {
            state: RefCell::new(State {
                buf: BytesMut::new(),
                next_id: 1,
                pending: HashMap::new(),
                version: None,
                failure: None,
            }),
            output: packets,
            closed: closed_by,
            input_ended,
            request_timeout_ms: options.request_timeout_ms.unwrap_or(REQUEST_TIMEOUT_MS),
        }));
        spawn({
            let client = client.clone();
            async move {
                let mut chunk = vec![0; 64 * 1024];
                loop {
                    match input.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => client.on_data(&chunk[..n]),
                        Err(error) => {
                            client.fail(channel_error("read", &error));
                            break;
                        }
                    }
                }
                client.0.input_ended.resolve(());
            }
        });
        // Until the session ends: what is still queued then is of no use, and dropping the stream
        // is how the server is told.
        spawn({
            let client = client.clone();
            async move {
                let mut closed = closed;
                loop {
                    let packet = tokio::select! {
                        biased;
                        _ = &mut closed => break,
                        packet = queued.recv() => match packet {
                            Some(packet) => packet,
                            None => break,
                        },
                    };
                    let written = tokio::select! {
                        biased;
                        _ = &mut closed => break,
                        written = output.write_all(&packet) => written,
                    };
                    if let Err(error) = written {
                        client.fail(channel_error("write", &error));
                    }
                }
            }
        });
        client
    }

    /// Settles once the session can no longer be used.
    pub fn closed(&self) -> Promise<SftpError> {
        self.0.closed.promise()
    }

    /// Settles once the server's output has ended and was all handled.
    pub fn input_ended(&self) -> Promise<()> {
        self.0.input_ended.promise()
    }

    pub fn is_closed(&self) -> bool {
        self.0.state.borrow().failure.is_some()
    }

    /// Send INIT and wait for VERSION. A connection error if the channel dies first.
    pub fn init(&self) -> impl Future<Output = Result<u32>> + use<> {
        let mut state = self.0.state.borrow_mut();
        let version = match &state.failure {
            Some(failure) => Promise::resolved(Err(failure.clone())),
            None => {
                let (version, resolver) = Promise::with_resolver();
                state.version = Some(resolver);
                version
            }
        };
        drop(state);
        self.send(Writer::new(SSH_FXP_INIT).u32(SFTP_VERSION));
        version
    }

    /// Fail every outstanding request and refuse new ones. Idempotent.
    pub fn fail(&self, error: SftpError) {
        let (version, pending) = {
            let mut state = self.0.state.borrow_mut();
            if state.failure.is_some() {
                return;
            }
            state.failure = Some(error.clone());
            (state.version.take(), std::mem::take(&mut state.pending))
        };
        if let Some(version) = version {
            version.resolve(Err(error.clone()));
        }
        for (_, request) in pending {
            request.deadline.abort();
            request.reply.resolve(Err(error.clone()));
        }
        self.0.closed.resolve(error);
    }

    // Each of these sends its request when it is called, not when its answer is first awaited: the
    // order of the calls is the order on the wire, and a caller that does not care for the answer
    // still sends it.

    pub fn open(&self, path: &str, flags: u32) -> impl Future<Output = Result<Bytes>> + use<> {
        let reply = self.request(SSH_FXP_OPEN, |w| w.bytes(path.as_bytes()).u32(flags).u32(0));
        async move { reply.await?.expect_handle() }
    }

    pub fn close(&self, handle: &Bytes) -> impl Future<Output = Result<()>> + use<> {
        let reply = self.request(SSH_FXP_CLOSE, |w| w.bytes(handle));
        async move { reply.await?.expect_ok() }
    }

    /// Data at `offset`, or `None` at end of file.
    pub fn read(
        &self,
        handle: &Bytes,
        offset: u64,
        length: usize,
    ) -> impl Future<Output = Result<Option<Bytes>>> + use<> {
        let reply = self.request(SSH_FXP_READ, |w| w.bytes(handle).u64(offset).u32(length as u32));
        let client = self.clone();
        async move {
            match reply.await? {
                Reply::Data(data) if data.len() <= length => Ok(Some(data)),
                Reply::Data(data) => {
                    // More than was asked for: the stream can no longer be trusted.
                    let error = SftpError::Lost(format!(
                        "sftp server returned {} bytes for a {length}-byte read",
                        data.len()
                    ));
                    client.fail(error.clone());
                    Err(error)
                }
                Reply::Status { status: SSH_FX_EOF, .. } => Ok(None),
                other => Err(other.unexpected()),
            }
        }
    }

    pub fn write(&self, handle: &Bytes, offset: u64, data: &[u8]) -> impl Future<Output = Result<()>> + use<> {
        let reply = self.request(SSH_FXP_WRITE, |w| w.bytes(handle).u64(offset).bytes(data));
        async move { reply.await?.expect_ok() }
    }

    pub fn stat(&self, path: &str) -> impl Future<Output = Result<SftpAttrs>> + use<> {
        let reply = self.request(SSH_FXP_STAT, |w| w.bytes(path.as_bytes()));
        async move { reply.await?.expect_attrs() }
    }

    /// Set the size of the open file `handle` (`ftruncate`).
    pub fn truncate_handle(&self, handle: &Bytes, size: u64) -> impl Future<Output = Result<()>> + use<> {
        let reply = self.request(SSH_FXP_FSETSTAT, |w| w.bytes(handle).u32(ATTR_SIZE).u64(size));
        async move { reply.await?.expect_ok() }
    }

    /// The attributes of `path` itself: a link is not followed.
    pub fn lstat(&self, path: &str) -> impl Future<Output = Result<SftpAttrs>> + use<> {
        let reply = self.request(SSH_FXP_LSTAT, |w| w.bytes(path.as_bytes()));
        async move { reply.await?.expect_attrs() }
    }

    /// The server's canonical, absolute form of `path`, links followed.
    pub fn realpath(&self, path: &str) -> impl Future<Output = Result<String>> + use<> {
        let reply = self.request(SSH_FXP_REALPATH, |w| w.bytes(path.as_bytes()));
        async move { reply.await?.expect_one_name() }
    }

    /// Where the link at `path` points, as stored.
    pub fn readlink(&self, path: &str) -> impl Future<Output = Result<String>> + use<> {
        let reply = self.request(SSH_FXP_READLINK, |w| w.bytes(path.as_bytes()));
        async move { reply.await?.expect_one_name() }
    }

    pub fn fstat(&self, handle: &Bytes) -> impl Future<Output = Result<SftpAttrs>> + use<> {
        let reply = self.request(SSH_FXP_FSTAT, |w| w.bytes(handle));
        async move { reply.await?.expect_attrs() }
    }

    pub fn mkdir(&self, path: &str) -> impl Future<Output = Result<()>> + use<> {
        let reply = self.request(SSH_FXP_MKDIR, |w| w.bytes(path.as_bytes()).u32(0));
        async move { reply.await?.expect_ok() }
    }

    /// CLOSE without waiting: `close(handle).catch(() => {})`. Its deadline still counts.
    pub fn close_later(&self, handle: &Bytes) {
        spawn(self.close(handle));
    }

    fn request(&self, kind: u8, body: impl FnOnce(Writer) -> Writer) -> Promise<Result<Reply>> {
        let id = {
            let mut state = self.0.state.borrow_mut();
            if let Some(failure) = &state.failure {
                return Promise::resolved(Err(failure.clone()));
            }
            let id = state.next_id;
            state.next_id = state.next_id.checked_add(1).unwrap_or(1);
            id
        };
        let deadline = spawn({
            let client = self.clone();
            async move {
                let ms = client.0.request_timeout_ms;
                tokio::time::sleep(Duration::from_millis(ms)).await;
                client.fail(SftpError::Lost(format!("sftp request timed out after {ms} ms")));
            }
        })
        .abort_handle();
        let (answer, reply) = Promise::with_resolver();
        self.0
            .state
            .borrow_mut()
            .pending
            .insert(id, Pending { reply, deadline });
        self.send(body(Writer::new(kind).u32(id)));
        answer
    }

    fn send(&self, packet: Writer) {
        // The writer stops only once the session has failed, and then everyone was told.
        let _ = self.0.output.send(packet.packet());
    }

    fn on_data(&self, chunk: &[u8]) {
        if self.is_closed() {
            return;
        }
        self.0.state.borrow_mut().buf.extend_from_slice(chunk);
        loop {
            let packet = {
                let buf = &mut self.0.state.borrow_mut().buf;
                let Some(head) = buf.first_chunk::<4>() else { return };
                let length = u32::from_be_bytes(*head) as usize;
                if length == 0 || length > MAX_PACKET {
                    Err(SftpError::Lost(format!(
                        "sftp packet of {length} bytes exceeds the {MAX_PACKET}-byte bound"
                    )))
                } else if buf.len() < 4 + length {
                    return;
                } else {
                    buf.advance(4);
                    Ok(buf.split_to(length).freeze())
                }
            };
            if let Err(error) = packet.and_then(|packet| self.dispatch(packet)) {
                self.fail(error);
                return;
            }
        }
    }

    fn dispatch(&self, packet: Bytes) -> Result<()> {
        let mut r = Reader(packet);
        let kind = r.byte()?;
        if kind == SSH_FXP_VERSION {
            // Validate before settling: an error here fails the session, and `fail` can only
            // reject the handshake waiter while it is still registered.
            if self.0.state.borrow().version.is_none() {
                return Err(SftpError::Lost("unexpected sftp VERSION packet".to_owned()));
            }
            let version = r.u32()?;
            if version < SFTP_VERSION {
                return Err(SftpError::Lost(format!(
                    "sftp server speaks version {version}; {SFTP_VERSION} is required"
                )));
            }
            let waiter = self.0.state.borrow_mut().version.take();
            if let Some(waiter) = waiter {
                waiter.resolve(Ok(version));
            }
            return Ok(());
        }
        let id = r.u32()?;
        if !self.0.state.borrow().pending.contains_key(&id) {
            return Err(SftpError::Lost(format!("sftp reply for unknown request {id}")));
        }
        // Decode while the request is still registered: a malformed reply is an error here,
        // `on_data` fails the session, and that settles this waiter too.
        let reply = decode(kind, &mut r)?;
        let request = self.0.state.borrow_mut().pending.remove(&id);
        if let Some(request) = request {
            request.deadline.abort();
            request.reply.resolve(Ok(reply));
        }
        Ok(())
    }
}

fn channel_error(call: &str, error: &std::io::Error) -> SftpError {
    SftpError::Lost(format!("sftp channel error: {call} {}", code_of(error)))
}

fn decode(kind: u8, r: &mut Reader) -> Result<Reply> {
    match kind {
        SSH_FXP_STATUS => {
            let status = r.u32()?;
            // Version 3 servers send a message and language tag; very old ones may omit them.
            let message = if r.0.remaining() >= 4 { r.str()? } else { String::new() };
            Ok(Reply::Status { status, message })
        }
        SSH_FXP_HANDLE => Ok(Reply::Handle(r.bytes()?)),
        SSH_FXP_DATA => Ok(Reply::Data(r.bytes()?)),
        SSH_FXP_ATTRS => Ok(Reply::Attrs(r.attrs()?)),
        SSH_FXP_NAME => {
            let count = r.u32()?;
            if count > 1024 {
                return Err(SftpError::Lost(format!("sftp NAME reply with {count} names")));
            }
            let mut names = Vec::new();
            for _ in 0..count {
                names.push(r.str()?);
                r.bytes()?; // longname
                r.attrs()?;
            }
            Ok(Reply::Name(names))
        }
        other => Err(SftpError::Lost(format!("unexpected sftp packet type {other}"))),
    }
}

/// Run `lanes` workers until they all stop, then report the failure that matters. The first
/// failure stops every lane from starting new work, and nothing returns until every request
/// already sent has settled, so a caller's `close` never races a read or write still in flight on
/// the handle. A lost session wins over a status error: it is the one the caller may retry.
async fn run_lanes<F: Future<Output = Result<()>>>(
    lanes: usize,
    failed: &Cell<bool>,
    work: impl Fn() -> F,
) -> Result<()> {
    let results = join_all((0..lanes).map(|_| {
        let lane = work();
        async move {
            let result = lane.await;
            if result.is_err() {
                failed.set(true);
            }
            result
        }
    }))
    .await;
    let mut errors: Vec<SftpError> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        return Ok(());
    }
    let first = errors.iter().position(SftpError::is_connection).unwrap_or(0);
    Err(errors.swap_remove(first))
}

/// Read a whole file: open and stat together, then [`WINDOW`] lanes each claim the next
/// [`CHUNK`]-sized slice and read it to the end (a short read asks for the rest). Slices are
/// claimed lazily, so nothing is allocated from the stat size; it only says how far lanes may read
/// ahead. Past it, one lane at a time probes for growth. The size and every byte received count
/// against `max_bytes`. The handle is closed (not awaited) once every read has settled.
pub async fn read_all(c: &SftpClient, path: &str, max_bytes: Option<u64>) -> Result<Vec<u8>> {
    let open = c.open(path, SSH_FXF_READ);
    let stat = c.stat(path);
    let (handle, attrs) = tokio::join!(open, stat);
    let handle = handle?;
    let content = read_opened(c, &handle, attrs.unwrap_or_default(), max_bytes, None).await;
    c.close_later(&handle);
    content
}

/// Every byte of a file, or an error (#2535). Where [`read_all`] takes whatever the server sends up
/// to end of file, this holds the result to the size the server reports for the open file, so a
/// file cut or grown while it was read is never taken for the whole one.
pub async fn read_exact(c: &SftpClient, path: &str, max_bytes: u64, signal: Option<&AbortSignal>) -> Result<Vec<u8>> {
    let handle = c.open(path, SSH_FXF_READ).await?;
    let content = read_exactly(c, &handle, max_bytes, signal).await;
    c.close_later(&handle);
    content
}

async fn read_exactly(c: &SftpClient, handle: &Bytes, max_bytes: u64, signal: Option<&AbortSignal>) -> Result<Vec<u8>> {
    let attrs = c.fstat(handle).await?;
    let failed = |message: String| SftpError::status(SSH_FX_FAILURE, message);
    let Some(size) = attrs.size else {
        return Err(failed("the server did not report the file's size".to_owned()));
    };
    let bytes = read_opened(c, handle, attrs, Some(max_bytes), signal).await?;
    let got = bytes.len();
    if got as u64 == size {
        Ok(bytes)
    } else {
        Err(failed(format!("got {got} of the {size} bytes the host reported")))
    }
}

/// Read all of an open `handle`, `attrs.size` as the hint, never buffering more than `max_bytes`.
/// The caller closes the handle. After `signal` aborts no further piece is asked for.
pub async fn read_opened(
    c: &SftpClient,
    handle: &Bytes,
    attrs: SftpAttrs,
    max_bytes: Option<u64>,
    signal: Option<&AbortSignal>,
) -> Result<Vec<u8>> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    const CHUNK_BYTES: u64 = CHUNK as u64;
    let max_bytes = max_bytes.unwrap_or(MAX_READ_BYTES);
    let hint = attrs.size.filter(|size| *size <= MAX_SAFE_INTEGER).unwrap_or(0);
    if hint > max_bytes {
        return Err(SftpError::ReadLimit {
            message: format!("file is {hint} bytes, over the {max_bytes}-byte read limit"),
            size: Some(hint),
        });
    }
    let slices: RefCell<Vec<Vec<Bytes>>> = RefCell::default();
    let eof_at = Cell::new(u64::MAX);
    let next_slice = Cell::new(0_u64);
    let probing = Cell::new(false);
    let received = Cell::new(0_u64);
    let failed = Cell::new(false);
    let lanes = (hint.div_ceil(CHUNK_BYTES) + 1).min(WINDOW as u64) as usize;
    run_lanes(lanes, &failed, async || {
        while !failed.get() {
            let k = next_slice.get();
            let start = k * CHUNK_BYTES;
            if start >= eof_at.get() {
                return Ok(());
            }
            let beyond = start >= hint;
            if beyond && probing.get() {
                return Ok(()); // another lane is already looking past the stat size
            }
            next_slice.set(k + 1);
            if beyond {
                probing.set(true);
            }
            let mut parts = Vec::new();
            let mut got = 0;
            while got < CHUNK && start + (got as u64) < eof_at.get() && !failed.get() {
                if signal.is_some_and(AbortSignal::aborted) {
                    return Err(SftpError::Aborted);
                }
                let at = start + got as u64;
                match c.read(handle, at, CHUNK - got).await? {
                    Some(data) if !data.is_empty() => {
                        received.set(received.get() + data.len() as u64);
                        if received.get() > max_bytes {
                            return Err(SftpError::ReadLimit {
                                message: format!("file is over the {max_bytes}-byte read limit"),
                                size: None,
                            });
                        }
                        got += data.len();
                        parts.push(data);
                    }
                    _ => {
                        eof_at.set(eof_at.get().min(at));
                        break;
                    }
                }
            }
            let mut slices = slices.borrow_mut();
            let k = k as usize;
            if slices.len() <= k {
                slices.resize(k + 1, Vec::new());
            }
            slices[k] = parts;
            drop(slices);
            if beyond {
                probing.set(false);
            }
        }
        Ok(())
    })
    .await?;
    let eof_at = eof_at.get();
    let mut out = Vec::with_capacity(received.get().min(eof_at) as usize);
    for part in slices.into_inner().into_iter().flatten() {
        let left = eof_at - out.len() as u64;
        let take = usize::try_from(left).map_or(part.len(), |left| left.min(part.len()));
        out.extend_from_slice(&part[..take]);
    }
    if eof_at != u64::MAX && (out.len() as u64) < eof_at {
        return Err(SftpError::status(
            SSH_FX_FAILURE,
            format!("sftp read left a gap at offset {}", out.len()),
        ));
    }
    Ok(out)
}

/// Write `data` to an open handle with up to [`WINDOW`] writes of [`CHUNK`] bytes in flight. On the
/// first failure no further chunk is sent, and the call returns only after every write already sent
/// has settled, so the caller can close the handle safely. Which earlier chunks landed is then
/// unknown; callers recover by rewriting the whole file (`SSH_FXF_TRUNC`), never by resuming.
pub async fn write_all(c: &SftpClient, handle: &Bytes, data: &[u8]) -> Result<()> {
    let next = Cell::new(0);
    let failed = Cell::new(false);
    run_lanes(WINDOW.min(data.len().div_ceil(CHUNK)), &failed, async || {
        while !failed.get() && next.get() < data.len() {
            let at = next.get();
            let end = data.len().min(at + CHUNK);
            next.set(at + CHUNK);
            c.write(handle, at as u64, &data[at..end]).await?;
        }
        Ok(())
    })
    .await
}
