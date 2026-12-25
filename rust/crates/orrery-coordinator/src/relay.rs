//! The app relay (#1903, protocol 2.90; incubating flag `coordinator`), on the coordinator's daemon: a
//! desktop app's connection that carries the coordinator's calls to the app's bundled daemon, which no
//! daemon can dial (loopback only, gone when the app quits). coordinator-relay.ts in the protocol has
//! the wire; this is what the daemon holds and checks.
//!
//! A relay is a linked daemon (`link: "relay"`) reached through a connection instead of a pinned ssh
//! route, and it is held to the same rules, so it never widens what a dialled link may do:
//!
//! - Owned (ADR 0014, #1899). A relay belongs to the principal whose credential offered it, as a
//!   dialled link belongs to whoever enrolled it: only that person's coordinator threads may use it, it
//!   is listed only to them, and its id is offered to nobody else. Another person's app cannot take an
//!   id that is relayed already.
//! - Bound, and checked before every call (the binding recheck dialled links have). The relay must
//!   still be the one offered (same connection, same offer), the offering credential still good (the
//!   socket's own check, which closes the connection when it is not) and still holding
//!   `coordinator.use`, its principal the thread's owner, and this workspace the one the offer was
//!   answered for. If any of that changed, nothing is sent. The workspace is read first; everything
//!   else is checked synchronously in the same tick as the write, so a grant that lapses or narrows
//!   while the workspace is read stops the call. A result is accepted only after the same synchronous
//!   check: an answer that arrives after the authority changed is refused, never used.
//! - Verified on every session. A session asks `hello` and `operator.discover` through the relay
//!   first, with the dialled link's checks (`coordinator_handshake`): the offered workspace, a protocol
//!   this daemon reaches, the principal `coordinator-<this workspace id>` and exactly the `coordinator`
//!   preset's reads; then the store discovery names must be the offered one, instance included. So the
//!   app carries a coordinator credential the bundled daemon issued, never the person's own, or nothing
//!   is used.
//! - Carries only `COORDINATOR_RELAY_METHODS`. Any other method is refused here before it is sent,
//!   whatever the gateway asked; the app refuses it too. The one other thing it carries is a start
//!   request (`COORDINATOR_RELAY_START`, part 2), only through a session's `start`, never `call`: it
//!   asks the person in the app, for the offered store only, for this workspace's thread and action,
//!   and expires in the app before this daemon stops waiting for it (`start_wait_ms`).
//! - Fail closed and honest. A call with no result in `timeout_ms`, or a relay whose connection closes
//!   or is withdrawn, is lost (`RemoteUnreachable`, so the gateway says whether it was sent); a refusal
//!   the app relays is a `RemoteFault` with the bundled daemon's code, and its text is never shown.
//!   Nothing is guessed from an earlier answer: a list row is `reachable` only after every check passed
//!   on a probe younger than `fresh_ms`, made under the same offer.
//!
//! No listener is added: the relay exists only on a connection the app opened to this daemon.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::errors::auth_forbidden;
use orrery_auth::{Permission, Principal, holds};
use orrery_base::{Clock, ErrorCode, Json, OrreryError, Promise, Resolver, Result, iso_from_ms, json, system_clock};
use orrery_protocol::{
    COORDINATOR_RELAY_CALL, COORDINATOR_RELAY_PENDING_MAX, COORDINATOR_RELAY_START, COORDINATOR_RELAY_START_MARGIN_MS,
    COORDINATOR_RELAY_START_REQUEST_SCHEMA, COORDINATOR_RELAY_START_WAIT_MS, COORDINATOR_RELAYS_PER_PRINCIPAL,
    CoordinatorDaemonView, CoordinatorDaemonViewProblem, CoordinatorDaemonViewProtocol, CoordinatorRelayOfferParams,
    CoordinatorRelayOfferResult, CoordinatorRelayOfferResultRelay, CoordinatorRelayResultParams,
    CoordinatorRelayResultResult, LINKED_DAEMON_VERSION, LinkedDaemonViewLink, NotificationMessage, OperatorTarget,
    relay_carries, relay_id_for,
};
use orrery_sys::crypto::random_uuid;
use tokio::task::AbortHandle;

