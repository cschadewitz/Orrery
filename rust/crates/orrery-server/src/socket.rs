//! The WebSocket endpoint, beside the HTTP one rather than instead of it. `POST /rpc` is untouched: a
//! client that only reads still speaks one request per response and needs no socket at all, and
//! `hello` works either way. What a socket adds is the direction HTTP does not have - the daemon
//! pushing `notification` envelopes as runs move.
//!
//! It upgrades on one path (`/socket`). A connection carries the same request/response dispatch as
//! `/rpc` - the method table is the method table - plus the two methods that only make sense with
//! somewhere to push to.
//!
//! `subscribe` and `unsubscribe` are handled here rather than in the method table because they are the
//! only methods whose state is the *connection*: a subscription's lifetime is its socket's, and closing
//! the socket ends it. They appear in the table anyway, refusing with `NOT_SUPPORTED`, so that
//! `hello.methods` can advertise them honestly and a client that calls them over `/rpc` is told why
//! rather than getting "unknown method".
//!
//! **Authority belongs to the credential, not to the connection (#328).** An upgrade is authenticated
//! on its headers before it is accepted (`TransportGate`), and refused with the same status and envelope
//! `/rpc` would give. After that the connection's credential is re-checked before every request it
//! sends, before every notification it is sent and on a timer while it is idle: a revoked or expired
//! credential closes the socket with `4401`, and a reconnect has to authenticate again from scratch.
//! Subscriptions live in the connection's own map, so a subscription id is meaningless on any other
//! connection, and every notification is checked against the principal's current grants before it is
//! written (`Authorizer`).
//!
//! **A device gets one socket (#472, protocol 2.122).** `subscribe` stays refused to a device
//! credential. An enrollment holds one socket at a time: a newer one replaces the older, which is
//! closed with `4409`, so a phone that reconnects after a network change is never locked out by the
//! connection it lost.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http::{HeaderName, HeaderValue, Response, StatusCode, header};
use orrery_auth::audit::AuditTransport;
use orrery_auth::changes::{ChangeFeed, SubscriptionSource};
use orrery_auth::errors::auth_required;
use orrery_auth::guard::SubscribeScope;
use orrery_auth::principal::PrincipalKind;
use orrery_auth::transport::{Admitted, LEGACY_SOCKET_PROTOCOL, SOCKET_PROTOCOL};
use orrery_auth::{Authorizer, MethodContext, MethodTable, Principal, RequestMeta, TransportGate, bind_principal};
use orrery_base::{Json, Promise, Resolver, describe_error, json};
use orrery_coordinator::relay::{CoordinatorRelays, RelayConnection};
use orrery_dashboard::dashboard::invalidations::{
    DashboardInvalidations, DashboardWatch, WATCH_CONGESTED_BYTES, WatchSubscriber,
};
use orrery_dashboard::mobile_watch::{MobileWatch, MobileWatchEnd, MobileWatchOptions};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::envelope::{NotificationMessage, RequestId, RequestMessage, ResponseMessage};
use orrery_protocol::errors::{ProtocolOnlyErrorCode, protocol_error, wire_error};
use orrery_protocol::generated::coordinator_relay::{
    COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA, COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA,
};
use orrery_protocol::generated::dashboard::{
    DASHBOARD_INVALIDATED, DASHBOARD_WATCH_METHOD, DASHBOARD_WATCH_PARAMS_SCHEMA, DashboardInvalidatedParams,
};
use orrery_protocol::subscriptions::{
    SOCKET_PATH, SUBSCRIBE_METHOD, SUBSCRIBE_PARAMS_SCHEMA, SubscribeParams, UNSUBSCRIBE_METHOD,
    UNSUBSCRIBE_PARAMS_SCHEMA, UnsubscribeParams,
};
use orrery_protocol::{
    COORDINATOR_RELAY_OFFER_METHOD, COORDINATOR_RELAY_RESULT_METHOD, MOBILE_CLOSE_CODES, MOBILE_WATCH_METHOD, Message,
    parse_message,
};
use orrery_ui::peers_model::PeersModel;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::change_feeds::{Viewer, change_feeds, lapsed_inputs};
use crate::http::{HttpRequest, Reply, full_body, send_json};
use crate::methods::{MethodSources, Mobile};
use crate::server::dispatch::{dispatch_request, fail, fail_unasked, published, refusal_of, succeed};
use crate::subscriptions::{Subscription, SubscriptionOptions};
use crate::ws::{BadHandshake, WebSocket, read_handshake, serve};

