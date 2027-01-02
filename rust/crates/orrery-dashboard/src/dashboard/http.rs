//! The responses the dashboard's routes answer with. In TypeScript a route writes to Node's
//! `ServerResponse`; here it returns one of these.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame};

use super::events::EventSink;

/// A response's body. It never leaves the daemon's one thread, so it need not be `Send`.
pub type HttpBody = Pin<Box<dyn Body<Data = Bytes, Error = Infallible>>>;

/// A request ended before its body did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BodyAborted;

/// A request's body.
pub type RequestBody = Pin<Box<dyn Body<Data = Bytes, Error = BodyAborted>>>;

pub fn request_body(body: impl Body<Data = Bytes> + 'static) -> RequestBody {
    Box::pin(body.map_err(|_| BodyAborted))
}

pub type HttpResponse = Response<HttpBody>;

/// A whole body, in memory. An empty one for `HEAD` and 204.
pub fn whole(bytes: impl Into<Bytes>) -> HttpBody {
    Box::pin(Full::new(bytes.into()))
}

/// Set `name`. A value no header can hold (a control character) leaves the header out, where Node
/// would throw: every value here is this daemon's own text.
pub fn set_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

/// `set_header`, beside a value the header already has: a second `Set-Cookie`.
pub fn add_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
        headers.append(HeaderName::from_static(name), value);
    }
}

/// A response with `status` and no header yet.
pub fn response(status: u16, body: HttpBody) -> HttpResponse {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
}

/// `req.resume()`: read the rest of a request's body and drop it, so its connection can carry the
/// next request.
pub fn resume(body: RequestBody) {
    orrery_base::spawn(async move {
        let mut body = body;
        while let Some(Ok(_)) = body.frame().await {}
    });
}

/// A body written piece by piece: the event stream's.
#[derive(Default)]
struct Channel {
    /// Written, and not yet taken by the connection.
    unsent: RefCell<VecDeque<Bytes>>,
    length: Cell<usize>,
    ended: Cell<bool>,
    /// The connection let go of the body.
    gone: Cell<bool>,
    waker: Cell<Option<Waker>>,
}

impl Channel {
    fn wake(&self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

struct ChannelSink(Rc<Channel>);

impl EventSink for ChannelSink {
    fn write(&self, chunk: String) -> bool {
        let channel = &self.0;
        if channel.gone.get() || channel.ended.get() {
            return false;
        }
        channel.length.set(channel.length.get() + chunk.len());
        channel.unsent.borrow_mut().push_back(chunk.into());
        channel.wake();
        true
    }

    fn end(&self) {
        self.0.ended.set(true);
        self.0.wake();
    }

    fn writable_length(&self) -> usize {
        self.0.length.get()
    }
}

/// What the connection reads of a [`body_channel`]. Once the connection has sent its end, or the
/// caller went away, it is dropped.
pub struct ChannelBody {
    channel: Rc<Channel>,
    closed: Option<Box<dyn FnOnce()>>,
}

/// A body, and the sink that writes it.
pub fn body_channel() -> (Rc<dyn EventSink>, ChannelBody) {
    let channel = Rc::<Channel>::default();
    let body = ChannelBody {
        channel: channel.clone(),
        closed: None,
    };
    (Rc::new(ChannelSink(channel)), body)
}

impl ChannelBody {
    /// `res.on("close", closed)`.
    pub fn closed_by(mut self, closed: impl FnOnce() + 'static) -> Self {
        self.closed = Some(Box::new(closed));
        self
    }
}

impl Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let channel = &self.channel;
        let next = channel.unsent.borrow_mut().pop_front();
        if let Some(chunk) = next {
            channel.length.set(channel.length.get() - chunk.len());
            return Poll::Ready(Some(Ok(Frame::data(chunk))));
        }
        if channel.ended.get() {
            return Poll::Ready(None);
        }
        channel.waker.set(Some(cx.waker().clone()));
        Poll::Pending
    }
}

impl Drop for ChannelBody {
    fn drop(&mut self) {
        self.channel.gone.set(true);
        if let Some(closed) = self.closed.take() {
            closed();
        }
    }
}

/// A body sent in pieces, of which at most one is held: a file's.
#[derive(Default)]
struct Pieces {
    /// Written, and not yet taken by the connection.
    next: RefCell<Option<Bytes>>,
    /// The connection wants more than it was given.
    wanted: Cell<bool>,
    /// Nothing more is written.
    ended: Cell<bool>,
    /// The connection let go of the body.
    gone: Cell<bool>,
    reader: Cell<Option<Waker>>,
    writer: Cell<Option<Waker>>,
}

fn wake(waiting: &Cell<Option<Waker>>) {
    if let Some(waker) = waiting.take() {
        waker.wake();
    }
}

/// Writes a [`PiecesBody`]. Once it is dropped nothing follows: a body with less than its
/// `Content-Length` by then ends its connection, so its reader sees a failure and no short file.
pub struct PieceSink(Rc<Pieces>);

impl PieceSink {
    /// `res.write(piece)`
    pub fn write(&self, piece: impl Into<Bytes>) {
        self.0.wanted.set(false);
        self.0.next.replace(Some(piece.into()));
        wake(&self.0.reader);
    }

    /// Until the connection has passed on what was written and wants more: `false` when it ended
    /// instead.
    pub async fn drained(&self) -> bool {
        let pieces = &self.0;
        std::future::poll_fn(|cx| {
            if pieces.gone.get() {
                return Poll::Ready(false);
            }
            if pieces.wanted.get() {
                return Poll::Ready(true);
            }
            pieces.writer.set(Some(cx.waker().clone()));
            Poll::Pending
        })
        .await
    }
}

impl Drop for PieceSink {
    fn drop(&mut self) {
        self.0.ended.set(true);
        wake(&self.0.reader);
    }
}

pub struct PiecesBody(Rc<Pieces>);

/// A body in pieces, and the sink that writes it.
pub fn body_in_pieces() -> (PieceSink, PiecesBody) {
    let pieces = Rc::<Pieces>::default();
    (PieceSink(pieces.clone()), PiecesBody(pieces))
}

impl Body for PiecesBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let pieces = &self.0;
        let next = pieces.next.take();
        if let Some(piece) = next {
            return Poll::Ready(Some(Ok(Frame::data(piece))));
        }
        if pieces.ended.get() {
            return Poll::Ready(None);
        }
        pieces.reader.set(Some(cx.waker().clone()));
        pieces.wanted.set(true);
        wake(&pieces.writer);
        Poll::Pending
    }
}

impl Drop for PiecesBody {
    fn drop(&mut self) {
        self.0.gone.set(true);
        wake(&self.0.writer);
    }
}
