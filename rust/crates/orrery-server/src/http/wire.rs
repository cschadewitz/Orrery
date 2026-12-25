//! A connection's bytes on their way to hyper.
//!
//! hyper serves some requests that Node's parser refuses, because their length or their lines can be
//! read in two ways. Those are refused here, before hyper sees them, and hyper writes the refusal, so
//! that it comes after the answers to earlier requests. For that, heads and bodies are told apart, and
//! hyper never gets bytes from beyond the end of the head or body that it is reading.
//!
//! The other way round, Node takes some targets that hyper refuses. A request line is read here alone:
//! hyper gets one with the same method and nothing to refuse in it.
//!
//! It also has what hyper does not pass on: the request target as it was sent, and that the caller has
//! gone while its request is being answered.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::{Buf, BytesMut};
use http::StatusCode;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

use super::{MAX_HEAD_BYTES, MAX_HEADER_BYTES, MAX_HEADERS, Stream, says};

/// Node's `server.headersTimeout`.
const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a connection may be idle after an answer: Node's `server.keepAliveTimeout`, which the answer
/// announces, and its `keepAliveTimeoutBuffer` for a request that is on its way when that has passed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 + 1);
/// How much a caller may send ahead while its request is answered. Beyond it the end is not seen.
const MAX_READ_AHEAD: usize = 64 * 1024;
/// How long, and for how many bytes, a caller is listened to that is still sending what nobody will
/// read. Closing at once would reset the connection, and it could lose the answer that says why.
const LINGER_TIME: Duration = Duration::from_secs(10);
const LINGER_BYTES: usize = 16 * 1024 * 1024;

const CONNECT: &[u8] = b"CONNECT";
/// `http.METHODS`.
const METHODS: [&[u8]; 35] = [
    b"ACL",
    b"BIND",
    b"CHECKOUT",
    CONNECT,
    b"COPY",
    b"DELETE",
    b"GET",
    b"HEAD",
    b"LINK",
    b"LOCK",
    b"M-SEARCH",
    b"MERGE",
    b"MKACTIVITY",
    b"MKCALENDAR",
    b"MKCOL",
    b"MOVE",
    b"NOTIFY",
    b"OPTIONS",
    b"PATCH",
    b"POST",
    b"PROPFIND",
    b"PROPPATCH",
    b"PURGE",
    b"PUT",
    b"QUERY",
    b"REBIND",
    b"REPORT",
    b"SEARCH",
    b"SOURCE",
    b"SUBSCRIBE",
    b"TRACE",
    b"UNBIND",
    b"UNLINK",
    b"UNLOCK",
    b"UNSUBSCRIBE",
];

/// What hyper reads in the place of a head that is refused.
const REFUSED: &[u8] = b"GET / HTTP/1.1\r\n\r\n";

/// What a head says that hyper does not.
pub(super) struct Head {
    /// The request target as it was sent: `req.url`.
    pub target: String,
    /// It is of HTTP/1.1, and else of HTTP/1.0.
    pub is_http_11: bool,
    /// When its first byte was read.
    pub begun: Instant,
    /// The request is answered with this status and the connection closed: Node's `clientError`.
    pub refused: Option<StatusCode>,
}

/// One connection. hyper reads and writes it, and the request being answered watches it, both in the
/// connection's own task.
#[derive(Clone)]
pub(super) struct Wire(Arc<Mutex<State>>);

struct State {
    stream: Box<dyn Stream>,
    /// What has been read and hyper does not have yet.
    buffer: BytesMut,
    /// How many bytes of `buffer` hyper may have now.
    cleared: usize,
    /// What comes after those.
    next: Next,
    /// Nothing more is read: the peer has ended its side, or was idle for too long.
    ended: bool,
    /// The head that hyper read last, until its request is taken up.
    head: Option<Head>,
    /// Set once this connection has had a request.
    used: bool,
    /// How long hyper has been waiting for a head.
    waiting: Option<Pin<Box<Sleep>>>,
    lingering: Option<Lingering>,
}

