//! Hooks (#1942): the socket an `http` hook's answer is read from, watched for what Node refuses in an
//! answer's head and hyper lets pass. Node ends the connection on each, so the hook has not answered; an
//! answer read more kindly than that could turn a gate's failure into its yes.
//!
//! - a line of the head that ends in a bare LF;
//! - two `Content-Length` lines, equal or not;
//! - `Content-Length` with `Transfer-Encoding`, in either order.
//!
//! Interim answers (1xx) before the answer are held to the same. What may follow the answer is the
//! caller's to check (`only_line_ends`).
//!
//! Where the two still differ: hyper takes a space after a chunk's size and any byte in a chunk's
//! extension, neither of which changes the body; and it refuses chunks from HTTP/1.0, a status line that
//! names HTTP/2.0 and a status under 100, which Node takes.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The most of a line that is kept: longer than either name with its colon, and than a status.
const START: usize = 24;

/// What the head of an answer has shown so far.
#[derive(Debug, Default)]
struct Head {
    /// The first bytes of the line being read, in lower case, and whether any more came.
    start: Vec<u8>,
    /// The byte before.
    last: u8,
    /// The answer's status line has been read, and says that another head follows.
    status: Option<Next>,
    lengths: u8,
    encoded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Head,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    More,
    Refused,
    Whole,
}

impl Head {
    fn byte(&mut self, byte: u8) -> Seen {
        let before = std::mem::replace(&mut self.last, byte);
        if byte != b'\n' {
            if self.start.len() < START {
                self.start.push(byte.to_ascii_lowercase());
            }
            return Seen::More;
        }
        let line = std::mem::take(&mut self.start);
        let line = line.strip_suffix(b"\r").unwrap_or(&line);
        let Some(next) = self.status else {
            // Line ends before the status line are passed over, bare ones too.
            if line.is_empty() {
                return Seen::More;
            }
            self.status = Some(next_after(line));
            return if before == b'\r' { Seen::More } else { Seen::Refused };
        };
        if before != b'\r' {
            return Seen::Refused;
        }
        if line.is_empty() {
            if next == Next::Body {
                return Seen::Whole;
            }
            *self = Head::default();
            return Seen::More;
        }
        if line.starts_with(b"content-length:") {
            self.lengths = self.lengths.saturating_add(1);
        } else if line.starts_with(b"transfer-encoding:") {
            self.encoded = true;
        }
        if self.lengths > 1 || (self.lengths == 1 && self.encoded) {
            return Seen::Refused;
        }
        Seen::More
    }
}

/// `http/1.1 100 ...` is an interim answer; a 101 is not.
fn next_after(status_line: &[u8]) -> Next {
    let status = status_line.split(|byte| *byte == b' ').nth(1).unwrap_or_default();
    if status.len() == 3 && status.starts_with(b"1") && status != b"101" {
        Next::Head
    } else {
        Next::Body
    }
}

/// A socket whose first answer's head is watched. Reading a refused head is an error, and stays one.
#[derive(Debug)]
pub(super) struct Watched<S> {
    socket: S,
    /// `None` once the head was read whole.
    head: Option<Head>,
    refused: bool,
}

fn refusal() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

impl<S> Watched<S> {
    pub(super) fn new(socket: S) -> Self {
        Watched {
            socket,
            head: Some(Head::default()),
            refused: false,
        }
    }

    fn watch(&mut self, bytes: &[u8]) -> io::Result<()> {
        for byte in bytes {
            let Some(head) = &mut self.head else { break };
            match head.byte(*byte) {
                Seen::More => {}
                Seen::Whole => self.head = None,
                Seen::Refused => {
                    self.refused = true;
                    return Err(refusal());
                }
            }
        }
        Ok(())
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.refused {
            return Poll::Ready(Err(refusal()));
        }
        let before = buffer.filled().len();
        std::task::ready!(Pin::new(&mut this.socket).poll_read(cx, buffer))?;
        Poll::Ready(this.watch(buffer.filled().get(before..).unwrap_or_default()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(cx)
    }
}

/// Whether `rest`, received together with an answer's end, is nothing but line ends. Node refuses all else
/// but a second answer, which nobody asked for: that is refused here.
pub(super) fn only_line_ends(rest: &[u8]) -> bool {
    rest.iter().all(|byte| matches!(byte, b'\r' | b'\n'))
}

/// What `socket` has received and nobody has read, without waiting for more: a part of it is enough.
pub(super) async fn waiting(mut socket: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut bytes = [0; 1024];
    std::future::poll_fn(|cx| {
        let mut buffer = ReadBuf::new(&mut bytes);
        let _ = Pin::new(&mut socket).poll_read(cx, &mut buffer);
        Poll::Ready(buffer.filled().to_vec())
    })
    .await
}