use crate::linked_daemons::{
    BeforeSend, ExpectedDaemon, Handshake, InSession, LinkedDaemonProblem, LinkedDaemonSession, LinkedSessionCalls,
    LinkedSessionFailure, LinkedStart, LinkedStarts, Refused, WorkspaceId, clip, coordinator_handshake, link_failure,
    linked_daemon_tools, problem,
};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};

/// The connection a relay was offered on, as the socket gives it.
pub trait RelayConnection {
    /// Write one notification on this connection; false when it is no longer open.
    fn send(&self, message: NotificationMessage) -> bool;
    /// The offering principal as of now (its grants as they stand), or `None` once its credential is
    /// not good.
    fn current(&self) -> Option<Principal>;
}

#[derive(Clone)]
pub struct CoordinatorRelaysOptions {
    /// This daemon's workspace id: the relay's credential answers for `coordinator-<it>`.
    pub workspace_id: WorkspaceId,
    /// The ids dialled links hold now (`coordinator.linkedDaemons`): a relay never takes one.
    pub reserved: Rc<dyn Fn() -> Vec<String>>,
    /// How long one call waits for its result. Default 10 s.
    pub timeout_ms: i64,
    /// How long a start request waits for the person's answer in the app. Default
    /// `COORDINATOR_RELAY_START_WAIT_MS`.
    pub start_wait_ms: i64,
    /// A probe this young answers a list again. Default 10 s.
    pub fresh_ms: i64,
    pub clock: Rc<dyn Clock>,
}

impl CoordinatorRelaysOptions {
    pub fn new(workspace_id: WorkspaceId, reserved: Rc<dyn Fn() -> Vec<String>>) -> Self {
        CoordinatorRelaysOptions {
            workspace_id,
            reserved,
            timeout_ms: 10_000,
            start_wait_ms: COORDINATOR_RELAY_START_WAIT_MS,
            fresh_ms: 10_000,
            clock: system_clock(),
        }
    }
}

struct Pending {
    method: String,
    /// The owner of the thread the call was made for.
    owner: String,
    answer: Resolver<Result<Json>>,
    timer: AbortHandle,
}

struct Relay {
    id: String,
    /// This offer, so a relay offered again is never mistaken for the one a probe or call was made under.
    offer: String,
    owner: String,
    name: String,
    target: OperatorTarget,
    /// This daemon's workspace when the offer was answered.
    workspace_id: String,
    principal_id: String,
    connection: Rc<dyn RelayConnection>,
    pending: RefCell<IndexMap<String, Pending>>,
}

#[derive(Clone)]
struct Probe {
    offer: String,
    at: i64,
    found: Option<Handshake>,
    tools: Vec<String>,
    problem: Option<CoordinatorDaemonViewProblem>,
}

struct Relays {
    options: CoordinatorRelaysOptions,
    by_id: RefCell<IndexMap<String, Rc<Relay>>>,
    probes: RefCell<HashMap<String, Probe>>,
    /// When each relay last passed every check, under which offer.
    heard: RefCell<HashMap<String, (String, i64)>>,
}

/// The app relays offered to this daemon. Clones are the same ones.
#[derive(Clone)]
pub struct CoordinatorRelays(Rc<Relays>);

impl CoordinatorRelays {
    pub fn new(options: CoordinatorRelaysOptions) -> Self {
        CoordinatorRelays(Rc::new(Relays {
            options,
            by_id: RefCell::default(),
            probes: RefCell::default(),
            heard: RefCell::default(),
        }))
    }

