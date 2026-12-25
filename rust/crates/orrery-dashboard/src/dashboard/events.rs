//! packages/daemon/src/dashboard/events.ts
//!
//! The dashboard's event stream (#2007): what `GET /dashboard/api/events` holds open for a browser
//! session. Server-sent events, one way by construction: the daemon writes and never reads.
//!
//! A stream is one watcher of `invalidations.rs`, so everything about what it is sent is decided
//! there: the same `dashboard.invalidated` params a bearer connection gets from `dashboard.watch`,
//! derived under the same per-notification check, coalesced the same way, with the session's
//! credential read again before every frame. This module adds only what a stream is:
//!
//! - **Only what the page can reread.** A stream names the collections a session's rpc allowlist
//!   reads (`DASHBOARD_SESSION_COLLECTIONS` in `methods.rs`: `session`, `overview`, `runs`,
//!   `attention`, `agents` and `fleet`) and no other; `fleet` only on a hub and only to a session
//!   whose scope there is unrestricted. A run id and an
//!   event position are written only for a run the session's principal can see, as on the
//!   socket, and a burst of more runs than a watch holds ends the stream with `overflow`, after
//!   which the page reconnects and rereads. The list is not an option: nothing a caller of this
//!   module passes widens it.
//! - **The wire.** `event: dashboard.invalidated`, then `data:` with the params as one line of
//!   JSON, then a blank line. A comment line (`: open`, `: hb`) carries nothing: one when the
//!   stream opens, so a proxy forwards the response at once, and one every
//!   `DASHBOARD_EVENTS_HEARTBEAT_MS`, so a dropped connection is noticed on both ends. A
//!   heartbeat is not an invalidation and makes no page reread.
//! - **It ends with its session.** On the listener's revalidation interval the stream asks
//!   whether the session is still one and its credential still good, and whether the grants are
//!   the ones it was opened under. Signed out, replaced, evicted, idle, expired, revoked: the
//!   response ends. Changed grants: one `session` invalidation, then the response ends. Looking
//!   does not count as a use of the session, so an open tab does not keep it from going idle.
//! - **At most `DASHBOARD_EVENT_STREAMS_PER_SESSION` a session**, beside the hub's own limits a
//!   credential and a daemon. One more is refused before anything is written.
//! - **Nothing is buffered for a reader that is gone.** A response holding more than
//!   [`EVENT_STREAM_BUFFER_BYTES`] unsent gets no more: the watch ends as on overflow.
//! - **Nothing is replayed.** A stream starts empty. A page that connects or reconnects rereads.

#[cfg(test)]
#[path = "events_test.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use orrery_auth::principal::Principal;
use orrery_js::json;
use orrery_protocol::{
    DASHBOARD_EVENT_STREAMS_PER_SESSION, DASHBOARD_EVENTS_HEARTBEAT_MS, DASHBOARD_INVALIDATED,
    DashboardInvalidatedParams,
};

use super::invalidations::{
    DashboardCollection, DashboardInvalidationReason, DashboardInvalidations, DashboardWatch, WatchRefusal,
    WatchSubscriber,
};
use super::methods::DASHBOARD_SESSION_COLLECTIONS;
use super::sessions::DashboardSession;
use crate::timers::{Timer, set_timeout};

/// Unsent bytes past which a stream is not written to again. An event is about a hundred.
pub const EVENT_STREAM_BUFFER_BYTES: usize = 64 * 1024;

/// The first bytes of every stream: a comment, so headers and body reach the page at once.
pub const EVENT_STREAM_OPEN: &str = ": open\n\n";
/// The heartbeat: a comment. It names nothing and nothing is reread for it.
pub const EVENT_STREAM_HEARTBEAT: &str = ": hb\n\n";

/// The part of an HTTP response a stream uses. The route sends the response's head once
/// [`DashboardEventStreams::start`] has taken the stream.
pub trait EventSink {
    /// `false`: the connection is gone.
    fn write(&self, chunk: String) -> bool;
    fn end(&self);
    /// Bytes written and not yet sent.
    fn writable_length(&self) -> usize;
}