/// Close code for a connection whose credential stopped being valid. Application range, after HTTP 401.
pub const CLOSE_AUTH_INVALID: u16 = 4401;
/// WebSocket's own code for a server that met something it could not handle.
const CLOSE_FAILED: u16 = 1011;

pub struct SocketOptions {
    pub methods: Rc<MethodTable>,
    pub ctx: MethodContext,
    /// The engine feed subscriptions read from. Without it there is no socket.
    pub source: Rc<dyn SubscriptionSource>,
    /// Authenticates each upgrade and re-checks the credential behind each connection.
    pub gate: Rc<TransportGate>,
    /// Authorizes each request and each notification.
    pub authorizer: Rc<Authorizer>,
    /// The daemon's models: what a store-wide subscriber hears beside the runs, and the app relays
    /// (#1903), which a connection may offer itself as one of.
    pub models: Rc<MethodSources>,
    /// The dashboard's watchers (#2007), present only while the `daemon-dashboard` flag is on. Without
    /// it `dashboard.watch` is not answered here, whatever the table holds.
    pub dashboard_watches: Option<Rc<DashboardInvalidations>>,
    /// The waiting dashboard sign-ins (#2018, 2.106), which a store-wide subscriber hears only where
    /// `pending` is answered.
    pub dashboard_sign_ins: Option<ChangeFeed>,
    /// Overridable so a test can close the agent-output batch window by hand.
    pub batch_ms: Option<u64>,
    /// The least time between two invalidations of one phone's feed (#472), for a test.
    pub mobile_interval_ms: Option<u64>,
}

/// Subscription ids are opaque to a client; a counter is enough and reads well in a log.
static NEXT_SUBSCRIPTION_ID: AtomicU64 = AtomicU64::new(1);

/// The WebSocket endpoint of one listener.
pub struct SocketEndpoint {
    opts: SocketOptions,
    next: Cell<u64>,
    open: RefCell<HashMap<u64, Open>>,
    /// The one socket each enrollment holds.
    devices: RefCell<HashMap<String, Weak<Connection>>>,
    /// The daemon is closing: no upgrade is taken any more.
    closed: Cell<bool>,
}

struct Open {
    connection: Rc<Connection>,
    task: JoinHandle<()>,
}

impl SocketEndpoint {
    pub fn new(opts: SocketOptions) -> Rc<Self> {
        Rc::new(SocketEndpoint {
            opts,
            next: Cell::new(0),
            open: RefCell::default(),
            devices: RefCell::default(),
            closed: Cell::new(false),
        })
    }