    /// `coordinator.relay.offer` on `connection` by `principal`: offer this connection as the relay to
    /// the bundled daemon serving `params.target`, or withdraw its relay. One relay a connection; an
    /// offer replaces the connection's earlier one, and the same person's earlier relay to the same
    /// daemon.
    pub async fn offer(
        &self,
        connection: &Rc<dyn RelayConnection>,
        principal: &Principal,
        params: &CoordinatorRelayOfferParams,
    ) -> Result<CoordinatorRelayOfferResult> {
        let relays = &self.0;
        let params = match params {
            CoordinatorRelayOfferParams::Withdraw(_) => {
                if let Some(relay) = relays.of(connection) {
                    relays.end(&relay, "The app withdrew its relay");
                }
                return Ok(CoordinatorRelayOfferResult { relay: None });
            }
            CoordinatorRelayOfferParams::Target(params) => params,
        };
        if !holds(principal, Permission::CoordinatorUse) {
            return Err(auth_forbidden());
        }
        let invalid = |message: String| Err(OrreryError::new(ErrorCode::CoordinatorInvalid, message));
        let workspace_id = (relays.options.workspace_id)().await?;
        if params.target.workspace_id == workspace_id {
            return invalid("a relay to this daemon itself is not a linked daemon".to_owned());
        }
        let id = relay_id_for(&params.target.workspace_id);
        if relays.reserved(&id) {
            return invalid(format!(
                "{id} is a configured linked daemon's id, so it cannot be relayed"
            ));
        }
        let held = relays.get(&id);
        if held.as_ref().is_some_and(|held| held.owner != principal.id) {
            return invalid(format!("another connection already relays to {id}"));
        }
        let own = relays.of(connection);
        let is =
            |relay: &Rc<Relay>, other: &Option<Rc<Relay>>| other.as_ref().is_some_and(|other| Rc::ptr_eq(relay, other));
        let others = relays
            .by_id
            .borrow()
            .values()
            .filter(|relay| relay.owner == principal.id && !is(relay, &held) && !is(relay, &own))
            .count();
        if others >= COORDINATOR_RELAYS_PER_PRINCIPAL as usize {
            return invalid(format!(
                "at most {COORDINATOR_RELAYS_PER_PRINCIPAL} app relays may be offered at once; withdraw one first"
            ));
        }
        if let Some(held) = &held {
            relays.end(held, "The relay was offered again");
        }
        if let Some(own) = &own
            && !is(own, &held)
        {
            relays.end(own, "The connection offered another relay");
        }
        let relay = Rc::new(Relay {
            id: id.clone(),
            offer: random_uuid(),
            owner: principal.id.clone(),
            name: params.name.clone(),
            target: params.target.clone(),
            principal_id: format!("coordinator-{workspace_id}"),
            workspace_id,
            connection: connection.clone(),
            pending: RefCell::default(),
        });
        relays.by_id.borrow_mut().insert(id.clone(), relay.clone());
        Ok(CoordinatorRelayOfferResult {
            relay: Some(CoordinatorRelayOfferResultRelay {
                daemon: id,
                principal_id: relay.principal_id.clone(),
            }),
        })
    }

    /// `coordinator.relay.result` on `connection`: the answer to one call this connection was sent.
    /// Accepted only for a call of this connection's relay that is still waited for.
    pub fn result(
        &self,
        connection: &Rc<dyn RelayConnection>,
        params: &CoordinatorRelayResultParams,
    ) -> CoordinatorRelayResultResult {
        let accepted = |accepted| CoordinatorRelayResultResult { accepted };
        let Some(relay) = self.0.of(connection).filter(|relay| relay.id == params.relay()) else {
            return accepted(false);
        };
        let Some(pending) = relay.pending.borrow_mut().shift_remove(params.call()) else {
            return accepted(false);
        };
        pending.timer.abort();
        // The authority is asked again before the answer is used: one that lapsed or narrowed while the
        // call was out refuses it (the call was sent, so the caller is told so), and nothing it said is used.
        if let Err(refused) = self.0.authorized(&relay, &pending.owner) {
            // The pre-send wording ("nothing was sent") is wrong here: the request went out, and only its
            // answer is discarded.
            pending.answer.resolve(Err(Refused::error(
                refused.reason,
                format!(
                    "The request through the app relay {} was sent, but its answer was discarded because the offering credential's authority changed while it was out.",
                    relay.id
                ),
            )));
            return accepted(false);
        }
        pending.answer.resolve(match params {
            CoordinatorRelayResultParams::Ok(params) => Ok(params.result.clone()),
            CoordinatorRelayResultParams::Error(params) => {
                Err(OrreryError::foreign(RemoteFault::new(pending.method, &params.error)))
            }
        });
        accepted(true)
    }