pub struct EventStreamsOptions {
    pub watches: Rc<DashboardInvalidations>,
    /// How often an idle stream re-checks its session and credential: the listener's own interval.
    pub revalidate_ms: f64,
    pub heartbeat_ms: f64,
    pub max_per_session: usize,
}

impl EventStreamsOptions {
    pub fn new(watches: Rc<DashboardInvalidations>, revalidate_ms: f64) -> Self {
        EventStreamsOptions {
            watches,
            revalidate_ms,
            heartbeat_ms: DASHBOARD_EVENTS_HEARTBEAT_MS as f64,
            max_per_session: DASHBOARD_EVENT_STREAMS_PER_SESSION as usize,
        }
    }
}

pub struct EventStreamRequest {
    pub session: Rc<DashboardSession>,
    /// The session's principal as the route just read it: the grants the stream is held to.
    pub principal: Rc<Principal>,
    /// The session's principal as it stands now, or `None` once the session or its credential is no
    /// longer good. Must not count as a use of the session.
    pub current: Box<dyn Fn() -> Option<Rc<Principal>>>,
    pub sink: Rc<dyn EventSink>,
}

/// One open stream. The route closes it when the browser goes away.
#[derive(Clone)]
pub struct EventStream(Rc<Stream>);

impl EventStream {
    /// Stop: no more writes, timers cleared, its place given back. Does not end the response.
    pub fn close(&self) {
        self.0.close();
    }
}

struct Stream {
    request: EventStreamRequest,
    owner: Weak<Streams>,
    closed: Cell<bool>,
    /// Filled once the hub has accepted the watch.
    watch: RefCell<Option<DashboardWatch>>,
    revalidate: RefCell<Option<Timer>>,
    heartbeat: RefCell<Option<Timer>>,
}

impl Stream {
    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let watch = self.watch.take();
        if let Some(watch) = watch {
            watch.close();
        }
        self.revalidate.take();
        self.heartbeat.take();
        if let Some(owner) = self.owner.upgrade() {
            let mut open = owner.open.borrow_mut();
            open.retain(|stream| !std::ptr::eq(Rc::as_ptr(stream), self));
        }
    }

    /// Close and end the response: the daemon's own decision that the stream is over.
    fn finish(&self) {
        if self.closed.get() {
            return;
        }
        self.close();
        self.request.sink.end();
    }

    fn write(&self, chunk: String) {
        if !self.closed.get() && !self.request.sink.write(chunk) {
            self.finish();
        }
    }

    fn is_congested(&self) -> bool {
        self.request.sink.writable_length() > EVENT_STREAM_BUFFER_BYTES
    }

    /// Read the session and the credential on every interval, and end the stream if either is gone
    /// or the grants changed.
    fn revalidate_in(self: &Rc<Self>, ms: f64) {
        let stream = Rc::downgrade(self);
        let run = move || {
            let Some(stream) = stream.upgrade() else { return };
            let watch = stream.watch.borrow().clone();
            if watch.is_some_and(|watch| watch.check()) && !stream.closed.get() {
                stream.revalidate_in(ms);
            }
        };
        *self.revalidate.borrow_mut() = Some(set_timeout(run, ms));
    }

    fn beat_in(self: &Rc<Self>, ms: f64) {
        let stream = Rc::downgrade(self);
        let run = move || {
            let Some(stream) = stream.upgrade() else { return };
            if stream.closed.get() {
                return;
            }
            // A reader that has stopped reading gets no more written for it.
            if stream.is_congested() {
                return stream.finish();
            }
            stream.write(EVENT_STREAM_HEARTBEAT.to_owned());
            if !stream.closed.get() {
                stream.beat_in(ms);
            }
        };
        *self.heartbeat.borrow_mut() = Some(set_timeout(run, ms));
    }
}