    /// Node's `upgrade` event.
    pub fn upgrade(self: &Rc<Self>, request: HttpRequest) -> Reply {
        // One path only: an upgrade anywhere else is a client's mistake, and answering it would mean
        // guessing what it wanted.
        let ours = !self.closed.get() && request.head.path() == SOCKET_PATH;
        let Some(upgrade) = request.upgrade.filter(|_| ours) else {
            return Reply::Destroy;
        };
        let admitted = match self.opts.gate.admit(&request.head, AuditTransport::Socket) {
            Ok(admitted) => admitted,
            Err(refused) => {
                // Refused before the handshake: no connection exists, so nothing can be pushed on one.
                // The status and envelope are the ones `/rpc` gives for the same refusal.
                let mut refusal = refusal_of(&refused);
                refusal.headers.push(("connection", "close".to_owned()));
                return send_json(refusal.status, &refusal.body, &refusal.headers).into();
            }
        };
        let handshake = match read_handshake(&request.head) {
            Ok(handshake) => handshake,
            Err(bad) => return bad_handshake(bad).into(),
        };
        // Select `orrery.v1` when it is offered (or, until the next protocol major, its name from before
        // the rename), and never anything else: in particular never the `orrery.bearer.*` protocol, which
        // would echo the token back in a response header.
        let offered = |name: &&str| handshake.protocols.iter().any(|offered| offered == name);
        let protocol = [SOCKET_PROTOCOL, LEGACY_SOCKET_PROTOCOL].into_iter().find(offered);

        let (socket, outbox) = WebSocket::new();
        let connection = Connection::open(self.clone(), admitted, socket.clone());
        let id = self.next.get();
        self.next.set(id + 1);
        let task = orrery_base::spawn({
            let (endpoint, connection) = (self.clone(), connection.clone());
            async move {
                if let Ok(upgraded) = upgrade.await {
                    connection.supersede();
                    let receiver = connection.clone();
                    serve(upgraded, &socket, outbox, move |text| receiver.receive(&text)).await;
                }
                endpoint.open.borrow_mut().remove(&id);
                connection.closed();
            }
        });
        self.open.borrow_mut().insert(id, Open { connection, task });
        switching_protocols(&handshake.accept, protocol).into()
    }

    /// Take no connection from here on: `server.off("upgrade")`. A request that was let in before may
    /// still ask for one, and nobody would close it.
    pub fn detach(&self) {
        self.closed.set(true);
    }

    /// Close every open connection at once, and take no other. An upgraded connection is not one of the
    /// server's any more, so `DaemonHandle::close` calls this beside closing the server.
    pub async fn close(&self) {
        self.detach();
        let open: Vec<_> = self.open.take().into_values().collect();
        // All of them before the first wait: what is still being answered finds its connection closed.
        for Open { connection, task } in &open {
            task.abort();
            connection.closed();
        }
        for Open { task, .. } in open {
            // It ends as cancelled, unless it had ended before.
            let _ = task.await;
        }
    }
}

fn switching_protocols(accept: &str, protocol: Option<&'static str>) -> Response<crate::http::HttpBody> {
    let mut response = Response::new(full_body(""));
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    if let Ok(accept) = HeaderValue::from_str(accept) {
        headers.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    }
    if let Some(protocol) = protocol {
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(protocol));
    }
    response
}

fn bad_handshake(bad: BadHandshake) -> Response<crate::http::HttpBody> {
    let mut response = Response::new(full_body(bad.message));
    *response.status_mut() = StatusCode::from_u16(bad.status).unwrap_or(StatusCode::BAD_REQUEST);
    let headers = response.headers_mut();
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
    if let Some((name, value)) = bad.header {
        headers.insert(HeaderName::from_static(name), HeaderValue::from_static(value));
    }
    response
}

/// One authenticated connection.
struct Connection {
    endpoint: Rc<SocketEndpoint>,
    socket: WebSocket,
    credential_id: Option<String>,
    meta: RequestMeta,
    enrollment_id: Option<String>,
    relay: Rc<dyn RelayConnection>,
    /// `None` once this connection has ended, for whatever reason: nothing is sent after that.
    principal: RefCell<Option<Principal>>,
    subscriptions: RefCell<HashMap<String, Rc<Subscription>>>,
    revalidating: RefCell<Option<JoinHandle<()>>>,
    /// This connection's one dashboard watch (#2007).
    watch: RefCell<Option<DashboardWatch>>,
    /// This connection's one phone feed (#472).
    mobile_watch: RefCell<Option<Rc<MobileWatch>>>,
}