    /// The connection closed: its relay ends, and every call it was carrying is lost.
    pub fn closed(&self, connection: &Rc<dyn RelayConnection>) {
        if let Some(relay) = self.0.of(connection) {
            self.0.end(&relay, "The app's connection closed");
        }
    }

    /// The relay ids `owner` may name now; none for an unknown owner. Never a dialled link's id.
    pub fn ids(&self, owner: Option<&str>) -> Vec<String> {
        let Some(owner) = owner else {
            return Vec::new();
        };
        self.0.owned(owner).iter().map(|relay| relay.id.clone()).collect()
    }

    /// Whether `id` is a relay offered now (whoever offered it).
    pub fn has(&self, id: &str) -> bool {
        self.0.offered(id).is_some()
    }

    /// Who offered the relay `id`: the only principal whose threads may use it.
    pub fn offered_by(&self, id: &str) -> Option<String> {
        self.0.offered(id).map(|relay| relay.owner.clone())
    }

    /// `owner`'s relays as `coordinator.daemons.list` rows, each probed now or within `fresh_ms`.
    pub async fn list(&self, owner: &str) -> Vec<CoordinatorDaemonView> {
        let rows: Vec<_> = self
            .0
            .owned(owner)
            .into_iter()
            .map(|relay| {
                let relays = self.0.clone();
                Promise::spawn(async move { (relays.row(&relay).await, relay) })
            })
            .collect();
        let mut read = Vec::new();
        for row in rows {
            read.push(row.await);
        }
        // A relay that ended while it was being read (closed, withdrawn, its credential lapsed) has no row.
        read.retain(|(_, relay)| self.0.in_force(relay));
        read.into_iter().map(|(row, _)| row).collect()
    }

    /// A routed call's session through the relay `id`, for a thread owned by `owner`: the binding
    /// checked, then `hello` and discovery through the relay with every check, then `work`. Fails with
    /// [`LinkedSessionFailure`] when the relay is not open, not `owner`'s, refused or lost (`sent` says
    /// whether one of `work`'s calls had been sent); fails as `work` did otherwise.
    pub async fn session<T>(
        &self,
        id: &str,
        owner: &str,
        work: impl AsyncFnOnce(LinkedDaemonSession) -> Result<T>,
    ) -> Result<T> {
        let relays = &self.0;
        let Some(relay) = relays.offered(id) else {
            return Err(LinkedSessionFailure::unsent(
                LinkedDaemonProblem::Unreachable,
                format!(
                    "{id} is an app relay that is not open now: the app is closed, or its relay was switched off. Nothing was sent."
                ),
            ));
        };
        if relay.owner != owner {
            return Err(LinkedSessionFailure::unsent(
                LinkedDaemonProblem::NotEnrolled,
                format!(
                    "{id} is relayed by another person's app; only their coordinator threads may use it. Nothing was sent."
                ),
            ));
        }
        let sent = Rc::new(Cell::new(false));
        let asked = async {
            let Handshake { hello, discovery } = relays.verify(&relay, owner).await?;
            relays.hear(&relay, relays.options.clock.now());
            work(LinkedDaemonSession {
                id: id.to_owned(),
                name: relay.name.clone(),
                target: discovery.target.clone(),
                tools: linked_daemon_tools(hello.methods.as_deref(), &discovery),
                methods: hello.methods.unwrap_or_default(),
                discovery,
                calls: Rc::new(RelayedCalls {
                    relays: relays.clone(),
                    relay: relay.clone(),
                    owner: owner.to_owned(),
                    sent: sent.clone(),
                }),
            })
            .await
            .map_err(|error| OrreryError::foreign(InSession(error)))
        }
        .await;
        asked.map_err(|error| {
            let inner = match error.downcast_ref::<InSession>() {
                Some(InSession(inner)) => inner.clone(),
                None => link_failure(id, error),
            };
            let heard = || relays.heard_at(&relay).map(iso_from_ms);
            if inner.downcast_ref::<LinkedSessionFailure>().is_some() {
                inner
            } else if let Some(refused) = inner.downcast_ref::<Refused>() {
                OrreryError::foreign(LinkedSessionFailure {
                    reason: refused.reason,
                    message: clip(&refused.message, 500),
                    sent: sent.get(),
                    last_heard_at: heard(),
                })
            } else if inner.downcast_ref::<RemoteUnreachable>().is_some() && !sent.get() {
                OrreryError::foreign(LinkedSessionFailure {
                    reason: LinkedDaemonProblem::Unreachable,
                    message: format!(
                        "The app relay {id} closed or did not answer before the call was sent; nothing was sent."
                    ),
                    sent: false,
                    last_heard_at: heard(),
                })
            } else {
                inner
            }
        })
    }
}

