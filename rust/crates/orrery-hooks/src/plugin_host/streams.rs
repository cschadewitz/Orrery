//! The bytes that agents on a plugin's host read and write, on their way between the daemon and the plugin
//! host. Whoever sends on a stream may have [`WINDOW`] bytes on the way that the other side has not taken.
//! So what waits for a slow reader stays with who made it, and calls and cancellations never wait behind it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::client::Inner;

/// As `STREAM_WINDOW` of packages/cli/src/plugin-host/rpc.ts.
pub(super) const WINDOW: usize = 256 * 1024;
/// The sender is told of what was taken in pieces of this size, not of each read.
const TOLD_AT: usize = WINDOW / 2;

/// What the host has sent on a stream and nobody has taken yet, and where the rest goes.
struct Inlet {
    sender: Option<UnboundedSender<Vec<u8>>>,
    untaken: Option<UnboundedReceiver<Vec<u8>>>,
}

impl Inlet {
    fn new() -> Self {
        let (sender, untaken) = unbounded_channel();
        Inlet {
            sender: Some(sender),
            untaken: Some(untaken),
        }
    }
}

/// How much may be sent on a stream now, and the writer that waits for more.
struct Outlet {
    room: Cell<usize>,
    waiting: Cell<Option<Waker>>,
}

/// The open streams of a host, by number.
#[derive(Default)]
pub(super) struct Streams {
    inlets: RefCell<HashMap<u32, Inlet>>,
    outlets: RefCell<HashMap<u32, Rc<Outlet>>>,
}

impl Streams {
    /// Bytes from the host, or none for the end of the stream. Returns how many of them nobody will read.
    pub fn hear(&self, stream: u32, bytes: Vec<u8>) -> usize {
        let mut inlets = self.inlets.borrow_mut();
        let inlet = inlets.entry(stream).or_insert_with(Inlet::new);
        if !bytes.is_empty() {
            let unread = inlet.sender.as_ref().and_then(|sender| sender.send(bytes).err());
            return unread.map_or(0, |unread| unread.0.len());
        }
        inlet.sender = None;
        if inlet.untaken.is_none() {
            inlets.remove(&stream);
        }
        0
    }

    /// The host has taken `bytes` of what it was sent.
    pub fn taken(&self, stream: u32, bytes: usize) {
        let outlet = self.outlets.borrow().get(&stream).cloned();
        if let Some(outlet) = outlet {
            outlet.room.set(outlet.room.get().saturating_add(bytes));
            outlet.wake();
        }
    }

    /// The host is gone. Readers get the end, and writers an error.
    pub fn over(&self) {
        self.inlets.borrow_mut().clear();
        let outlets = std::mem::take(&mut *self.outlets.borrow_mut());
        outlets.values().for_each(|outlet| outlet.wake());
    }
}

impl Outlet {
    fn wake(&self) {
        if let Some(waiting) = self.waiting.take() {
            waiting.wake();
        }
    }
}

/// What the host sends on a stream.
pub struct HostStreamReader {
    host: Weak<Inner>,
    stream: u32,
    received: UnboundedReceiver<Vec<u8>>,
    /// What the last read left of a chunk.
    rest: Vec<u8>,
    /// Read, and the host has not been told.
    taken: usize,
}

impl HostStreamReader {
    /// The stream from its first byte, for whoever takes it first.
    pub(super) fn new(host: &Rc<Inner>, stream: u32) -> Self {
        let mut inlets = host.streams.inlets.borrow_mut();
        let inlet = inlets.entry(stream).or_insert_with(Inlet::new);
        let received = inlet.untaken.take().unwrap_or_else(|| unbounded_channel().1);
        if inlet.sender.is_none() || host.ended() {
            inlets.remove(&stream);
        }
        HostStreamReader {
            host: Rc::downgrade(host),
            stream,
            received,
            rest: Vec::new(),
            taken: 0,
        }
    }

    fn tell(&mut self) {
        if let Some(host) = self.host.upgrade() {
            host.took(self.stream, std::mem::take(&mut self.taken));
        }
    }
}

impl AsyncRead for HostStreamReader {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.rest.is_empty() {
            match ready!(self.received.poll_recv(cx)) {
                Some(bytes) => self.rest = bytes,
                None => return Poll::Ready(Ok(())),
            }
        }
        let taken = self.rest.len().min(buf.remaining());
        buf.put_slice(&self.rest[..taken]);
        self.rest.drain(..taken);
        self.taken += taken;
        if self.taken >= TOLD_AT {
            self.tell();
        }
        Poll::Ready(Ok(()))
    }
}

/// What nobody reads any more must not hold up the agent that writes it. What still comes is let go in
/// [`Streams::hear`].
impl Drop for HostStreamReader {
    fn drop(&mut self) {
        self.received.close();
        self.taken += self.rest.len();
        while let Ok(bytes) = self.received.try_recv() {
            self.taken += bytes.len();
        }
        self.tell();
    }
}

/// Bytes for a stream of the host. Dropping the writer ends the stream.
pub struct HostStreamWriter {
    host: Weak<Inner>,
    stream: u32,
    outlet: Rc<Outlet>,
    open: bool,
}

impl HostStreamWriter {
    pub(super) fn new(host: &Rc<Inner>, stream: u32) -> Self {
        let outlet = Rc::new(Outlet {
            room: Cell::new(WINDOW),
            waiting: Cell::default(),
        });
        host.streams.outlets.borrow_mut().insert(stream, outlet.clone());
        HostStreamWriter {
            host: Rc::downgrade(host),
            stream,
            outlet,
            open: true,
        }
    }

    /// The host, as long as it is there and the stream is open.
    fn reachable(&self) -> Option<Rc<Inner>> {
        self.host.upgrade().filter(|host| self.open && !host.ended())
    }

    fn end(&mut self) {
        // A host that is gone needs no end of its streams.
        if let Some(host) = self.reachable() {
            host.bytes(self.stream, &[]);
            host.streams.outlets.borrow_mut().remove(&self.stream);
        }
        self.open = false;
    }
}

impl AsyncWrite for HostStreamWriter {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        // An empty frame would be the end of the stream.
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let host = self.reachable().ok_or(io::ErrorKind::BrokenPipe)?;
        let room = self.outlet.room.get();
        if room == 0 {
            self.outlet.waiting.set(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        let sent = bytes.len().min(room);
        host.bytes(self.stream, &bytes[..sent]);
        self.outlet.room.set(room - sent);
        Poll::Ready(Ok(sent))
    }

    /// What was written is on its way. As with a pipe, that says nothing of whether it was read.
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.end();
        Poll::Ready(Ok(()))
    }
}

impl Drop for HostStreamWriter {
    fn drop(&mut self) {
        self.end();
    }
}
