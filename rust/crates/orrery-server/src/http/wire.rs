//! A connection's bytes on their way to hyper.
//!
//! hyper serves some requests that Node's parser refuses, because their length or their lines can be
//! read in two ways. Those are refused here, before hyper sees them, and hyper writes the refusal, so
//! that it comes after the answers to earlier requests. For that, heads and bodies are told apart, and
//! hyper never gets bytes from beyond the end of the head or body that it is reading.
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

use super::{MAX_HEADER_BYTES, Stream};

/// Node's `server.headersTimeout`. An idle connection has as long, which is more than Node gives it,
/// but Node tells its client so with a header that this server does not send.
const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
/// How much a caller may send ahead while its request is answered. Beyond it the end is not seen.
const MAX_READ_AHEAD: usize = 64 * 1024;
/// How long, and for how many bytes, a caller is listened to that is still sending what nobody will
/// read. Closing at once would reset the connection, and it could lose the answer that says why.
const LINGER_TIME: Duration = Duration::from_secs(10);
const LINGER_BYTES: usize = 16 * 1024 * 1024;

/// What hyper reads in the place of a head that is refused.
const REFUSED: &[u8] = b"GET / HTTP/1.1\r\n\r\n";

/// What a head says that hyper does not.
pub(super) struct Head {
    /// The request target as it was sent: `req.url`.
    pub target: String,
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
        ready!(Pin::new(&mut self.stream).poll_read(cx, &mut read))?;
        self.ended = read.filled().is_empty();
        self.buffer.extend_from_slice(read.filled());
        Poll::Ready(Ok(()))
    }

    /// Ready once the head that hyper waits for is overdue, and that has been dealt with.
    fn poll_overdue(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Next::Head(scan) = &self.next else {
            return Poll::Pending;
        };
        let begun = scan.begun.is_some();
        let waiting = self.waiting.get_or_insert_with(|| Box::pin(sleep(HEADERS_TIMEOUT)));
        ready!(waiting.as_mut().poll(cx));
        if begun || !self.used {
            self.refuse(StatusCode::REQUEST_TIMEOUT);
        } else {
            self.ended = true;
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
            Ok(Some(end)) => {
                self.head = Some(Head {
                    target: std::mem::take(&mut scan.target).unwrap_or_default(),
                    begun,
                    refused: None,
                });
                self.next = end.body;
                self.cleared = end.at;
                self.used = true;
                self.waiting = None;
            }
            Err(Malformed) => self.refuse(StatusCode::BAD_REQUEST),
            Ok(None) if self.buffer.len() >= MAX_HEADER_BYTES => {
                self.refuse(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
            }
            Ok(None) if self.ended => self.refuse(StatusCode::BAD_REQUEST),
            Ok(None) => {}
        }
    }

    /// Give hyper a request that is answered with `status`, and nothing after it.
    fn refuse(&mut self, status: StatusCode) {
        self.head = Some(Head {
            target: String::new(),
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

/// What Node's parser takes for a parse error. hyper finds the rest of them itself.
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
    target: Option<String>,
    lengths: usize,
    encodings: usize,
    length: u64,
}

/// Whether what `line` has of a method can be one. Node's have no other characters.
fn method_is_one(line: &[u8]) -> Result<(), Malformed> {
    let mut method = line.iter().take_while(|&&byte| byte != b' ');
    match method.all(|byte| matches!(byte, b'A'..=b'Z' | b'-')) {
        true => Ok(()),
        false => Err(Malformed),
    }
}

struct HeadEnd {
    at: usize,
    body: Next,
}

impl Scan {
    /// Go on with `bytes`, the head from its beginning. `None` when its end is still to come.
    fn read(&mut self, bytes: &[u8]) -> Result<Option<HeadEnd>, Malformed> {
        while let Some(found) = bytes[self.searched..].iter().position(|&byte| byte == b'\n') {
            let end = self.searched + found;
            let line = bytes[self.line..end].strip_suffix(b"\r").ok_or(Malformed)?;
            self.line = end + 1;
            self.searched = end + 1;
            if self.target.is_none() {
                method_is_one(line)?;
                let target = line.split(|&byte| byte == b' ').nth(1).unwrap_or_default();
                self.target = Some(super::latin1(target));
            } else if line.is_empty() {
                let body = self.body()?;
                return Ok(Some(HeadEnd { at: end + 1, body }));
            } else {
                self.header(line);
            }
        }
        self.searched = bytes.len();
        if self.target.is_none() {
            // Whoever does not speak HTTP is told now, and not once a line has ended.
            method_is_one(bytes)?;
        }
        Ok(None)
    }

    fn header(&mut self, line: &[u8]) {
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
        }
    }

    /// What follows the head. A body has one length at most, given in one way.
    fn body(&self) -> Result<Next, Malformed> {
        match (self.encodings, self.lengths) {
            (0, 0 | 1) if self.length == 0 => Ok(Next::Head(Scan::default())),
            (0, 1) => Ok(Next::Length(self.length)),
            // hyper refuses an encoding that is not chunked.
            (1, 0) => Ok(Next::Chunks(Chunks::Size { digits: 0, size: 0 })),
            _ => Err(Malformed),
        }
    }
}

/// How far a chunked body has been read, as far as it takes to find its end.
#[derive(Clone, Copy, Debug)]
enum Chunks {
    Size {
        digits: u8,
        size: u64,
    },
    Extension {
        size: u64,
    },
    SizeEnd {
        size: u64,
    },
    Data {
        left: u64,
    },
    DataEnd,
    DataEnded,
    /// In a line after the last chunk. An empty one ends the body.
    Trailer {
        empty: bool,
    },
    TrailerEnd {
        empty: bool,
    },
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
                (Chunks::Size { digits: 1.., size }, b'\r') | (Chunks::Extension { size }, b'\r') => {
                    Chunks::SizeEnd { size }
                }
                (Chunks::Size { digits: 1.., size }, b';') => Chunks::Extension { size },
                (Chunks::Extension { size }, _) if byte != b'\n' => Chunks::Extension { size },
                (Chunks::SizeEnd { size: 0 }, b'\n') => Chunks::Trailer { empty: true },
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
                (Chunks::Trailer { empty }, b'\r') => Chunks::TrailerEnd { empty },
                (Chunks::Trailer { .. }, _) if byte != b'\n' => Chunks::Trailer { empty: false },
                (Chunks::TrailerEnd { empty: false }, b'\n') => Chunks::Trailer { empty: true },
                (Chunks::TrailerEnd { empty: true }, b'\n') => return Ok((at + 1, true)),
                _ => return Err(Malformed),
            };
            at += 1;
        }
        Ok((at, false))
    }
}