/// The calls of a routed session through a relay.
struct RelayedCalls {
    relays: Rc<Relays>,
    relay: Rc<Relay>,
    owner: String,
    sent: Rc<Cell<bool>>,
}

impl RelayedCalls {
    /// Asks the caller's own last check, then counts the call as sent.
    fn on_send(&self, before_send: Option<BeforeSend>) -> BeforeSend {
        let sent = self.sent.clone();
        Box::new(move || {
            if let Some(before_send) = before_send {
                before_send()?;
            }
            sent.set(true);
            Ok(())
        })
    }
}

#[async_trait(?Send)]
impl LinkedSessionCalls for RelayedCalls {
    async fn call(&self, method: &str, params: Json, before_send: Option<BeforeSend>) -> Result<Json> {
        let on_send = self.on_send(before_send);
        self.relays
            .call(&self.relay, &self.owner, method, params, on_send)
            .await
    }

    fn starts(&self) -> Option<&dyn LinkedStarts> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl LinkedStarts for RelayedCalls {
    async fn start(&self, request: LinkedStart) -> Result<Json> {
        let on_send = self.on_send(None);
        self.relays.start(&self.relay, &self.owner, request, on_send).await
    }
}

impl Relays {
    fn get(&self, id: &str) -> Option<Rc<Relay>> {
        self.by_id.borrow().get(id).cloned()
    }

    /// The relay offered on `connection`.
    fn of(&self, connection: &Rc<dyn RelayConnection>) -> Option<Rc<Relay>> {
        let relays = self.by_id.borrow();
        relays
            .values()
            .find(|relay| std::ptr::addr_eq(Rc::as_ptr(&relay.connection), Rc::as_ptr(connection)))
            .cloned()
    }

    fn reserved(&self, id: &str) -> bool {
        (self.options.reserved)().iter().any(|reserved| reserved == id)
    }

    fn offered(&self, id: &str) -> Option<Rc<Relay>> {
        self.get(id).filter(|_| !self.reserved(id))
    }

    fn owned(&self, owner: &str) -> Vec<Rc<Relay>> {
        let reserved = (self.options.reserved)();
        let relays = self.by_id.borrow();
        relays
            .values()
            .filter(|relay| relay.owner == owner && !reserved.contains(&relay.id))
            .cloned()
            .collect()
    }

    /// Whether `relay` is still the one offered under its id.
    fn in_force(&self, relay: &Rc<Relay>) -> bool {
        self.get(&relay.id).is_some_and(|now| Rc::ptr_eq(&now, relay))
    }