impl WatchSubscriber for Stream {
    fn credential_id(&self) -> &str {
        &self.request.session.credential_id
    }

    fn current(&self) -> Option<Rc<Principal>> {
        let principal = if self.closed.get() {
            None
        } else {
            (self.request.current)()
        };
        // A session or credential that ended takes the response with it, and says nothing.
        if principal.is_none() {
            self.finish();
        }
        principal
    }

    /// The rpc allowlist's collections, and no other: filtered before anything is held.
    fn collections(&self) -> Option<&[DashboardCollection]> {
        Some(&DASHBOARD_SESSION_COLLECTIONS)
    }

    fn send(&self, params: &DashboardInvalidatedParams) {
        let data = json::stringify(params);
        self.write(format!("event: {DASHBOARD_INVALIDATED}\ndata: {data}\n\n"));
    }

    fn congested(&self) -> bool {
        self.is_congested()
    }

    /// The `session` frame was the last one: the page rereads and connects again.
    fn ended(&self, _: DashboardInvalidationReason) {
        self.finish();
    }
}

/// Every open event stream of one daemon.
pub struct DashboardEventStreams(Rc<Streams>);

struct Streams {
    opts: EventStreamsOptions,
    open: RefCell<Vec<Rc<Stream>>>,
}

impl Streams {
    fn of(&self, session: &Rc<DashboardSession>) -> Vec<Rc<Stream>> {
        let open = self.open.borrow();
        let mine = open
            .iter()
            .filter(|stream| Rc::ptr_eq(&stream.request.session, session));
        mine.cloned().collect()
    }
}

impl DashboardEventStreams {
    pub fn new(opts: EventStreamsOptions) -> Self {
        DashboardEventStreams(Rc::new(Streams {
            opts,
            open: RefCell::default(),
        }))
    }

    /// Streams open now.
    pub fn len(&self) -> usize {
        self.0.open.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Open a stream for `request.session`, or say which limit refused it. Refused: nothing was
    /// written, so the route still owes the whole reply.
    pub fn start(&self, request: EventStreamRequest) -> Result<EventStream, WatchRefusal> {
        let (streams, opts) = (&self.0, &self.0.opts);
        if self.count(&request.session) >= opts.max_per_session {
            return Err(WatchRefusal::Session);
        }
        let principal = request.principal.clone();
        let stream = Rc::new(Stream {
            request,
            owner: Rc::downgrade(streams),
            closed: Cell::new(false),
            watch: RefCell::default(),
            revalidate: RefCell::default(),
            heartbeat: RefCell::default(),
        });
        let watch = opts.watches.watch(stream.clone(), principal)?;
        *stream.watch.borrow_mut() = Some(watch);
        streams.open.borrow_mut().push(stream.clone());

        stream.write(EVENT_STREAM_OPEN.to_owned());
        // A connection that was gone before its first byte: closed already, so no timer starts.
        if !stream.closed.get() {
            stream.revalidate_in(opts.revalidate_ms);
            stream.beat_in(opts.heartbeat_ms);
        }
        Ok(EventStream(stream))
    }

    /// End every stream `session` holds now, responses included, without a frame: what revoking a
    /// session does (#2017), so its streams do not wait for the next revalidation. Answers how many.
    pub fn end_session(&self, session: &Rc<DashboardSession>) -> usize {
        let mine = self.0.of(session);
        for stream in &mine {
            stream.finish();
        }
        mine.len()
    }

    /// How many streams `session` holds open.
    pub fn count(&self, session: &Rc<DashboardSession>) -> usize {
        self.0.of(session).len()
    }

    /// Timers set now.
    #[cfg(test)]
    fn timers(&self) -> usize {
        let set = |timer: &RefCell<Option<Timer>>| usize::from(timer.borrow().is_some());
        let open = self.0.open.borrow();
        open.iter()
            .map(|stream| set(&stream.revalidate) + set(&stream.heartbeat))
            .sum()
    }
}