impl Connection {
    fn open(endpoint: Rc<SocketEndpoint>, admitted: Admitted, socket: WebSocket) -> Rc<Self> {
        let revalidate = Duration::from_millis(endpoint.opts.gate.revalidate_ms().max(1));
        let enrollment_id = admitted
            .principal
            .device
            .as_ref()
            .map(|device| device.enrollment_id.clone());
        let connection = Rc::new_cyclic(|connection: &Weak<Connection>| Connection {
            relay: Rc::new(RelayEnd(connection.clone())),
            endpoint,
            socket,
            credential_id: admitted.credential_id,
            meta: admitted.meta,
            enrollment_id,
            principal: RefCell::new(Some(admitted.principal)),
            subscriptions: RefCell::default(),
            revalidating: RefCell::default(),
            watch: RefCell::default(),
            mobile_watch: RefCell::default(),
        });
        // An idle connection is re-checked on the interval, and so are its feeds: a dashboard watch whose
        // grants changed ends then, not at its next frame, and so does the feed of a revoked phone.
        let idle = Rc::downgrade(&connection);
        let timer = orrery_base::spawn(async move {
            loop {
                tokio::time::sleep(revalidate).await;
                let Some(connection) = idle.upgrade() else { return };
                if connection.current().is_none() {
                    return;
                }
                let mobile = connection.mobile_watch.borrow().clone();
                if let Some(watch) = mobile {
                    watch.check();
                }
                if let Some(watch) = connection.dashboard_watch() {
                    watch.check();
                }
            }
        });
        *connection.revalidating.borrow_mut() = Some(timer);
        connection
    }

    /// One socket per enrollment: the newer connection wins, and the older one is closed. Not before the
    /// newer one stands: a handshake whose client has gone takes nobody's place.
    fn supersede(self: &Rc<Self>) {
        let Some(enrollment_id) = &self.enrollment_id else {
            return;
        };
        let newer = Rc::downgrade(self);
        let older = self.endpoint.devices.borrow_mut().insert(enrollment_id.clone(), newer);
        if let Some(older) = older.and_then(|older| older.upgrade()) {
            older.end(close_code(MOBILE_CLOSE_CODES.superseded), "MOBILE_SUPERSEDED");
        }
    }

    fn send(&self, text: impl FnOnce() -> Json) {
        if self.socket.is_open() {
            self.socket.send(stringify(&text()));
        }
    }

    fn respond(&self, message: &ResponseMessage) {
        self.send(|| to_value(message));
    }

    fn notify(&self, message: &NotificationMessage) {
        self.send(|| to_value(message));
    }

    fn refuse(&self, id: RequestId, code: ProtocolOnlyErrorCode, message: impl Into<String>) {
        self.respond(&fail(id, protocol_error(code, message, None)));
    }

    fn stop_all(&self) {
        let subscriptions = self.subscriptions.take();
        for subscription in subscriptions.values() {
            subscription.stop();
        }
        if let Some(watch) = self.mobile_watch.take() {
            watch.stop();
        }
        if let Some(watch) = self.watch.take() {
            watch.close();
        }
        // An app relay (#1903) ends with the connection, or with its credential.
        if let Some(relays) = &self.endpoint.opts.models.coordinator_relays {
            relays.closed(&self.relay);
        }
        if let Some(timer) = self.revalidating.take() {
            timer.abort();
        }
    }

    /// End this connection. Nothing is sent after it.
    fn end(&self, code: u16, reason: &'static str) {
        self.principal.take();
        self.stop_all();
        self.socket.close(code, reason);
    }

    /// The principal as of now - with any change to its grants - or `None` once its credential has been
    /// revoked or has expired, in which case the connection is closed and every subscription on it
    /// stopped before anything else is sent.
    fn current(&self) -> Option<Principal> {
        let principal = self.principal.borrow().clone()?;
        match self.endpoint.opts.gate.current(self.credential_id.as_deref()) {
            Ok(now) => {
                *self.principal.borrow_mut() = Some(now.clone());
                Some(now)
            }
            Err(refused) => {
                let authorizer = &self.endpoint.opts.authorizer;
                authorizer.connection_closed(&principal, &self.meta, refused.reason.as_str());
                self.end(CLOSE_AUTH_INVALID, "AUTH_INVALID");
                None
            }
        }
    }