    fn hear(&self, relay: &Relay, at: i64) {
        self.heard
            .borrow_mut()
            .insert(relay.id.clone(), (relay.offer.clone(), at));
    }

    /// When the relay last passed every check under its offer, if it ever has.
    fn heard_at(&self, relay: &Relay) -> Option<i64> {
        self.heard
            .borrow()
            .get(&relay.id)
            .filter(|(offer, _)| *offer == relay.offer)
            .map(|(_, at)| *at)
    }

    /// End a relay: it is no longer offered, and every call it was carrying is lost.
    fn end(&self, relay: &Rc<Relay>, why: &str) {
        if self.in_force(relay) {
            self.by_id.borrow_mut().shift_remove(&relay.id);
        }
        self.probes.borrow_mut().remove(&relay.id);
        for (_, pending) in relay.pending.take() {
            pending.timer.abort();
            pending.answer.resolve(Err(OrreryError::foreign(RemoteUnreachable::new(
                pending.method,
                OrreryError::plain(why),
            ))));
        }
    }

    /// Whether `relay` is still the one in force, for a thread owned by `owner`: the offer in force, the
    /// offering credential still good (when it is not, the relay ends), its principal still the offerer
    /// and the thread's owner, and still holding `coordinator.use`. Synchronous, so it is asked in the
    /// same tick as the write it guards: nothing can change between this answer and the call going out.
    fn authorized(&self, relay: &Rc<Relay>, owner: &str) -> Result<(), Refused> {
        let refuse = |reason, message| Err(Refused { reason, message });
        if !self.in_force(relay) || self.reserved(&relay.id) {
            return refuse(
                LinkedDaemonProblem::Unreachable,
                format!(
                    "The app relay {} is no longer the one offered; nothing was sent.",
                    relay.id
                ),
            );
        }
        let Some(now) = relay.connection.current() else {
            self.end(relay, "The offering credential is no longer good");
            return refuse(
                LinkedDaemonProblem::Unreachable,
                format!(
                    "The app relay {}'s offering credential is no longer good, so the relay ended; nothing was sent.",
                    relay.id
                ),
            );
        };
        if now.id != relay.owner || owner != relay.owner || !holds(&now, Permission::CoordinatorUse) {
            return refuse(
                LinkedDaemonProblem::AuthorityChanged,
                format!(
                    "The app relay {}'s offering credential no longer allows this thread to use it; nothing was sent.",
                    relay.id
                ),
            );
        }
        Ok(())
    }

    /// Whether this workspace is still the one `relay` was offered under (asked before the synchronous
    /// check).
    async fn same_workspace(&self, relay: &Relay) -> bool {
        (self.options.workspace_id)()
            .await
            .is_ok_and(|workspace_id| workspace_id == relay.workspace_id)
    }

    /// `hello` and discovery through the relay, with every check, and the offered store.
    async fn verify(self: &Rc<Self>, relay: &Rc<Relay>, owner: &str) -> Result<Handshake> {
        let changed = |what: &str| {
            Refused::error(
                LinkedDaemonProblem::WorkspaceChanged,
                format!(
                    "The daemon behind the app relay {} {what}. Nothing more was asked.",
                    relay.id
                ),
            )
        };
        let call =
            async |method: &str, params: Json| self.call(relay, owner, method, params, Box::new(|| Ok(()))).await;
        let expected = ExpectedDaemon {
            workspace_id: relay.target.workspace_id.clone(),
            principal_id: relay.principal_id.clone(),
        };
        let found = coordinator_handshake(&relay.id, call, &expected, || {
            changed("did not name the workspace the app offered")
        })
        .await?;
        if found.discovery.target != relay.target {
            return Err(changed("serves another store than the app offered"));
        }
        Ok(found)
    }