enum Next {
    Head(Scan),
    /// The rest of a body with a length.
    Length(u64),
    Chunks(Chunks),
    /// Another protocol's bytes.
    Upgraded,
    /// Bytes after a refused request. Nobody looks at them.
    Refused,
}

struct Lingering {
    until: Pin<Box<Sleep>>,
    left: usize,
}

impl Wire {
    pub fn new(stream: Box<dyn Stream>) -> Self {
        Wire(Arc::new(Mutex::new(State {
            stream,
            buffer: BytesMut::new(),
            cleared: 0,
            next: Next::Head(Scan::default()),
            ended: false,
            head: None,
            used: false,
            waiting: None,
            lingering: None,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The head of the request that hyper has just read.
    pub fn take_head(&self) -> Option<Head> {
        self.state().head.take()
    }

    /// The connection has another protocol from here on.
    pub fn upgraded(&self) {
        self.state().next = Next::Upgraded;
    }

    /// Ready once the caller has ended its side of the connection, or with the error that ended both.
    /// Ask only while its request is answered.
    pub fn poll_gone(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let state = &mut *self.state();
        loop {
            if state.ended {
                return Poll::Ready(Ok(()));
            }
            // hyper still reads the body, in this same task, and sees for itself where that ends.
            let in_body = matches!(state.next, Next::Length(_) | Next::Chunks(_));
            if in_body || state.cleared > 0 || state.buffer.len() >= MAX_READ_AHEAD {
                return Poll::Pending;
            }
            ready!(state.poll_fill(cx))?;
        }
    }
}

impl State {
    fn poll_read(&mut self, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        loop {
            if self.cleared == 0 {
                self.clear()?;
            }
            if self.cleared > 0 {
                let given = self.cleared.min(out.remaining());
                out.put_slice(&self.buffer[..given]);
                self.buffer.advance(given);
                self.cleared -= given;
                return Poll::Ready(Ok(()));
            }
            if self.ended || matches!(self.next, Next::Refused) {
                return Poll::Ready(Ok(()));
            }
            if let Next::Upgraded = self.next {
                return Pin::new(&mut self.stream).poll_read(cx, out);
            }
            match self.poll_fill(cx) {
                Poll::Ready(read) => read?,
                Poll::Pending => ready!(self.poll_overdue(cx)),
            }
        }
    }

    /// Read what the peer has sent into the buffer.
    fn poll_fill(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut bytes = [std::mem::MaybeUninit::uninit(); 8 * 1024];
        let mut read = ReadBuf::uninit(&mut bytes);
        let result = ready!(Pin::new(&mut self.stream).poll_read(cx, &mut read));
        // A stream says only once that it has failed, and hyper may be the one that it told.
        self.ended = result.is_err() || read.filled().is_empty();
        self.buffer.extend_from_slice(read.filled());
        Poll::Ready(result)
    }

    /// Ready once the head that hyper waits for is overdue, and that has been dealt with.
    fn poll_overdue(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Next::Head(scan) = &self.next else {
            return Poll::Pending;
        };
        let idle = self.used && scan.begun.is_none();
        let limit = if idle { IDLE_TIMEOUT } else { HEADERS_TIMEOUT };
        let waiting = self.waiting.get_or_insert_with(|| Box::pin(sleep(limit)));
        ready!(waiting.as_mut().poll(cx));
        if idle {
            self.ended = true;
        } else {
            self.refuse(StatusCode::REQUEST_TIMEOUT);
        }
        Poll::Ready(())
    }

    /// Look at what is in the buffer, and clear it for hyper up to the end of the head or body there.
    fn clear(&mut self) -> io::Result<()> {
        match &mut self.next {
            Next::Head(_) => self.clear_head(),
            Next::Length(left) => {
                self.cleared = usize::try_from(*left).unwrap_or(usize::MAX).min(self.buffer.len());
                *left -= self.cleared as u64;
                if *left == 0 {
                    self.next = Next::Head(Scan::default());
                }
            }
            Next::Chunks(chunks) => match chunks.read(&self.buffer) {
                Ok((read, ended)) => {
                    self.cleared = read;
                    if ended {
                        self.next = Next::Head(Scan::default());
                    }
                }
                Err(Malformed) => {
                    self.next = Next::Refused;
                    return Err(io::ErrorKind::InvalidData.into());
                }
            },
            Next::Upgraded => self.cleared = self.buffer.len(),
            Next::Refused => {}
        }
        Ok(())
    }

    fn clear_head(&mut self) {
        let Next::Head(scan) = &mut self.next else { return };
        if scan.begun.is_none() {
            // Empty lines before a request mean nothing.
            let first = self.buffer.iter().position(|byte| !matches!(byte, b'\r' | b'\n'));
            self.buffer.advance(first.unwrap_or(self.buffer.len()));
            if self.buffer.is_empty() {
                return;
            }
            // The time for a head counts from its first byte.
            self.waiting = None;
        }
        let begun = *scan.begun.get_or_insert_with(Instant::now);
        match scan.read(&self.buffer) {
            Ok(Some(HeadEnd { request, .. })) if request.method == CONNECT => {
                // Nobody listens to Node's `connect` event, and then it hangs up.
                self.buffer.clear();
                self.next = Next::Refused;
                self.ended = true;
            }
            Ok(Some(HeadEnd { at, request, body })) => {
                self.cleared = at - simplify(&mut self.buffer, &request);
                self.head = Some(Head {
                    target: request.target,
                    is_http_11: request.is_http_11,
                    begun,
                    refused: None,
                });
                self.next = body;
                self.used = true;
                self.waiting = None;
            }
            Ok(None) if self.ended => self.refuse(StatusCode::BAD_REQUEST),
            Ok(None) => {}
            Err(status) => self.refuse(status),
        }
    }

    /// Give hyper a request that is answered with `status`, and nothing after it.
    fn refuse(&mut self, status: StatusCode) {
        self.head = Some(Head {
            target: String::new(),
            is_http_11: true,
            begun: Instant::now(),
            refused: Some(status),
        });
        self.next = Next::Refused;
        self.buffer.clear();
        self.buffer.extend_from_slice(REFUSED);
        self.cleared = REFUSED.len();
    }

    /// End this side of the connection. The other side is read for a while when more of it may come.
    fn poll_shutdown(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.lingering.is_none() {
            ready!(Pin::new(&mut self.stream).poll_shutdown(cx))?;
            let all_read = match self.next {
                Next::Head(_) => self.buffer.is_empty(),
                Next::Upgraded => true,
                Next::Length(_) | Next::Chunks(_) | Next::Refused => false,
            };
            if all_read || self.ended {
                return Poll::Ready(Ok(()));
            }
        }
        let lingering = self.lingering.get_or_insert_with(|| Lingering {
            until: Box::pin(sleep(LINGER_TIME)),
            left: LINGER_BYTES,
        });
        if lingering.until.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        while !self.ended {
            self.buffer.clear();
            ready!(self.poll_fill(cx))?;
            let Some(lingering) = &mut self.lingering else { break };
            match lingering.left.checked_sub(self.buffer.len()) {
                Some(left) => lingering.left = left,
                None => break,
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Wire {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.state().poll_read(cx, out)
    }
}

impl AsyncWrite for Wire {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.state().stream).poll_write(cx, bytes)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.state().stream).poll_write_vectored(cx, parts)
    }

    fn is_write_vectored(&self) -> bool {
        self.state().stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.state().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.state().poll_shutdown(cx)
    }
}

/// A chunked body that is not one.
#[derive(Debug, PartialEq, Eq)]
struct Malformed;

/// How far one head has been read.
#[derive(Default)]
struct Scan {
    begun: Option<Instant>,
    /// Where the line begins whose end has not been found.
    line: usize,
    /// How far that end has been looked for.
    searched: usize,
    request: Option<RequestLine>,
    /// The bytes and the headers that Node counts for its limits.
    counted: usize,
    headers: usize,
    lengths: usize,
    length: u64,
    encodings: usize,
    chunked: bool,
    /// Both headers of an upgrade.
    upgrade: (bool, bool),
}

struct HeadEnd {
    at: usize,
    request: RequestLine,
    body: Next,
}

const BAD: StatusCode = StatusCode::BAD_REQUEST;
const TOO_LARGE: StatusCode = StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE;

impl Scan {
    /// Go on with `bytes`, the head from its beginning. `None` when its end is still to come. An error is
    /// the status that Node refuses it with, and hyper finds more to refuse in its headers.
    fn read(&mut self, bytes: &[u8]) -> Result<Option<HeadEnd>, StatusCode> {
        while let Some(found) = bytes[self.searched..].iter().position(|&byte| byte == b'\n') {
            let end = self.searched + found;
            let line = bytes[self.line..end].strip_suffix(b"\r").ok_or(BAD)?;
            self.line = end + 1;
            self.searched = end + 1;
            match self.request.take() {
                None => {
                    let request = RequestLine::read(line).ok_or(BAD)?;
                    self.counted = request.target.len();
                    self.request = Some(request);
                }
                Some(mut request) if line.is_empty() => {
                    request.upgrades = self.upgrade == (true, true);
                    self.within_limits(end, 0)?;
                    let body = self.body()?;
                    return Ok(Some(HeadEnd {
                        at: end + 1,
                        request,
                        body,
                    }));
                }
                request => {
                    self.request = request;
                    self.header(line);
                }
            }
            self.within_limits(end, 0)?;
        }
        self.searched = bytes.len();
        let begun = &bytes[self.line..];
        let begun = begun.strip_suffix(b"\r").unwrap_or(begun);
        let counted = match self.request {
            Some(_) => counted(begun),
            // Whoever does not speak HTTP is told now, and not once a line has ended.
            None => begins_with_a_method(begun).ok_or(BAD)?,
        };
        self.within_limits(bytes.len(), counted)?;
        Ok(None)
    }

    /// Whether a head of `length` bytes, and the `begun` ones of a line that Node counts, is not too much.
    fn within_limits(&self, length: usize, begun: usize) -> Result<(), StatusCode> {
        let fits = self.counted + begun < MAX_HEADER_BYTES && self.headers <= MAX_HEADERS && length < MAX_HEAD_BYTES;
        fits.then_some(()).ok_or(TOO_LARGE)
    }

    fn header(&mut self, line: &[u8]) {
        self.headers += 1;
        self.counted += counted(line);
        // hyper refuses a line without a colon.
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            return;
        };
        let (name, value) = (&line[..colon], &line[colon + 1..]);
        if name.eq_ignore_ascii_case(b"content-length") {
            self.lengths += 1;
            // hyper refuses one that is not a number.
            let number = std::str::from_utf8(value.trim_ascii()).ok();
            self.length = number.and_then(|number| number.parse().ok()).unwrap_or_default();
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            self.encodings += 1;
            self.chunked = is_chunked(value);
        } else if name.eq_ignore_ascii_case(b"upgrade") {
            self.upgrade.0 = true;
        } else if name.eq_ignore_ascii_case(b"connection") {
            self.upgrade.1 |= says(value, "upgrade");
        }
    }

    /// What follows the head. A body has one length at most, given in one way.
    fn body(&self) -> Result<Next, StatusCode> {
        match (self.encodings, self.lengths) {
            (0, 0 | 1) if self.length == 0 => Ok(Next::Head(Scan::default())),
            (0, 1) => Ok(Next::Length(self.length)),
            (1, 0) if self.chunked => Ok(Next::Chunks(Chunks::Size { digits: 0, size: 0 })),
            _ => Err(BAD),
        }
    }
}

/// Whether `encodings`, the value of a header, end with chunked and have it nowhere else.
fn is_chunked(encodings: &[u8]) -> bool {
    let mut encodings = encodings.rsplit(|&byte| byte == b',').map(|encoding| {
        // A tab behind the word belongs to it for Node, and the word is another one then.
        let end = encoding
            .iter()
            .rposition(|&byte| byte != b' ')
            .map_or(0, |last| last + 1);
        encoding[..end].trim_ascii_start().eq_ignore_ascii_case(b"chunked")
    });
    encodings.next() == Some(true) && !encodings.any(|chunked| chunked)
}

/// How many bytes of a header Node counts: its name, and its value but for the space before that.
fn counted(line: &[u8]) -> usize {
    let mut parts = line.splitn(2, |&byte| byte == b':');
    let (name, value) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    name.len() + value.trim_ascii_start().len()
}

/// The first line of a request, as Node takes it.
struct RequestLine {
    method: &'static [u8],
    target: String,
    is_http_11: bool,
    /// The headers ask for another protocol.
    upgrades: bool,
}

impl RequestLine {
    /// Node also takes HTTP/0.9 and HTTP/2.0 here, which no client writes in this way.
    fn read(line: &[u8]) -> Option<RequestLine> {
        let mut parts = line.split(|&byte| byte == b' ');
        let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
        let method = METHODS.into_iter().find(|&known| known == method)?;
        let is_http_11 = match version {
            b"HTTP/1.1" => true,
            b"HTTP/1.0" => false,
            _ => return None,
        };
        let well_formed = parts.next().is_none() && target_is_one(method, target);
        well_formed.then(|| RequestLine {
            method,
            target: super::latin1(target),
            is_http_11,
            upgrades: false,
        })
    }
}

/// Whether the part of a request line that has come can become one, and how much of it is its target.
fn begins_with_a_method(line: &[u8]) -> Option<usize> {
    let end = line.iter().position(|&byte| byte == b' ');
    let method = &line[..end.unwrap_or(line.len())];
    let known = METHODS.iter().any(|known| match end {
        Some(_) => *known == method,
        None => known.starts_with(method),
    });
    known.then(|| end.map_or(0, |end| line.len() - end - 1))
}

/// The targets that llhttp takes: a path, `*`, or a whole URL. For `CONNECT` it is a host.
fn target_is_one(method: &[u8], target: &[u8]) -> bool {
    let visible = |part: &[u8]| part.iter().all(u8::is_ascii_graphic);
    let host_and_path = |target: &[u8]| {
        let end = target.iter().position(|byte| matches!(byte, b'/' | b'?'));
        let (host, path) = target.split_at(end.unwrap_or(target.len()));
        visible(host) && !host.iter().any(|byte| b"\"#<>\\^`{|}".contains(byte)) && visible(path)
    };
    if method == CONNECT {
        return host_and_path(target);
    }
    if let [b'/' | b'*', ..] = target {
        return visible(target);
    }
    let scheme = target.iter().take_while(|byte| byte.is_ascii_alphabetic()).count();
    let rest = target[scheme..].strip_prefix(b"://");
    scheme > 0 && rest.is_some_and(host_and_path)
}

/// Put a request line at the beginning of `head` in the place of `request`'s, which it knows all about:
/// one that hyper takes whatever the target is. Gives by how much the head is shorter now.
fn simplify(head: &mut BytesMut, request: &RequestLine) -> usize {
    // hyper makes no WebSocket of a connection of HTTP/1.0, and Node does. In any other answer hyper must
    // not use what only came with HTTP/1.1.
    let rest: &[u8] = match request.is_http_11 || request.upgrades {
        true => b" / HTTP/1.1",
        false => b" / HTTP/1.0",
    };
    // A target has at least the one byte that is put in its place.
    let shorter = request.target.len() - 1;
    head.advance(shorter);
    let line = request.method.iter().chain(rest);
    for (byte, new) in head.iter_mut().zip(line) {
        *byte = *new;
    }
    shorter
}

/// How far a chunked body has been read, as far as it takes to find its end.
#[derive(Clone, Copy, Debug)]
enum Chunks {
    Size {
        digits: u8,
        size: u64,
    },
    /// Between the size and the end of its line.
    Extension {
        size: u64,
        part: Extension,
    },
    SizeEnd {
        size: u64,
    },
    Data {
        left: u64,
    },
    DataEnd,
    DataEnded,
    /// In a line after the last chunk, `at` bytes from its beginning. An empty one ends the body.
    Trailer {
        at: usize,
        /// The line has begun like these of `FRAMING`.
        like: [bool; 2],
    },
    TrailerEnd {
        empty: bool,
    },
}

/// What no line after the last chunk may say: it would be about the length of a body that has ended.
const FRAMING: [&[u8]; 2] = [b"content-length:", b"transfer-encoding:"];
const TRAILER: Chunks = Chunks::Trailer { at: 0, like: [true; 2] };

/// Where in the extensions of a chunk's size: `;name=value;name="value"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Extension {
    Begin,
    Name,
    Value,
    Quoted,
    Escaped,
    QuoteEnd,
}

impl Extension {
    /// Where `byte` leads, as in llhttp.
    fn next(self, byte: u8) -> Option<Extension> {
        let token = byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
        let text = byte == b'\t' || (byte >= b' ' && byte != 0x7f);
        match (self, byte) {
            (Extension::Quoted, b'"') => Some(Extension::QuoteEnd),
            (Extension::Quoted, b'\\') => Some(Extension::Escaped),
            (Extension::Quoted | Extension::Escaped, _) => text.then_some(Extension::Quoted),
            (_, b';') => Some(Extension::Begin),
            (Extension::Begin | Extension::Name, b'=') => Some(Extension::Value),
            (Extension::Begin | Extension::Name, _) => token.then_some(Extension::Name),
            (Extension::Value, b'"') => Some(Extension::Quoted),
            (Extension::Value, _) => token.then_some(Extension::Value),
            (Extension::QuoteEnd, _) => None,
        }
    }

    fn may_end(self) -> bool {
        matches!(self, Extension::Name | Extension::Value | Extension::QuoteEnd)
    }
}

impl Chunks {
    /// How many of `bytes` belong to the body, and whether it ends with them.
    fn read(&mut self, bytes: &[u8]) -> Result<(usize, bool), Malformed> {
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            let hex = char::from(byte).to_digit(16).map(u64::from);
            *self = match (*self, byte) {
                (
                    Chunks::Size {
                        digits: digits @ 0..16,
                        size,
                    },
                    _,
                ) if hex.is_some() => Chunks::Size {
                    digits: digits + 1,
                    size: size << 4 | hex.unwrap_or_default(),
                },
                (Chunks::Size { digits: 1.., size }, b'\r') => Chunks::SizeEnd { size },
                (Chunks::Size { digits: 1.., size }, b';') => Chunks::Extension {
                    size,
                    part: Extension::Begin,
                },
                (Chunks::Extension { size, part }, b'\r') if part.may_end() => Chunks::SizeEnd { size },
                (Chunks::Extension { size, part }, _) => Chunks::Extension {
                    size,
                    part: part.next(byte).ok_or(Malformed)?,
                },
                (Chunks::SizeEnd { size: 0 }, b'\n') => TRAILER,
                (Chunks::SizeEnd { size }, b'\n') => Chunks::Data { left: size },
                (Chunks::Data { left }, _) => {
                    let held = usize::try_from(left).unwrap_or(usize::MAX).min(bytes.len() - at);
                    at += held;
                    *self = match left - held as u64 {
                        0 => Chunks::DataEnd,
                        left => Chunks::Data { left },
                    };
                    continue;
                }
                (Chunks::DataEnd, b'\r') => Chunks::DataEnded,
                (Chunks::DataEnded, b'\n') => Chunks::Size { digits: 0, size: 0 },
                (Chunks::Trailer { at, .. }, b'\r') => Chunks::TrailerEnd { empty: at == 0 },
                (Chunks::Trailer { at, mut like }, _) if byte != b'\n' => {
                    for (name, like) in FRAMING.iter().zip(&mut like) {
                        *like &= name.get(at) == Some(&byte.to_ascii_lowercase());
                        if *like && at + 1 == name.len() {
                            return Err(Malformed);
                        }
                    }
                    Chunks::Trailer { at: at + 1, like }
                }
                (Chunks::TrailerEnd { empty: false }, b'\n') => TRAILER,
                (Chunks::TrailerEnd { empty: true }, b'\n') => return Ok((at + 1, true)),
                _ => return Err(Malformed),
            };
            at += 1;
        }
        Ok((at, false))
    }
}