    /// The connection has ended.
    fn closed(self: &Rc<Self>) {
        self.socket.terminate();
        self.stop_all();
        if let Some(enrollment_id) = &self.enrollment_id {
            let mut devices = self.endpoint.devices.borrow_mut();
            let mine = devices
                .get(enrollment_id)
                .is_some_and(|held| std::ptr::eq(held.as_ptr(), Rc::as_ptr(self)));
            if mine {
                devices.remove(enrollment_id);
            }
        }
    }

    fn receive(self: &Rc<Self>, text: &str) {
        let Some(who) = self.current() else { return };
        let not_a_request = |message: &str| {
            let error = protocol_error(ProtocolOnlyErrorCode::ProtocolMessage, message, None);
            self.respond(&fail_unasked(error));
        };
        // Not a request: the daemon has nothing to answer, and answering id 0 is what the HTTP path does
        // for the same case.
        let request = match parse_message(text) {
            None => return not_a_request("not a protocol message"),
            Some(Message::Request(request)) => request,
            Some(other) => return not_a_request(&format!("expected a request, got a {}", other.kind())),
        };
        // The operation grant, before params are parsed - including for the two socket methods.
        let method = request.method.as_str();
        let opts = &self.endpoint.opts;
        // `dashboard.watch` is answered only by a daemon whose table holds it and that keeps watchers: with
        // the `daemon-dashboard` flag off neither is so, and it is refused like any method the table lacks.
        let watches = opts
            .dashboard_watches
            .clone()
            .filter(|_| method == DASHBOARD_WATCH_METHOD && opts.methods.contains_key(method));
        let answered = match method {
            SUBSCRIBE_METHOD | UNSUBSCRIBE_METHOD => true,
            DASHBOARD_WATCH_METHOD => watches.is_some(),
            _ => opts.methods.contains_key(method),
        };
        if let Err(refusal) = opts.authorizer.check_operation(&who, method, answered, &self.meta) {
            return self.respond(&fail(request.id, wire_error(&refusal)));
        }
        if let Some(mobile) = opts.models.mobile.as_ref().filter(|_| method == MOBILE_WATCH_METHOD) {
            return self.watch_mobile(mobile, who, request);
        }
        if let Some(watches) = watches {
            return self.watch_dashboard(&watches, who, request);
        }
        // The app relay (#1903, 2.90): the connection's own, answered only where the table holds it.
        let relays = opts
            .models
            .coordinator_relays
            .clone()
            .filter(|_| opts.methods.contains_key(method));
        match (method, relays) {
            (COORDINATOR_RELAY_OFFER_METHOD, Some(relays)) => {
                orrery_base::spawn(self.clone().offer_relay(relays, who, request));
            }
            (COORDINATOR_RELAY_RESULT_METHOD, Some(relays)) => self.relay_result(&relays, request),
            (UNSUBSCRIBE_METHOD, _) => self.unsubscribe(request),
            (SUBSCRIBE_METHOD, _) => {
                orrery_base::spawn(self.clone().subscribe(who, request));
            }
            _ => {
                orrery_base::spawn(self.clone().call(who, request));
            }
        }
    }