    /// One read down the relay: only a method a relay carries.
    async fn call(
        self: &Rc<Self>,
        relay: &Rc<Relay>,
        owner: &str,
        method: &str,
        params: Json,
        on_send: BeforeSend,
    ) -> Result<Json> {
        if !relay_carries(method) {
            return Err(LinkedSessionFailure::unsent(
                LinkedDaemonProblem::Protocol,
                format!(
                    "The app relay {} carries no {}: it carries only the coordinator's reads. Nothing was sent.",
                    relay.id,
                    clip(method, 80)
                ),
            ));
        }
        let wait = self.options.timeout_ms;
        self.send(relay, owner, method, params, on_send, wait).await
    }

    /// One call down the relay, for a thread owned by `owner`. Refused before it is sent when this
    /// workspace changed, too many calls are waiting, or the binding or the offering principal's
    /// authority changed. The workspace is read first (it is asynchronous); the rest is checked
    /// synchronously in the same tick as the write, with nothing awaited in between, so a grant that
    /// lapses or narrows at any point before the write stops the call. `on_send` is told just before it
    /// is written. There is no queue here: `send` hands the frame to the socket at once.
    async fn send(
        self: &Rc<Self>,
        relay: &Rc<Relay>,
        owner: &str,
        method: &str,
        params: Json,
        on_send: BeforeSend,
        wait_ms: i64,
    ) -> Result<Json> {
        if !self.same_workspace(relay).await {
            return Err(Refused::error(
                LinkedDaemonProblem::WorkspaceChanged,
                format!(
                    "This daemon's workspace changed since the app relay {} was offered; nothing was sent.",
                    relay.id
                ),
            ));
        }
        // From here to the write, nothing is awaited.
        self.authorized(relay, owner).map_err(OrreryError::foreign)?;
        if relay.pending.borrow().len() >= COORDINATOR_RELAY_PENDING_MAX as usize {
            return Err(Refused::error(
                LinkedDaemonProblem::Unreachable,
                format!(
                    "The app relay {} has too many calls waiting; nothing was sent.",
                    relay.id
                ),
            ));
        }
        // The caller's own last check (`before_send`) may refuse here: nothing is pending or sent then.
        on_send()?;
        let call = random_uuid();
        let (answer, resolver) = Promise::with_resolver();
        let timer = orrery_base::spawn({
            let (relay, call) = (relay.clone(), call.clone());
            async move {
                tokio::time::sleep(Duration::from_millis(wait_ms.max(0).unsigned_abs())).await;
                let timed_out = relay.pending.borrow_mut().shift_remove(&call);
                if let Some(pending) = timed_out {
                    pending.answer.resolve(Err(OrreryError::foreign(RemoteUnreachable::new(
                        pending.method,
                        OrreryError::plain("timed out"),
                    ))));
                }
            }
        });
        relay.pending.borrow_mut().insert(
            call.clone(),
            Pending {
                method: method.to_owned(),
                owner: owner.to_owned(),
                answer: resolver,
                timer: timer.abort_handle(),
            },
        );
        let written = relay.connection.send(NotificationMessage {
            method: COORDINATOR_RELAY_CALL.to_owned(),
            params: Some(json!({ "relay": relay.id, "call": call, "method": method, "params": params })),
        });
        if !written {
            self.end(relay, "The app's connection closed");
        }
        answer.await
    }

    /// A start request down the relay (#1903, part 2), for a thread owned by `owner`: only for the store
    /// the relay was offered for, stated for this workspace's thread and action, expiring in the app
    /// `COORDINATOR_RELAY_START_MARGIN_MS` before this daemon stops waiting. Refused before it is sent
    /// otherwise; then sent as `call` sends, and waited for `start_wait_ms`.
    async fn start(
        self: &Rc<Self>,
        relay: &Rc<Relay>,
        owner: &str,
        request: LinkedStart,
        on_send: BeforeSend,
    ) -> Result<Json> {
        if request.target != relay.target {
            return Err(Refused::error(
                LinkedDaemonProblem::WorkspaceChanged,
                format!(
                    "The start names another store than the app relay {} was offered for; nothing was sent.",
                    relay.id
                ),
            ));
        }
        let wait = self.options.start_wait_ms;
        let expires_at = self.options.clock.now() + (wait - COORDINATOR_RELAY_START_MARGIN_MS).max(0);
        let params = COORDINATOR_RELAY_START_REQUEST_SCHEMA.safe_parse(&json!({
            "coordinator": {
                "workspaceId": relay.workspace_id,
                "threadId": request.thread,
                "actionId": request.action,
            },
            "target": relay.target,
            "command": request.command,
            "expiresAt": iso_from_ms(expires_at),
        }));
        let Ok(params) = params else {
            return Err(LinkedSessionFailure::unsent(
                LinkedDaemonProblem::Protocol,
                format!(
                    "The start could not be stated for the app relay {}; nothing was sent.",
                    relay.id
                ),
            ));
        };
        self.send(relay, owner, COORDINATOR_RELAY_START, params, on_send, wait)
            .await
    }

    /// One list row for a relay, from a probe made under its current offer.
    async fn row(self: &Rc<Self>, relay: &Rc<Relay>) -> CoordinatorDaemonView {
        let last = self.probes.borrow().get(&relay.id).cloned();
        let fresh =
            |probe: &Probe| probe.offer == relay.offer && self.options.clock.now() - probe.at < self.options.fresh_ms;
        let probe = match last.filter(fresh) {
            Some(probe) => probe,
            None => self.probe(relay).await,
        };
        let (hello, discovery) = match probe.found {
            Some(Handshake { hello, discovery }) => (Some(hello), Some(discovery)),
            None => (None, None),
        };
        CoordinatorDaemonView {
            id: relay.id.clone(),
            name: relay.name.clone(),
            link: LinkedDaemonViewLink::Relay,
            reachable: discovery.is_some(),
            last_heard_at: self.heard_at(relay).map(iso_from_ms),
            checked_at: Some(iso_from_ms(probe.at)),
            protocol: hello.map(|hello| CoordinatorDaemonViewProtocol {
                major: hello.protocol.major,
                minor: hello.protocol.minor,
            }),
            orrery_version: discovery
                .as_ref()
                .map(|discovery| discovery.orrery_version.clone())
                .filter(|version| LINKED_DAEMON_VERSION.test(version)),
            target: discovery.map(|discovery| discovery.target),
            credential_expires_at: None,
            tools: probe.tools,
            problem: probe.problem,
        }
    }

    async fn probe(self: &Rc<Self>, relay: &Rc<Relay>) -> Probe {
        // A list is `owner`'s own relays, so the thread's owner here is the offerer.
        let verified = self.verify(relay, &relay.owner).await;
        let at = self.options.clock.now();
        let probe = match verified {
            Ok(found) => {
                self.hear(relay, at);
                Probe {
                    offer: relay.offer.clone(),
                    at,
                    tools: linked_daemon_tools(found.hello.methods.as_deref(), &found.discovery),
                    found: Some(found),
                    problem: None,
                }
            }
            Err(error) => {
                let failure = link_failure(&relay.id, error);
                let (reason, message) = if let Some(refused) = failure.downcast_ref::<Refused>() {
                    (refused.reason, refused.message.clone())
                } else if let Some(failure) = failure.downcast_ref::<LinkedSessionFailure>() {
                    (failure.reason, failure.message.clone())
                } else {
                    (
                        LinkedDaemonProblem::Unreachable,
                        format!("The app relay {} could not be read.", relay.id),
                    )
                };
                Probe {
                    offer: relay.offer.clone(),
                    at,
                    found: None,
                    tools: Vec::new(),
                    problem: Some(problem(reason, &message)),
                }
            }
        };
        // Kept only while its offer is still the one in force.
        if self.in_force(relay) {
            self.probes.borrow_mut().insert(relay.id.clone(), probe.clone());
        }
        probe
    }
}