    /// `mobile.watch`: who is asking, the rate limit and the parameters, all before anything is attached.
    fn watch_mobile(self: &Rc<Self>, mobile: &Mobile, who: Principal, request: RequestMessage) {
        let authority = mobile.authority.bound(Some(who));
        let admitted = match mobile.facade.watch(&params_of(&request), &authority) {
            Ok(admitted) => admitted,
            Err(refused) => return self.respond(&fail(request.id, wire_error(&refused))),
        };
        if !self.socket.is_open() || self.current().is_none() {
            return;
        }
        // One feed per connection: a second call answers the same and starts nothing.
        if self.mobile_watch.borrow().is_none() {
            let opts = &self.endpoint.opts;
            let (sending, ending) = (Rc::downgrade(self), Rc::downgrade(self));
            let watch = MobileWatch::new(MobileWatchOptions {
                source: opts.source.clone(),
                live_inputs: opts.models.live_inputs.clone(),
                authority,
                check: opts.authorizer.clone(),
                send: Rc::new(move |message| {
                    if let Some(connection) = sending.upgrade() {
                        connection.notify(&message);
                    }
                }),
                on_ended: Rc::new(move |reason| {
                    let Some(connection) = ending.upgrade() else { return };
                    // A dead credential is `current`'s to close, with 4401 like any other socket.
                    if connection.current().is_none() {
                        return;
                    }
                    match reason {
                        MobileWatchEnd::Forbidden => {
                            connection.end(close_code(MOBILE_CLOSE_CODES.forbidden), "AUTH_FORBIDDEN");
                        }
                        MobileWatchEnd::Failed => connection.end(CLOSE_FAILED, "MOBILE_UNAVAILABLE"),
                    }
                }),
                interval_ms: opts.mobile_interval_ms.and_then(|ms| i64::try_from(ms).ok()),
            });
            // Attached in this turn, before the answer: a change after the answer is heard.
            watch.start(admitted.viewer);
            self.mobile_watch.replace(Some(Rc::new(watch)));
        }
        self.respond(&succeed(request.id, to_value(&admitted.result)));
    }

    fn dashboard_watch(&self) -> Option<DashboardWatch> {
        self.watch.borrow().clone().filter(|watch| !watch.closed())
    }

    fn watch_dashboard(self: &Rc<Self>, watches: &DashboardInvalidations, who: Principal, request: RequestMessage) {
        if DASHBOARD_WATCH_PARAMS_SCHEMA.safe_parse(&params_of(&request)).is_err() {
            let message = format!("invalid params for '{DASHBOARD_WATCH_METHOD}'");
            return self.refuse(request.id, ProtocolOnlyErrorCode::ProtocolMessage, message);
        }
        // The dashboard answers a credential, as its reads do: a caller that is not one has no grants to
        // hold an invalidation to.
        let credential_id = who.credential_id.clone().filter(|id| !id.is_empty());
        let Some(credential_id) = credential_id.filter(|_| who.kind == PrincipalKind::Credential) else {
            return self.respond(&fail(request.id, wire_error(&auth_required())));
        };
        // One watch a connection: asking again answers the same and starts no second one.
        if self.dashboard_watch().is_none() {
            let subscriber = Rc::new(DashboardSubscriber {
                connection: Rc::downgrade(self),
                credential_id,
            });
            match watches.watch(subscriber, Rc::new(who)) {
                Ok(watch) => {
                    self.watch.replace(Some(watch));
                }
                Err(limit) => {
                    let details = [("retryable", json!(true)), ("limit", to_value(&limit))];
                    let details = details.map(|(name, value)| (name.to_owned(), value));
                    let error = protocol_error(
                        ProtocolOnlyErrorCode::WatchLimited,
                        "too many dashboard watches; try again shortly",
                        Some(details.into_iter().collect()),
                    );
                    return self.respond(&fail(request.id, error));
                }
            }
        }
        self.respond(&succeed(request.id, to_value(&watches.describe())));
    }

    async fn offer_relay(self: Rc<Self>, relays: CoordinatorRelays, who: Principal, request: RequestMessage) {
        let Ok(params) = COORDINATOR_RELAY_OFFER_PARAMS_SCHEMA.read(&params_of(&request)) else {
            let message = format!("invalid params for '{COORDINATOR_RELAY_OFFER_METHOD}'");
            return self.refuse(request.id, ProtocolOnlyErrorCode::ProtocolMessage, message);
        };
        match relays.offer(&self.relay, &who, &params).await {
            // The connection may have closed, or its credential lapsed, while the offer was made.
            Ok(_) if !self.socket.is_open() || self.current().is_none() => relays.closed(&self.relay),
            Ok(result) => self.respond(&succeed(request.id, to_value(&result))),
            Err(error) => self.respond(&fail(request.id, wire_error(&error))),
        }
    }

    fn relay_result(&self, relays: &CoordinatorRelays, request: RequestMessage) {
        let Ok(params) = COORDINATOR_RELAY_RESULT_PARAMS_SCHEMA.read(&params_of(&request)) else {
            let message = format!("invalid params for '{COORDINATOR_RELAY_RESULT_METHOD}'");
            return self.refuse(request.id, ProtocolOnlyErrorCode::ProtocolMessage, message);
        };
        let result = relays.result(&self.relay, &params);
        self.respond(&succeed(request.id, to_value(&result)));
    }

    async fn call(self: Rc<Self>, who: Principal, request: RequestMessage) {
        let opts = &self.endpoint.opts;
        let ctx = bind_principal(&opts.ctx, who, self.meta.clone());
        let answer = dispatch_request(request, &opts.methods, ctx.clone(), None).await;
        if self.socket.is_open() {
            self.respond(&published(&ctx, answer));
        }
    }

    fn unsubscribe(&self, request: RequestMessage) {
        let Ok(params) = UNSUBSCRIBE_PARAMS_SCHEMA.read::<UnsubscribeParams>(&params_of(&request)) else {
            let message = format!("invalid params for '{UNSUBSCRIBE_METHOD}'");
            return self.refuse(request.id, ProtocolOnlyErrorCode::ProtocolMessage, message);
        };
        let subscription = self.subscriptions.borrow_mut().remove(&params.subscription_id);
        if let Some(subscription) = &subscription {
            subscription.stop();
        }
        self.respond(&succeed(request.id, json!({ "stopped": subscription.is_some() })));
    }

    async fn subscribe(self: Rc<Self>, who: Principal, request: RequestMessage) {
        let opts = &self.endpoint.opts;
        let Ok(params) = SUBSCRIBE_PARAMS_SCHEMA.read::<SubscribeParams>(&params_of(&request)) else {
            let message = format!("invalid params for '{SUBSCRIBE_METHOD}'");
            return self.refuse(request.id, ProtocolOnlyErrorCode::ProtocolMessage, message);
        };
        let scope = opts
            .authorizer
            .subscribe_scope(&who, params.run_id.as_deref(), &self.meta)
            .await;
        let scope = match scope {
            Ok(scope) => scope,
            Err(refusal) => return self.respond(&fail(request.id, wire_error(&refusal))),
        };
        // A run this caller cannot see gets what a run that does not exist gets: a subscription that
        // replays nothing and delivers nothing.
        let silent = scope == SubscribeScope::Silent;
        let params = SubscribeParams {
            since: params.since.filter(|_| !silent),
            ..params
        };
        let gated = self.clone().gated(silent);
        let connection = Rc::downgrade(&self);
        let viewer: Viewer = Rc::new(move || connection.upgrade()?.current());
        let id = format!("sub-{}", NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed));
        let subscription = Subscription::new(SubscriptionOptions {
            id: id.clone(),
            params,
            source: opts.source.clone(),
            send: Rc::new({
                let gated = gated.clone();
                move |message| {
                    // The queue ends with the runtime, and then nobody listens.
                    let _ = gated.send(Frame::Notification(message));
                }
            }),
            changes: change_feeds(&opts.models, &viewer, opts.dashboard_sign_ins.as_ref()),
            // Peer collaboration's invalidations (#377), present only with the flag on. Each frame names a
            // root run and is gated like a run notification.
            peers: opts.models.peers.as_ref().map(PeersModel::changes),
            live_inputs: opts.models.live_inputs.clone().map(lapsed_inputs),
            batch_ms: opts.batch_ms,
        });
        // Authorization may have outlived the connection or its credential. Keep this lifecycle check
        // synchronous with registration and the start that attaches listeners.
        if !self.socket.is_open() || self.current().is_none() {
            return;
        }
        self.subscriptions.borrow_mut().insert(id.clone(), subscription.clone());
        match subscription.start().await {
            Ok(replayed) => {
                // The replay's frames go out before the answer that counts them, as they always did.
                let (delivered, reached) = Promise::with_resolver();
                if gated.send(Frame::Reached(reached)).is_ok() {
                    delivered.await;
                }
                self.respond(&succeed(
                    request.id,
                    json!({ "subscriptionId": id, "replayed": replayed }),
                ));
            }
            Err(error) => {
                self.subscriptions.borrow_mut().remove(&id);
                subscription.stop();
                self.respond(&fail(request.id, describe_error(&error).into()));
            }
        }
    }

    /// A queue to this connection on which every frame passes the gate in order: the check is
    /// asynchronous (a run's root may have to be read), so frames queue behind one another rather than
    /// racing.
    fn gated(self: Rc<Self>, silent: bool) -> UnboundedSender<Frame> {
        let (queue, mut frames) = unbounded_channel();
        orrery_base::spawn(async move {
            while let Some(frame) = frames.recv().await {
                match frame {
                    Frame::Reached(reached) => reached.resolve(()),
                    Frame::Notification(message) if !silent => {
                        self.deliver(message).await;
                        // The subscriptions of a connection take turns, as the promises of the TypeScript do.
                        orrery_base::next_turn().await;
                    }
                    Frame::Notification(_) => {}
                }
            }
        });
        queue
    }

    async fn deliver(&self, message: NotificationMessage) {
        let Some(now) = self.current() else { return };
        let params = message.params.unwrap_or_default();
        let authorizer = &self.endpoint.opts.authorizer;
        // A check that fails passes nothing on.
        if let Ok(Some(projected)) = authorizer.project_notification(&now, &message.method, &params).await {
            self.notify(&NotificationMessage {
                params: Some(projected.into_owned()),
                method: message.method,
            });
        }
    }
}

/// A connection as an app relay (#1903, 2.90): calls go down it as notifications, and the relay asks
/// `current` before each, so a revoked or expired credential ends the relay with the connection.
struct RelayEnd(Weak<Connection>);

impl RelayConnection for RelayEnd {
    fn send(&self, message: NotificationMessage) -> bool {
        let Some(connection) = self.0.upgrade().filter(|connection| connection.socket.is_open()) else {
            return false;
        };
        connection.notify(&message);
        true
    }

    fn current(&self) -> Option<Principal> {
        self.0.upgrade()?.current()
    }
}

/// A connection as the dashboard's watchers see it (#2007).
struct DashboardSubscriber {
    connection: Weak<Connection>,
    credential_id: String,
}

impl WatchSubscriber for DashboardSubscriber {
    fn credential_id(&self) -> &str {
        &self.credential_id
    }

    /// Read before every frame. A credential that is no longer good closes the connection here, which
    /// ends the watch with every subscription on it.
    fn current(&self) -> Option<Rc<Principal>> {
        self.connection.upgrade()?.current().map(Rc::new)
    }

    fn send(&self, params: &DashboardInvalidatedParams) {
        let Some(connection) = self.connection.upgrade() else {
            return;
        };
        connection
            .send(|| json!({ "kind": "notification", "method": DASHBOARD_INVALIDATED, "params": to_value(params) }));
    }

    fn congested(&self) -> bool {
        let connection = self.connection.upgrade();
        connection.is_some_and(|connection| connection.socket.buffered_bytes() > WATCH_CONGESTED_BYTES)
    }
}

enum Frame {
    Notification(NotificationMessage),
    /// Every frame before this one has been delivered.
    Reached(Resolver<()>),
}

fn close_code(code: i64) -> u16 {
    u16::try_from(code).unwrap_or(CLOSE_FAILED)
}

/// `msg.params ?? {}`.
fn params_of(request: &RequestMessage) -> Json {
    match &request.params {
        None | Some(Json::Null) => json!({}),
        Some(params) => params.clone(),
    }
}
