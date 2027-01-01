//! `JournalPeerService` (#373, #375; ADR 0013 "One service"): the `PeerService` every peer operation
//! calls (the engine's lifecycle, the peer tools on every route, checkpoint delivery, the delegation
//! bridge and the daemon's operator methods), over the scope's `MailboxJournal`.
//!
//! State is the journal. Every write is one event decided against the scope's folded state at the
//! `seq` it will take and checked by the reducer (with the participant's limits), then appended
//! durably before the caller is answered; nothing in memory is authoritative. What this type keeps
//! in memory is advisory and rebuilt on demand: each participant's limits as last registered (the
//! workspace's after a restart, until the step opens again), in-process waiters, and change
//! listeners.
//!
//! Every caller is a verified participant and generation that the engine bound to the calling
//! session (`PeerCaller`): nothing here accepts a sender from an agent. Three checks run at every
//! participant operation and are never cached:
//! - the journal's: the participant is open and the caller holds its current generation;
//! - the node's grant (`can`), which the participant was registered with;
//! - the run owner's live grant: `authorize`, asked before each operation (the daemon checks the
//!   owner's current credential for `peers.use`).
//!
//! The run lease is the daemon-level fence: `guard` runs under the journal's lock just before an
//! event is written, so a process that lost a run's lease cannot append for its participants. A
//! call made on a session's authority adds its own fence there (`with_peer_write_fence`): its token
//! and turn are checked at the write itself, so a call whose authority ended appends nothing.
//!
//! Hidden equals missing: a participant outside every group the caller is in, or a message the
//! caller neither sent nor receives, is `PEER_NOT_FOUND` exactly as one that does not exist.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::{join_all, try_join_all};
use orrery_base::{
    AbortSignal, Clock, ErrorCode, Listeners, LocalBoxFuture, OrreryError, Promise, Result, Subscription, Timeout,
    finish, iso_from_ms, json, spawn, system_clock,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_schema::Parse;
use orrery_store::{MailboxAppendOptions, MailboxAppendResult, MailboxJournal, WriteGuard};

use crate::page::{paged, paged_messages};
use crate::write_fence::{outside_peer_write_fence, peer_write_fence};

orrery_schema::string_enum! {
    /// The participant operations the run owner's live grant is asked for.
    pub enum PeerOperation {
        Register = "register",
        Discover = "discover",
        Send = "send",
        Claim = "claim",
        Confirm = "confirm",
        Acknowledge = "acknowledge",
        Cancel = "cancel",
        Wait = "wait",
        Dereference = "dereference",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerBindingKind {
    Step,
    Principal,
}

/// What `authorize` is asked: may this scope's owner's runs still collaborate, for this operation;
/// or, for a principal participant (#1890), may that principal still participate in this scope.
#[derive(Clone, Debug)]
pub struct PeerAuthorityCheck {
    pub operation: PeerOperation,
    pub scope_id: String,
    pub root_run_id: String,
    /// The root run's recorded starter: whose `peers.use` the participant runs under. For a
    /// principal participant, that principal itself, whose `peers.participate` it runs under.
    pub owner_principal_id: String,
    pub participant_id: Option<String>,
    pub binding: PeerBindingKind,
}

orrery_schema::string_enum! {
    pub enum PeerAuditAction {
        Admitted = "admitted",
        Refused = "refused",
        Cancelled = "cancelled",
        Revoked = "revoked",
    }
}

/// A bounded audit fact: ids, codes and reasons, never a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerAuditFact {
    pub action: PeerAuditAction,
    pub scope_id: String,
    pub participant_id: Option<String>,
    pub message_id: Option<String>,
    pub recipients: Option<usize>,
    pub code: Option<String>,
    pub reason: Option<String>,
    /// For an operator's cancel.
    pub principal_id: Option<String>,
}

impl PeerAuditFact {
    fn new(action: PeerAuditAction, scope_id: &str) -> Self {
        PeerAuditFact {
            action,
            scope_id: scope_id.to_owned(),
            participant_id: None,
            message_id: None,
            recipients: None,
            code: None,
            reason: None,
            principal_id: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerLifecycleKind {
    Generation,
    Closed,
}

/// A participant's lifecycle, for the participant capability tokens (#1855): revoke what it held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerLifecycleEvent {
    pub kind: PeerLifecycleKind,
    pub scope_id: String,
    pub participant_id: String,
    /// The generation now (for `Generation`), or the last one (for `Closed`).
    pub generation: i64,
}

/// What the service itself knows of an open participant's presence (#2254).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerPresenceFacts {
    /// A blocking `inbox_wait` of the participant's current generation is waiting in this process.
    pub waiting: bool,
}

pub type PeerAuthorize = Rc<dyn Fn(PeerAuthorityCheck) -> LocalBoxFuture<'static, Result<()>>>;
pub type PresenceSource =
    Rc<dyn Fn(Arc<PeerParticipant>, PeerPresenceFacts) -> LocalBoxFuture<'static, Result<PeerPresence>>>;
pub type ArtifactVisible = Rc<dyn Fn(PeerArtifactRef, Arc<PeerParticipant>) -> LocalBoxFuture<'static, Result<bool>>>;

/// The pinned workflow and configuration a participant's messages are admitted under.
#[derive(Clone, Debug)]
pub struct PeerProvenanceSource {
    pub workflow_id: String,
    pub workflow_version: String,
    pub configuration_generation: String,
}

impl Default for PeerProvenanceSource {
    fn default() -> Self {
        let unknown = || "unknown".to_owned();
        PeerProvenanceSource {
            workflow_id: unknown(),
            workflow_version: unknown(),
            configuration_generation: unknown(),
        }
    }
}

#[derive(Clone)]
pub struct JournalPeerServiceOptions {
    pub journal: Rc<dyn MailboxJournal>,
    pub clock: Rc<dyn Clock>,
    /// The workspace's limits (`collaboration.limits`), for a participant registered without its own.
    pub limits: Option<PeerLimitsInput>,
    /// The run owner's live grant (`peers.use`), asked before every participant operation. Fails to
    /// refuse (`PEER_FORBIDDEN`). `None`: every operation is allowed (tests).
    pub authorize: Option<PeerAuthorize>,
    /// The run-lease fence, called under the journal's lock with the run the write is for. Fails to
    /// refuse.
    pub guard: Option<Rc<dyn Fn(&str) -> Result<()>>>,
    /// An open participant's presence, computed now from what the live process holds (#2254):
    /// `create_peer_runtime` wires `live_peer_presence`. A source that fails answers `unknown`.
    /// `None`: `unknown` for every open participant (tests).
    pub presence: Option<PresenceSource>,
    /// The shortest gap between two presence-only changes told for one scope
    /// (`on_presence_change`, #2254): a burst inside it is told once, at its end. Default 500 ms.
    pub presence_interval_ms: Option<u64>,
    /// Bounded facts for the daemon's audit log.
    pub audit: Option<Rc<dyn Fn(PeerAuditFact)>>,
    /// Redact a body with the run's secret values before it is stored. Default: as given.
    pub redact: Option<Rc<dyn Fn(&str, &str) -> String>>,
    pub provenance: Option<Rc<dyn Fn(&PeerParticipant) -> PeerProvenanceSource>>,
    /// Whether a participant's run may read an artifact reference (the ancestry rule). Asked at
    /// admission for the sender and at every hand-over for the recipient. Fails closed: with
    /// `None`, no reference is readable, so a message that names one is refused (`PEER_NOT_FOUND`)
    /// and a stored one is handed over without it. Plain messages are unaffected.
    pub artifact_visible: Option<ArtifactVisible>,
    /// Backoff per attempt before a released claim's deliveries may be claimed again. Default 1 s.
    pub backoff_ms: Option<i64>,
    /// A participant advanced or closed (token revocation, #1855).
    pub on_lifecycle: Option<Rc<dyn Fn(&PeerLifecycleEvent)>>,
}

impl JournalPeerServiceOptions {
    pub fn new(journal: Rc<dyn MailboxJournal>) -> Self {
        JournalPeerServiceOptions {
            journal,
            clock: system_clock(),
            limits: None,
            authorize: None,
            guard: None,
            presence: None,
            presence_interval_ms: None,
            audit: None,
            redact: None,
            provenance: None,
            artifact_visible: None,
            backoff_ms: None,
            on_lifecycle: None,
        }
    }
}

const MAX_DIRECTORY_PAGE: i64 = 100;
const MAX_MESSAGES_PAGE: i64 = 200;
/// `presence_interval_ms`'s default.
const PRESENCE_INTERVAL_MS: u64 = 500;

pub(crate) fn refusal(code: ErrorCode, message: &str) -> OrreryError {
    OrreryError::new(code, message)
}

fn refuse<T>(code: ErrorCode, message: &str) -> Result<T> {
    Err(refusal(code, message))
}

fn not_found() -> OrreryError {
    refusal(ErrorCode::PeerNotFound, "no such peer or message")
}

fn limit_reached(limit: &str) -> OrreryError {
    refusal(ErrorCode::PeerLimit, &format!("the {limit} limit was reached")).with_details(json!({ "limit": limit }))
}

struct Waiter {
    id: u64,
    scope_id: String,
    participant_id: String,
    /// The generation that waits: a later generation's presence is not this wait's.
    generation: i64,
    wake: Rc<dyn Fn()>,
}

/// Who a write wakes.
#[derive(Clone, Copy)]
enum Wake<'a> {
    /// Every waiter of the scope.
    All,
    Only(&'a [String]),
}

#[derive(Clone, Copy)]
struct AppendOptions<'a> {
    limits: Option<PeerLimits>,
    wake: Wake<'a>,
}

impl Default for AppendOptions<'_> {
    fn default() -> Self {
        AppendOptions {
            limits: None,
            wake: Wake::All,
        }
    }
}

type Decision = Result<Option<PeerEventDraft>>;

/// What a `decide` found out, for the code after its append. `decide` may run more than once; the
/// last run counts.
struct Slot<T>(Rc<RefCell<Option<T>>>);

impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        Slot(self.0.clone())
    }
}

impl<T> Slot<T> {
    fn new() -> Self {
        Slot(Rc::default())
    }

    fn set(&self, value: T) {
        *self.0.borrow_mut() = Some(value);
    }

    fn take(&self) -> Option<T> {
        self.0.borrow_mut().take()
    }
}

struct Inner {
    options: JournalPeerServiceOptions,
    limits: PeerLimits,
    /// Advisory: each participant's limits as last registered.
    seats: RefCell<HashMap<String, PeerLimits>>,
    listeners: Listeners<PeerChange>,
    presence_listeners: Listeners<PeerChange>,
    /// Scopes inside a presence interval (`presence_changed`): one presence-only change was told at
    /// its start, and `true` says another is due at its end. An entry lives only for its interval.
    presence_windows: RefCell<HashMap<String, bool>>,
    waiters: RefCell<Vec<Waiter>>,
    next_waiter: Cell<u64>,
}

#[derive(Clone)]
pub struct JournalPeerService(Rc<Inner>);

impl JournalPeerService {
    pub fn new(options: JournalPeerServiceOptions) -> Self {
        let limits = resolve_peer_limits(options.limits.as_ref(), None);
        JournalPeerService(Rc::new(Inner {
            options,
            limits,
            seats: RefCell::default(),
            listeners: Listeners::new(),
            presence_listeners: Listeners::new(),
            presence_windows: RefCell::default(),
            waiters: RefCell::default(),
            next_waiter: Cell::new(0),
        }))
    }

    pub fn limits(&self) -> &PeerLimits {
        &self.0.limits
    }

    /// The owner's `peers.use` was revoked (a credential revoked or narrowed): close every open
    /// participant of every scope that runs under `principal_id`. Returns how many it closed.
    pub async fn revoke_owner(&self, principal_id: &str) -> Result<usize> {
        let (this, principal_id) = (self.clone(), principal_id.to_owned());
        finish(async move {
            let mut closed = 0;
            for scope_id in this.journal().list().await? {
                let state = this.journal().state(&scope_id).await?;
                for participant in state.participants.values() {
                    if participant.state == PeerParticipantState::Registered
                        && participant.owner_principal_id == principal_id
                        && this.revoke_participant(&scope_id, participant).await?
                    {
                        closed += 1;
                    }
                }
            }
            Ok(closed)
        })
        .await
    }

    /// Wake the scope's waiters to look again (a backoff ended): nothing is written.
    pub fn nudge(&self, scope_id: &str) {
        self.wake(scope_id, Wake::All);
    }

    /// An open participant of `scope_id` may read a different presence now, with nothing written
    /// (#2254): a blocking wait here began or ended, or its step's turn or session did
    /// (`PeerStepSeam`, through `create_peer_runtime`). Told to `on_presence_change` listeners at
    /// once, unless the scope is inside an interval since the last one told: then once at the
    /// interval's end, however many came in it. A journal change inside the interval makes that one
    /// unnecessary (its readers read presence too).
    pub fn presence_changed(&self, scope_id: &str) {
        if self.0.presence_listeners.is_empty() {
            return;
        }
        if let Some(pending) = self.0.presence_windows.borrow_mut().get_mut(scope_id) {
            *pending = true;
            return;
        }
        (self.0.presence_windows.borrow_mut()).insert(scope_id.to_owned(), false);
        let interval = Duration::from_millis(self.0.options.presence_interval_ms.unwrap_or(PRESENCE_INTERVAL_MS));
        let (this, scope) = (self.clone(), scope_id.to_owned());
        spawn(async move {
            tokio::time::sleep(interval).await;
            let ended = this.0.presence_windows.borrow_mut().remove(&scope);
            if ended == Some(true) {
                this.presence_changed(&scope);
            }
        });
        self.tell_presence(scope_id);
    }

    fn tell_presence(&self, scope_id: &str) {
        let (this, scope_id) = (self.clone(), scope_id.to_owned());
        spawn(async move {
            let Ok(state) = this.journal().state(&scope_id).await else {
                return;
            };
            let seq = (state.next_seq - 1).max(0);
            // Not the reading or writing call's own: never held to its fence.
            outside_peer_write_fence(|| this.0.presence_listeners.emit(&PeerChange { scope_id, seq }));
        });
    }

    // ---------------------------------------------------------------- the sweeper

    /// Make what time has decided visible in the journal: expire live deliveries whose message
    /// outlived its time to live, and lapse claims past their deadline back to `pending` (marked as
    /// possible duplicates: the hand-over may have reached the agent). Returns how many events it
    /// wrote.
    pub async fn sweep(&self, scope_id: &str) -> Result<usize> {
        let (this, scope_id) = (self.clone(), scope_id.to_owned());
        finish(async move { this.do_sweep(&scope_id).await }).await
    }

    async fn do_sweep(&self, scope_id: &str) -> Result<usize> {
        let mut written = 0;
        for _ in 0..10_000 {
            let options = MailboxAppendOptions {
                limits: None,
                guard: self.guard_for(None),
            };
            let this = self.clone();
            let decide = Rc::new(move |state: &PeerScopeState| Ok(this.due_event(state)));
            let Some(event) = self.journal().append(scope_id, decide, options).await?.event else {
                break;
            };
            written += 1;
            self.changed(scope_id, event.seq(), Wake::All);
        }
        Ok(written)
    }

    fn due_event(&self, state: &PeerScopeState) -> Option<PeerEventDraft> {
        let now = self.at_ms(state);
        let at = iso_from_ms(now);
        let past = |time: &str| orrery_js::date::parse(time).is_some_and(|time| time <= now);
        for message in state.messages.values() {
            let live: Vec<_> = live_deliveries(message).collect();
            if live.is_empty() {
                continue;
            }
            if past(&message.envelope.expires_at) {
                return Some(PeerEvent::MessageExpired(PeerEventMessageExpired {
                    seq: 0,
                    at,
                    message_id: message.envelope.message_id.clone(),
                    recipients: live.iter().map(|delivery| delivery.recipient.clone()).collect(),
                }));
            }
            let lapsed = live.iter().find_map(|delivery| {
                let claim = delivery.claim.as_ref().filter(|claim| past(&claim.deadline))?;
                Some((delivery.recipient.clone(), claim.claim_id.clone()))
            });
            if let Some((recipient, claim_id)) = lapsed {
                return Some(PeerEvent::MessageClaimLapsed(PeerEventMessageClaimLapsed {
                    seq: 0,
                    recipient,
                    claim_id,
                    not_before: at.clone(),
                    at,
                    may_have_reached: true,
                }));
            }
        }
        None
    }

    // -------------------------------------------------------------- lifecycle

    async fn do_register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        let kind = input.scope.kind();
        if !PEER_SUPPORTED_SCOPE_KINDS.contains(&kind) {
            return refuse(
                ErrorCode::PeerUnsupported,
                &format!("scope kind \"{kind}\" is reserved"),
            );
        }
        let PeerScope::Run(scope) = &input.scope else {
            return Err(not_found());
        };
        let kind = input.binding.kind();
        if !PEER_SUPPORTED_BINDING_KINDS.contains(&kind) {
            return refuse(
                ErrorCode::PeerUnsupported,
                &format!("binding kind \"{kind}\" is reserved"),
            );
        }
        check_delivery_mode(input.delivery_mode)?;
        let scope_id = scope.scope_id.clone();
        // The scope id is the one its root run derives, never the caller's word.
        if scope_id != peer_run_scope_id(&scope.root_run_id) {
            return Err(refusal(
                ErrorCode::PeerInvalid,
                "the scope id is not the one its root run derives",
            )
            .with_details(json!({ "scopeId": scope_id })));
        }
        let (participant_id, binding, run_id) = match &input.binding {
            PeerBinding::Principal(binding) => {
                // A principal participant (#1890): bound to a coordinator thread, under its own
                // principal's grant, receiving by pull, never bridged, and only into a scope its
                // steps already opened.
                let Some(thread_id) = &binding.thread_id else {
                    let message = "a principal participant with no coordinator thread is reserved";
                    return refuse(ErrorCode::PeerUnsupported, message);
                };
                if input.owner_principal_id != binding.principal_id {
                    let message = "a principal participant runs under its own principal";
                    return refuse(ErrorCode::PeerInvalid, message);
                }
                if input.delivery_mode != PeerDeliveryMode::Pull || input.bridged.is_some() {
                    let message = "a principal participant receives by pull and is never bridged";
                    return refuse(ErrorCode::PeerInvalid, message);
                }
                if self.journal().state(&scope_id).await?.scope.is_none() {
                    return Err(not_found());
                }
                let id = principal_peer_participant_id(&scope_id, &binding.principal_id, thread_id);
                (id, PeerBindingKind::Principal, None)
            }
            PeerBinding::Step(binding) => {
                if input.delivery_mode == PeerDeliveryMode::Pull {
                    return refuse(ErrorCode::PeerInvalid, "only a principal participant receives by pull");
                }
                let id = match &input.bridged {
                    Some(origin) => {
                        bridged_peer_participant_id(&scope_id, &origin.workspace_id, &origin.remote_participant_id)
                    }
                    None => peer_participant_id(&scope_id, &binding.delegation_id),
                };
                (id, PeerBindingKind::Step, Some(binding.run_id.as_str()))
            }
        };
        self.authorize(PeerAuthorityCheck {
            operation: PeerOperation::Register,
            scope_id: scope_id.clone(),
            root_run_id: scope.root_run_id.clone(),
            owner_principal_id: input.owner_principal_id.clone(),
            participant_id: None,
            binding,
        })
        .await?;
        (self.0.seats.borrow_mut()).insert(participant_id.clone(), input.limits.unwrap_or(self.0.limits));
        let options = MailboxAppendOptions {
            limits: None,
            guard: self.guard_for(run_id),
        };
        let input = Rc::new(input);
        // The scope's first event, once.
        let open = {
            let (this, input, scope_id) = (self.clone(), input.clone(), scope_id.clone());
            Rc::new(move |state: &PeerScopeState| match &state.scope {
                None => Ok(Some(PeerEvent::ScopeOpened(PeerEventScopeOpened {
                    seq: 0,
                    at: this.at(state),
                    scope: input.scope.clone(),
                }))),
                Some(scope) if *scope != input.scope => Err(refusal(
                    ErrorCode::PeerInvalid,
                    "the scope does not match the one this scope id was opened with",
                )
                .with_details(json!({ "scopeId": scope_id }))),
                Some(_) => Ok(None),
            })
        };
        self.journal().append(&scope_id, open, options.clone()).await?;
        let registered = Slot::new();
        let register = {
            let (this, registered) = (self.clone(), registered.clone());
            let scope_id = scope_id.clone();
            Rc::new(move |state: &PeerScopeState| {
                if let Some(existing) = state.participants.get(&participant_id) {
                    if existing.state == PeerParticipantState::Closed {
                        return refuse(ErrorCode::PeerClosed, "the participant is closed and does not reopen");
                    }
                    // The same registration again returns it; one naming other attributes changes
                    // nothing.
                    if !same_registration(existing, &input) {
                        return Err(refusal(
                            ErrorCode::PeerInvalid,
                            "the participant is registered with different attributes",
                        )
                        .with_details(json!({ "participantId": participant_id })));
                    }
                    registered.set((**existing).clone());
                    return Ok(None);
                }
                for group in &input.groups {
                    let Some(bound) = input.max_participants.as_ref().and_then(|most| most.get(group)) else {
                        continue;
                    };
                    let open = (state.participants.values())
                        .filter(|p| p.state == PeerParticipantState::Registered && p.groups.contains(group))
                        .count();
                    if i64::try_from(open).is_ok_and(|open| open >= *bound) {
                        let message = format!("group {group} already holds {bound} participants");
                        return Err(refusal(ErrorCode::PeerLimit, &message)
                            .with_details(json!({ "limit": "maxParticipants", "group": group })));
                    }
                }
                let at = this.at(state);
                let participant = PeerParticipant {
                    role: input.role.clone().filter(|role| !role.is_empty()),
                    bridged: input.bridged.clone(),
                    ..PeerParticipant::new(
                        participant_id.clone(),
                        scope_id.clone(),
                        input.groups.clone(),
                        input.binding.clone(),
                        input.label.clone(),
                        input.owner_principal_id.clone(),
                        1,
                        input.attempt.clone(),
                        input.can.clone(),
                        input.delivery_mode,
                        input.steer,
                        input.inbox_turns,
                        PeerParticipantState::Registered,
                        at.clone(),
                    )
                };
                let participant = PeerParticipant::parse(&orrery_js::json::to_value(&participant))?;
                registered.set(participant.clone());
                Ok(Some(PeerEvent::ParticipantRegistered(PeerEventParticipantRegistered {
                    seq: 0,
                    at,
                    participant,
                })))
            })
        };
        let result = self.journal().append(&scope_id, register, options).await?;
        if result.event.is_some() {
            self.changed(&scope_id, result.state.next_seq - 1, Wake::All);
        }
        registered.take().ok_or_else(not_found)
    }

    async fn do_advance(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        let current = self.participant(&input.scope_id, &input.participant_id).await?;
        check_delivery_mode(input.delivery_mode)?;
        let next = Slot::new();
        let decide = {
            let (this, input, next) = (self.clone(), input.clone(), next.clone());
            move |state: &PeerScopeState| {
                let now = state.participants.get(&input.participant_id).ok_or_else(not_found)?;
                if now.state == PeerParticipantState::Closed {
                    return refuse(ErrorCode::PeerClosed, "the participant is closed");
                }
                let generation = now.generation + 1;
                next.set(PeerParticipant {
                    generation,
                    attempt: input.attempt.clone(),
                    delivery_mode: input.delivery_mode,
                    ..(**now).clone()
                });
                Ok(Some(PeerEvent::ParticipantGeneration(PeerEventParticipantGeneration {
                    seq: 0,
                    at: this.at(state),
                    participant_id: input.participant_id.clone(),
                    generation,
                    attempt: input.attempt.clone(),
                    delivery_mode: input.delivery_mode,
                })))
            }
        };
        let options = AppendOptions::default();
        let result = self.append(&input.scope_id, Some(&current), options, decide).await?;
        let next = next.take().ok_or_else(not_found)?;
        self.lifecycle(
            PeerLifecycleKind::Generation,
            &input.scope_id,
            &input.participant_id,
            next.generation,
        );
        Ok((result.state.participants.get(&input.participant_id)).map_or(next, |now| (**now).clone()))
    }

    async fn do_close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        let current = self.participant(scope_id, participant_id).await?;
        if current.state == PeerParticipantState::Closed {
            return Ok(());
        }
        let decide = {
            let (this, participant_id) = (self.clone(), participant_id.to_owned());
            move |state: &PeerScopeState| {
                let now = state.participants.get(&participant_id).ok_or_else(not_found)?;
                Ok(this.closing(state, now, reason))
            }
        };
        let options = AppendOptions::default();
        let result = self.append(scope_id, Some(&current), options, decide).await?;
        if result.event.is_some() {
            self.lifecycle(PeerLifecycleKind::Closed, scope_id, participant_id, current.generation);
        }
        Ok(())
    }

    /// The event that closes `participant`, or `None` when it is closed already.
    fn closing(
        &self,
        state: &PeerScopeState,
        participant: &PeerParticipant,
        reason: PeerCloseReason,
    ) -> Option<PeerEventDraft> {
        (participant.state != PeerParticipantState::Closed).then(|| {
            PeerEvent::ParticipantClosed(PeerEventParticipantClosed {
                seq: 0,
                at: self.at(state),
                participant_id: participant.participant_id.clone(),
                reason,
            })
        })
    }

    // ---------------------------------------------------- participant operations

    async fn do_discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        let (state, participant) = self.caller(caller, PeerOperation::Discover).await?;
        if !participant.can.contains(&PeerAction::Discover) {
            return refuse(ErrorCode::PeerForbidden, "this participant may not discover peers");
        }
        let mut others: Vec<_> = (state.participants.values())
            .filter(|other| other.participant_id != participant.participant_id)
            .filter(|other| !shared_peer_groups(&participant, other).is_empty())
            .collect();
        others.sort_by(|a, b| {
            orrery_js::string::compare(&a.registered_at, &b.registered_at)
                .then_with(|| orrery_js::string::compare(&a.participant_id, &b.participant_id))
        });
        let entries = join_all(others.into_iter().map(async |other| PeerDirectoryEntry {
            participant_id: other.participant_id.clone(),
            label: other.label.clone(),
            role: other.role.clone(),
            node_id: match &other.binding {
                PeerBinding::Step(binding) => Some(binding.node_id.clone()),
                PeerBinding::Principal(_) => None,
            },
            groups: shared_peer_groups(&participant, other),
            delivery_mode: other.delivery_mode,
            presence: self.presence_of(other).await,
            steer: other.steer,
            receives: other.state == PeerParticipantState::Registered && receives(other),
        }))
        .await;
        paged(
            entries,
            page.cursor.as_deref(),
            page.limit.unwrap_or(50).min(MAX_DIRECTORY_PAGE),
        )
    }

    async fn do_send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        let fact = |action| PeerAuditFact {
            participant_id: Some(caller.participant_id.clone()),
            ..PeerAuditFact::new(action, &caller.scope_id)
        };
        match self.admit(caller, input).await {
            Ok(result) => {
                if !result.replayed {
                    self.audit(PeerAuditFact {
                        message_id: Some(result.message_id.clone()),
                        recipients: Some(result.recipients),
                        ..fact(PeerAuditAction::Admitted)
                    });
                }
                Ok(result)
            }
            Err(error) => {
                let limit = error.detail("limit").and_then(|limit| limit.as_str());
                self.audit(PeerAuditFact {
                    code: Some(
                        if error.is_orrery() {
                            error.code().as_str()
                        } else {
                            "INTERNAL"
                        }
                        .to_owned(),
                    ),
                    reason: limit.filter(|_| error.is_orrery()).map(str::to_owned),
                    ..fact(PeerAuditAction::Refused)
                });
                Err(error)
            }
        }
    }

    async fn admit(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        let (_, sender) = self.caller(caller, PeerOperation::Send).await?;
        if !sender.can.contains(&PeerAction::Send) {
            return refuse(ErrorCode::PeerForbidden, "this participant may not send");
        }
        let limits = self.limits_of(&sender);
        let input = PeerSendInput {
            in_reply_to: input.in_reply_to.filter(|id| !id.is_empty()),
            thread_id: input.thread_id.filter(|id| !id.is_empty()),
            ..input
        };
        let kind = input.kind.unwrap_or(PeerMessageKind::Note);
        let priority = input.priority.unwrap_or(PeerPriority::Normal);
        let intent = input.intent.unwrap_or(PeerIntent::Inbox);
        let content_hash = peer_content_hash(&PeerContent {
            recipients: &input.to,
            kind,
            priority,
            intent,
            body: &input.body,
            in_reply_to: input.in_reply_to.as_deref(),
            thread_id: input.thread_id.as_deref(),
            artifact_refs: &input.artifact_refs,
        });
        // Bounds that need no state, refused before any write or artifact lookup.
        let over = |count: usize, most: i64| i64::try_from(count).map_or(true, |count| count > most);
        if input.to.is_empty() {
            return refuse(ErrorCode::PeerInvalid, "a message needs a recipient");
        }
        if input.to.iter().collect::<HashSet<_>>().len() != input.to.len() {
            return refuse(ErrorCode::PeerInvalid, "a recipient is listed twice");
        }
        if over(input.to.len(), limits.max_fan_out) {
            return Err(limit_reached("maxFanOut"));
        }
        if peer_body_bytes(&input.body) > limits.max_body_bytes {
            return Err(limit_reached("maxBodyBytes"));
        }
        if over(input.artifact_refs.len(), limits.max_artifact_refs) {
            return Err(limit_reached("maxArtifactRefs"));
        }
        // Holding an artifact id grants nothing: the sender must be able to read what it refers to.
        for reference in &input.artifact_refs {
            if !self.visible(reference, &sender).await? {
                return Err(not_found());
            }
        }
        let options = &self.0.options;
        let body = match &options.redact {
            Some(redact) => redact(&caller.scope_id, &input.body),
            None => input.body.clone(),
        };
        let provenance = (options.provenance.as_ref()).map_or_else(Default::default, |of| of(&sender));

        let result = Slot::new();
        let recipients = input.to.clone();
        let decide = {
            let (this, caller, result) = (self.clone(), caller.clone(), result.clone());
            move |state: &PeerScopeState| {
                let current = this.check(state, &caller)?;
                let now = this.at_ms(state);
                let at = iso_from_ms(now);
                let key = &input.idempotency_key;
                if let Some(held) = held_peer_idempotency_key(state, &current.participant_id, key, now) {
                    if held.content_hash != content_hash {
                        return Err(refusal(
                            ErrorCode::PeerIdempotencyConflict,
                            "the idempotency key was used for different content",
                        )
                        .with_details(json!({ "messageId": held.message_id, "sameContent": false })));
                    }
                    let original = &state.messages.get(&held.message_id).ok_or_else(not_found)?.envelope;
                    result.set(PeerSendResult {
                        message_id: original.message_id.clone(),
                        replayed: true,
                        recipients: original.recipients.len(),
                        expires_at: original.expires_at.clone(),
                    });
                    return Ok(None);
                }
                let mut targets = Vec::new();
                for id in &input.to {
                    // Hidden equals missing: a peer outside every group the sender is in does not
                    // exist for it.
                    let target = (state.participants.get(id))
                        .filter(|target| {
                            *id != current.participant_id && !shared_peer_groups(current, target).is_empty()
                        })
                        .ok_or_else(not_found)?;
                    if target.state == PeerParticipantState::Closed {
                        return refuse(ErrorCode::PeerClosed, "the recipient is closed");
                    }
                    if !receives(target) {
                        return refuse(ErrorCode::PeerForbidden, "the recipient does not receive messages");
                    }
                    targets.push(target);
                }
                let shared = |group: &&String| targets.iter().all(|target| target.groups.contains(group));
                let Some(group) = current.groups.iter().find(shared) else {
                    let message = "the recipients do not share one group with the sender";
                    return refuse(ErrorCode::PeerForbidden, message);
                };
                for reference in [&input.in_reply_to, &input.thread_id].into_iter().flatten() {
                    let referenced = state.messages.get(reference);
                    if !referenced.is_some_and(|message| peer_message_involves(message, &current.participant_id)) {
                        return Err(not_found());
                    }
                }
                let message_id = new_id_at(IdPrefix::PeerMessage, unsigned(now));
                let expires_at = iso_from_ms(now + limits.ttl_ms);
                result.set(PeerSendResult {
                    message_id: message_id.clone(),
                    replayed: false,
                    recipients: input.to.len(),
                    expires_at: expires_at.clone(),
                });
                let envelope = PeerEnvelope {
                    message_id,
                    scope_id: caller.scope_id.clone(),
                    sender: PeerSender {
                        participant_id: current.participant_id.clone(),
                        generation: current.generation,
                    },
                    recipients: input.to.clone(),
                    in_reply_to: input.in_reply_to.clone(),
                    thread_id: input.thread_id.clone(),
                    kind,
                    priority,
                    intent,
                    created_at: at.clone(),
                    expires_at,
                    body: body.clone(),
                    artifact_refs: input.artifact_refs.clone(),
                    idempotency_key: key.clone(),
                    content_hash: content_hash.clone(),
                    provenance: PeerProvenance {
                        workflow_id: provenance.workflow_id.clone(),
                        workflow_version: provenance.workflow_version.clone(),
                        configuration_generation: provenance.configuration_generation.clone(),
                        group: group.clone(),
                    },
                };
                let deliveries = (input.to.iter())
                    .map(|recipient| PeerEventMessageAdmittedDeliveries {
                        recipient: recipient.clone(),
                        seq: state.next_recipient_seq.get(recipient).copied().unwrap_or(0),
                    })
                    .collect();
                Ok(Some(PeerEvent::MessageAdmitted(PeerEventMessageAdmitted {
                    // Journal data: how long this key is held, so a replay holds it exactly as this
                    // writer did.
                    idempotency_retention_ms: Some(limits.idempotency_retention_ms),
                    ..PeerEventMessageAdmitted::new(0, at, envelope, deliveries)
                })))
            }
        };
        let options = AppendOptions {
            limits: Some(limits),
            wake: Wake::Only(&recipients),
        };
        self.append(&caller.scope_id, Some(&sender), options, decide).await?;
        result.take().ok_or_else(not_found)
    }

    async fn do_claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        let (_, participant) = self.caller(caller, PeerOperation::Claim).await?;
        let mode = participant.delivery_mode;
        if !receives(&participant) {
            return refuse(ErrorCode::PeerForbidden, "this participant does not receive messages");
        }
        if options.via == PeerDeliveredVia::Tools && !matches!(mode, PeerDeliveryMode::Tools | PeerDeliveryMode::Pull) {
            return refuse(ErrorCode::PeerUnsupported, "this participant has no tools");
        }
        // A principal participant (#1890) pulls its inbox through the daemon's tools, and only so.
        if mode == PeerDeliveryMode::Pull && options.via != PeerDeliveredVia::Tools {
            let message = "a principal participant reads only through the daemon's tools";
            return refuse(ErrorCode::PeerUnsupported, message);
        }
        // In-turn steering (#1854) is only for a participant whose node opted in.
        let steering = options.via == PeerDeliveredVia::Steer;
        if steering && !participant.steer {
            return refuse(ErrorCode::PeerForbidden, "this participant does not accept steering");
        }
        let limits = self.limits_of(&participant);
        let attempts = PeerQueryOptions {
            max_delivery_attempts: Some(limits.max_delivery_attempts),
        };
        self.do_sweep(&caller.scope_id).await?;
        let max_messages = lower(options.max_messages, limits.max_batch_messages);
        let max_bytes = lower(options.max_bytes, limits.max_batch_bytes);
        let append = AppendOptions {
            limits: Some(limits),
            wake: Wake::All,
        };
        // Deliveries whose attempts are spent fail first, one event each.
        loop {
            let (this, id) = (self.clone(), participant.participant_id.clone());
            let decide = move |state: &PeerScopeState| {
                let failed = due_peer_sweep(state, this.now(), attempts).failed;
                let spent = failed.into_iter().find(|spent| spent.recipient == id);
                Ok(spent.map(|spent| {
                    PeerEvent::MessageFailed(PeerEventMessageFailed {
                        seq: 0,
                        at: this.at(state),
                        message_id: spent.message_id,
                        recipient: spent.recipient,
                    })
                }))
            };
            let result = self
                .append(&caller.scope_id, Some(&participant), append, decide)
                .await?;
            if result.event.is_none() {
                break;
            }
        }
        let claim_id = new_id_at(IdPrefix::PeerClaim, unsigned(self.now()));
        let picked = Slot::new();
        let decide = {
            let (this, caller, claim_id, picked) = (self.clone(), caller.clone(), claim_id.clone(), picked.clone());
            move |state: &PeerScopeState| {
                let current = this.check(state, &caller)?;
                if steering && !current.steer {
                    return refuse(ErrorCode::PeerForbidden, "this participant does not accept steering");
                }
                let now = this.at_ms(state);
                // A steer claim takes only messages sent as steer requests; an inbox message is
                // never reserved for a running turn. Checkpoint and tool claims take both.
                let claimable = (claimable_peer_deliveries(state, &current.participant_id, now, attempts).into_iter())
                    .map(|queued| queued.message)
                    .filter(|message| !steering || message.envelope.intent == PeerIntent::Steer);
                let batch = pick(claimable, max_messages, max_bytes);
                let message_ids: Vec<_> = batch.iter().map(|m| m.envelope.message_id.clone()).collect();
                picked.set(message_ids.clone());
                Ok((!batch.is_empty()).then(|| {
                    PeerEvent::MessageClaimed(PeerEventMessageClaimed {
                        seq: 0,
                        at: iso_from_ms(now),
                        recipient: current.participant_id.clone(),
                        generation: current.generation,
                        claim_id: claim_id.clone(),
                        via: options.via,
                        message_ids,
                        deadline: iso_from_ms(now + limits.claim_ttl_ms),
                    })
                }))
            }
        };
        let MailboxAppendResult { event, state } = self
            .append(&caller.scope_id, Some(&participant), append, decide)
            .await?;
        let remaining = claimable_peer_deliveries(&state, &participant.participant_id, self.now(), attempts)
            .iter()
            .filter(|queued| !steering || queued.message.envelope.intent == PeerIntent::Steer)
            .count();
        if event.is_none() {
            return Ok(PeerClaimBatch {
                claim_id: None,
                messages: Vec::new(),
                remaining,
            });
        }
        let picked: Vec<_> = picked.take().unwrap_or_default();
        let messages = (picked.iter())
            .filter_map(|id| state.messages.get(id))
            .map(|message| self.hand(&state, message, &participant));
        Ok(PeerClaimBatch {
            claim_id: Some(claim_id),
            messages: try_join_all(messages).await?,
            remaining,
        })
    }

    async fn do_confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        let (_, participant) = self.caller(caller, PeerOperation::Confirm).await?;
        let decide = {
            let (this, caller, claim_id) = (self.clone(), caller.clone(), claim_id.to_owned());
            move |state: &PeerScopeState| {
                let current = this.check(state, &caller)?;
                let message_ids = held_under(state, current, &claim_id)?;
                Ok(Some(PeerEvent::MessageReceived(PeerEventMessageReceived {
                    seq: 0,
                    at: this.at(state),
                    recipient: current.participant_id.clone(),
                    generation: current.generation,
                    claim_id: claim_id.clone(),
                    message_ids,
                })))
            }
        };
        let options = AppendOptions::default();
        self.append(&caller.scope_id, Some(&participant), options, decide)
            .await?;
        Ok(())
    }

    async fn do_release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        let (_, participant) = self.caller(caller, PeerOperation::Confirm).await?;
        // A batch that never left Orrery (#1890) is claimable again at once; anything else backs off.
        let backoff = if options.unused && !options.may_have_reached {
            0
        } else {
            self.0.options.backoff_ms.unwrap_or(1_000)
        };
        let decide = {
            let (this, caller, claim_id) = (self.clone(), caller.clone(), claim_id.to_owned());
            move |state: &PeerScopeState| {
                let current = this.check(state, &caller)?;
                let held = held_under(state, current, &claim_id)?;
                let attempts = (held.iter())
                    .filter_map(|id| state.messages.get(id)?.deliveries.get(&current.participant_id))
                    .map(|delivery| delivery.attempts)
                    .fold(1, i64::max);
                let now = this.at_ms(state);
                Ok(Some(PeerEvent::MessageClaimLapsed(PeerEventMessageClaimLapsed {
                    seq: 0,
                    at: iso_from_ms(now),
                    recipient: current.participant_id.clone(),
                    claim_id: claim_id.clone(),
                    not_before: iso_from_ms(now + backoff * attempts),
                    may_have_reached: options.may_have_reached,
                })))
            }
        };
        let append = AppendOptions {
            limits: None,
            wake: Wake::Only(std::slice::from_ref(&participant.participant_id)),
        };
        self.append(&caller.scope_id, Some(&participant), append, decide)
            .await?;
        Ok(())
    }

    async fn do_unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        // Asked as a read of the inbox: the same live grant a claim needs.
        let (state, participant) = self.caller(caller, PeerOperation::Claim).await?;
        // Only a principal participant's (#1890) received batch is ever handed over again: a
        // step's receipt stays exactly-once.
        if participant.delivery_mode != PeerDeliveryMode::Pull {
            let message = "only a principal participant reads its unacknowledged messages again";
            return refuse(ErrorCode::PeerUnsupported, message);
        }
        let limits = self.limits_of(&participant);
        let id = &participant.participant_id;
        let mut held: Vec<_> = (state.messages.values())
            .filter_map(|message| {
                let delivery = message.deliveries.get(id)?;
                (delivery.state == PeerDeliveryState::Received).then(|| (delivery.seq, message.clone()))
            })
            .collect();
        held.sort_by_key(|(seq, _)| *seq);
        let received = held.len();
        let picked = pick(
            held.into_iter().map(|(_, message)| message),
            lower(bounds.max_messages, limits.max_batch_messages),
            lower(bounds.max_bytes, limits.max_batch_bytes),
        );
        let attempts = PeerQueryOptions {
            max_delivery_attempts: Some(limits.max_delivery_attempts),
        };
        let pending = claimable_peer_deliveries(&state, id, self.now(), attempts).len();
        let mut messages = try_join_all(picked.iter().map(|m| self.hand(&state, m, &participant))).await?;
        for message in &mut messages {
            message.redelivery = true;
        }
        Ok(PeerUnacknowledged {
            messages,
            remaining: received - picked.len() + pending,
        })
    }

    async fn do_acknowledge(&self, caller: &PeerCaller, message_ids: Vec<String>) -> Result<PeerAckResult> {
        let (_, participant) = self.caller(caller, PeerOperation::Acknowledge).await?;
        let answer = Slot::new();
        let decide = {
            let (this, caller, answer) = (self.clone(), caller.clone(), answer.clone());
            move |state: &PeerScopeState| {
                let current = this.check(state, &caller)?;
                let mut result = PeerAckResult::default();
                let mut fresh = Vec::new();
                let mut seen = HashSet::new();
                for id in message_ids.iter().filter(|id| seen.insert(*id)) {
                    let delivery = (state.messages.get(id)).and_then(|m| m.deliveries.get(&current.participant_id));
                    match delivery.map(|delivery| delivery.state) {
                        Some(PeerDeliveryState::Received) => {
                            fresh.push(id.clone());
                            result.acknowledged.push(id.clone());
                        }
                        Some(PeerDeliveryState::Acknowledged) => result.acknowledged.push(id.clone()),
                        _ => result.not_acknowledged.push(id.clone()),
                    }
                }
                answer.set(result);
                Ok((!fresh.is_empty()).then(|| {
                    PeerEvent::MessageAcknowledged(PeerEventMessageAcknowledged {
                        seq: 0,
                        at: this.at(state),
                        recipient: current.participant_id.clone(),
                        generation: current.generation,
                        message_ids: fresh,
                    })
                }))
            }
        };
        let options = AppendOptions::default();
        self.append(&caller.scope_id, Some(&participant), options, decide)
            .await?;
        Ok(answer.take().unwrap_or_default())
    }

    async fn do_wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        let (_, participant) = self.caller(caller, PeerOperation::Wait).await?;
        let limits = self.limits_of(&participant);
        let timeout_ms = options.timeout_ms.max(0).min(limits.inbox_wait_max_ms);
        let ready = {
            let (this, caller) = (self.clone(), caller.clone());
            move || {
                let (this, caller) = (this.clone(), caller.clone());
                async move {
                    let state = this.journal().state(&caller.scope_id).await?;
                    this.check(&state, &caller)?;
                    let attempts = PeerQueryOptions {
                        max_delivery_attempts: Some(limits.max_delivery_attempts),
                    };
                    let pending = claimable_peer_deliveries(&state, &caller.participant_id, this.now(), attempts).len();
                    Result::Ok((pending > 0).then_some(PeerWaitOutcome::Ready { pending }))
                }
            }
        };
        if let Some(outcome) = ready().await? {
            return Ok(outcome);
        }
        let signal = options.signal.unwrap_or_else(AbortSignal::never);
        if signal.aborted() {
            return Ok(PeerWaitOutcome::Cancelled);
        }
        let (ended, ending) = Promise::with_resolver();
        let id = self.0.next_waiter.replace(self.0.next_waiter.get() + 1);
        let finish: Rc<dyn Fn(Result<PeerWaitOutcome>)> = {
            let (this, scope_id, ending) = (self.clone(), caller.scope_id.clone(), Cell::new(Some(ending)));
            Rc::new(move |outcome| {
                let Some(ending) = ending.take() else { return };
                this.0.waiters.borrow_mut().retain(|waiter| waiter.id != id);
                // The wait ended: its participant no longer reads `listening` (#2254).
                this.presence_changed(&scope_id);
                ending.resolve(outcome);
            })
        };
        let wake: Rc<dyn Fn()> = {
            let finish = finish.clone();
            Rc::new(move || {
                let (looking, finish) = (ready(), finish.clone());
                spawn(async move {
                    if let Some(outcome) = looking.await.transpose() {
                        finish(outcome);
                    }
                });
            })
        };
        self.0.waiters.borrow_mut().push(Waiter {
            id,
            scope_id: caller.scope_id.clone(),
            participant_id: caller.participant_id.clone(),
            generation: caller.generation,
            wake: wake.clone(),
        });
        // Its participant reads `listening` while this waits (#2254).
        self.presence_changed(&caller.scope_id);
        let _aborted = {
            let finish = finish.clone();
            signal.on_abort(move |_| finish(Ok(PeerWaitOutcome::Cancelled)))
        };
        let _timer = Timeout::new(unsigned(timeout_ms), move || finish(Ok(PeerWaitOutcome::Timeout)));
        // A message committed after the look above and before this waiter was added woke nobody: look again.
        wake();
        ended.await
    }

    // ------------------------------------------------------------ operator reads

    async fn do_participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        let state = self.journal().state(scope_id).await?;
        let now = self.now();
        let smaller = |a: String, b: String| {
            if orrery_js::string::compare(&b, &a).is_lt() {
                b
            } else {
                a
            }
        };
        let snapshots = state.participants.values().map(async |participant| {
            let id = &participant.participant_id;
            let live = live_peer_deliveries(&state, id);
            let waiting: Vec<_> = (live.iter().map(|queued| &queued.message.envelope))
                .filter(|envelope| orrery_js::date::parse(&envelope.expires_at).is_some_and(|at| at > now))
                .collect();
            let last_received_at = (state.messages.values())
                .filter_map(|message| message.deliveries.get(id))
                .filter(|delivery| delivery.received_via.is_some())
                .map(|delivery| delivery.updated_at.clone())
                .reduce(|a, b| {
                    if orrery_js::string::compare(&b, &a).is_gt() {
                        b
                    } else {
                        a
                    }
                });
            PeerParticipantSnapshot {
                presence: self.presence_of(participant).await,
                participant: (**participant).clone(),
                queue_depth: Some(i64::try_from(waiting.len()).unwrap_or(i64::MAX)),
                oldest_pending_at: (waiting.iter().map(|envelope| envelope.created_at.clone()))
                    .reduce(smaller)
                    .map(Some),
                last_received_at,
            }
        });
        Ok(join_all(snapshots).await)
    }

    async fn do_messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        let state = self.journal().state(scope_id).await?;
        let of = filter.participant_id.as_deref().filter(|id| !id.is_empty());
        let mut records: Vec<_> = (state.messages.values())
            .filter(|message| of.is_none_or(|id| peer_message_involves(message, id)))
            .filter(|message| {
                (filter.state).is_none_or(|wanted| message.deliveries.values().any(|d| d.state == wanted))
            })
            .cloned()
            .collect();
        records.sort_by(|a, b| {
            let (a, b) = (&a.envelope, &b.envelope);
            orrery_js::string::compare(&a.created_at, &b.created_at)
                .then_with(|| orrery_js::string::compare(&a.message_id, &b.message_id))
        });
        let limit = filter.limit.unwrap_or(50).min(MAX_MESSAGES_PAGE);
        let page = paged_messages(&records, filter.cursor.as_deref(), limit)?;
        Ok(PeerPage {
            items: page.items.iter().map(|message| without_body(message)).collect(),
            next_cursor: page.next_cursor,
        })
    }

    async fn do_cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        let sender = match &actor {
            PeerCancelActor::Sender { caller } if caller.scope_id != scope_id => return Err(not_found()),
            PeerCancelActor::Sender { caller } => Some(self.caller(caller, PeerOperation::Cancel).await?.1),
            PeerCancelActor::Operator { .. } => None,
        };
        if self.journal().state(scope_id).await?.scope.is_none() {
            return Err(not_found());
        }
        let (by, principal_id) = match &actor {
            PeerCancelActor::Sender { .. } => (PeerCancelledBy::Sender, None),
            PeerCancelActor::Operator { principal_id } => (PeerCancelledBy::Operator, Some(principal_id.clone())),
        };
        let decide = {
            let (this, message_id) = (self.clone(), message_id.to_owned());
            let (actor, principal_id) = (actor.clone(), principal_id.clone());
            move |state: &PeerScopeState| {
                let message = state.messages.get(&message_id).ok_or_else(not_found)?;
                if let PeerCancelActor::Sender { caller } = &actor {
                    let current = this.check(state, caller)?;
                    if message.envelope.sender.participant_id != current.participant_id {
                        return Err(not_found());
                    }
                }
                if live_deliveries(message).next().is_none() {
                    let states: Vec<_> = message.deliveries.values().map(|delivery| delivery.state).collect();
                    return Err(
                        refusal(ErrorCode::PeerState, "every delivery is already received or ended")
                            .with_details(json!({ "states": states })),
                    );
                }
                Ok(Some(PeerEvent::MessageCancelled(PeerEventMessageCancelled {
                    principal_id: principal_id.clone(),
                    ..PeerEventMessageCancelled::new(0, this.at(state), message_id.clone(), by)
                })))
            }
        };
        let options = AppendOptions::default();
        self.append(scope_id, sender.as_deref(), options, decide).await?;
        self.audit(PeerAuditFact {
            message_id: Some(message_id.to_owned()),
            reason: Some(by.as_str().to_owned()),
            principal_id,
            participant_id: match actor {
                PeerCancelActor::Sender { caller } => Some(caller.participant_id),
                PeerCancelActor::Operator { .. } => None,
            },
            ..PeerAuditFact::new(PeerAuditAction::Cancelled, scope_id)
        });
        Ok(())
    }

    // ---------------------------------------------------------------- internals

    fn journal(&self) -> &Rc<dyn MailboxJournal> {
        &self.0.options.journal
    }

    fn now(&self) -> i64 {
        self.0.options.clock.now()
    }

    /// The time for an event decided against `state`: now, or the journal's last event time if the
    /// clock stepped back since. Journal time never goes backwards (the reducer refuses it), so a
    /// wall-clock step back delays time-based decisions rather than wedging the scope.
    fn at_ms(&self, state: &PeerScopeState) -> i64 {
        let last = state.last_at.as_deref().and_then(orrery_js::date::parse);
        self.now().max(last.unwrap_or(i64::MIN))
    }

    fn at(&self, state: &PeerScopeState) -> String {
        iso_from_ms(self.at_ms(state))
    }

    fn limits_of(&self, participant: &PeerParticipant) -> PeerLimits {
        (self.0.seats.borrow().get(&participant.participant_id)).map_or(self.0.limits, |limits| *limits)
    }

    /// Presence now (#2254): `terminal` for a closed participant, otherwise the live source's
    /// answer, given whether a wait of the participant's current generation is in this process. With
    /// no source, or one that fails, `unknown`: never a guess.
    async fn presence_of(&self, participant: &Arc<PeerParticipant>) -> PeerPresence {
        if participant.state == PeerParticipantState::Closed {
            return PeerPresence::Terminal;
        }
        let Some(source) = &self.0.options.presence else {
            return PeerPresence::Unknown;
        };
        let waiting = self.0.waiters.borrow().iter().any(|waiter| {
            waiter.scope_id == participant.scope_id
                && waiter.participant_id == participant.participant_id
                && waiter.generation == participant.generation
        });
        let presence = source(participant.clone(), PeerPresenceFacts { waiting });
        presence.await.unwrap_or(PeerPresence::Unknown)
    }

    fn audit(&self, fact: PeerAuditFact) {
        if let Some(audit) = &self.0.options.audit {
            audit(fact);
        }
    }

    fn lifecycle(&self, kind: PeerLifecycleKind, scope_id: &str, participant_id: &str, generation: i64) {
        if let Some(tell) = &self.0.options.on_lifecycle {
            tell(&PeerLifecycleEvent {
                kind,
                scope_id: scope_id.to_owned(),
                participant_id: participant_id.to_owned(),
                generation,
            });
        }
    }

    async fn visible(&self, reference: &PeerArtifactRef, viewer: &Arc<PeerParticipant>) -> Result<bool> {
        // Fail closed: with no verifier wired, nothing proves a reference readable, so none is.
        match &self.0.options.artifact_visible {
            Some(visible) => visible(reference.clone(), viewer.clone()).await,
            None => Ok(false),
        }
    }

    async fn authorize(&self, check: PeerAuthorityCheck) -> Result<()> {
        let Some(authorize) = &self.0.options.authorize else {
            return Ok(());
        };
        authorize(check).await.map_err(|error| {
            if error.is(ErrorCode::PeerForbidden) {
                return error;
            }
            refusal(
                ErrorCode::PeerForbidden,
                "the run's owner may not use peer collaboration now",
            )
            .with_details(json!({}))
            .with_cause(error)
        })
    }

    /// The participant as the journal holds it (open or closed), or `PEER_NOT_FOUND`.
    async fn participant(&self, scope_id: &str, participant_id: &str) -> Result<Arc<PeerParticipant>> {
        let state = self.journal().state(scope_id).await?;
        state.participants.get(participant_id).cloned().ok_or_else(not_found)
    }

    /// The verified caller's current record, or the refusal for a missing, closed or stale one.
    fn check<'a>(&self, state: &'a PeerScopeState, caller: &PeerCaller) -> Result<&'a Arc<PeerParticipant>> {
        let participant = state.participants.get(&caller.participant_id).ok_or_else(not_found)?;
        if participant.state == PeerParticipantState::Closed {
            return refuse(ErrorCode::PeerClosed, "the participant is closed");
        }
        if participant.generation != caller.generation {
            return Err(
                refusal(ErrorCode::PeerStale, "a newer generation holds this participant")
                    .with_details(json!({ "generation": caller.generation })),
            );
        }
        Ok(participant)
    }

    /// Read and check the caller, then ask the owner's live grant for `operation`.
    async fn caller(
        &self,
        caller: &PeerCaller,
        operation: PeerOperation,
    ) -> Result<(Rc<PeerScopeState>, Arc<PeerParticipant>)> {
        let state = self.journal().state(&caller.scope_id).await?;
        let Some(scope) = &state.scope else {
            return Err(not_found());
        };
        let participant = self.check(&state, caller)?.clone();
        let check = PeerAuthorityCheck {
            operation,
            scope_id: caller.scope_id.clone(),
            root_run_id: scope_root_run_id(scope).unwrap_or_default().to_owned(),
            owner_principal_id: participant.owner_principal_id.clone(),
            participant_id: Some(participant.participant_id.clone()),
            binding: binding_kind(&participant),
        };
        if let Err(error) = self.authorize(check).await {
            // The owner may no longer collaborate: the participant goes, and its queue with it,
            // rather than waiting for the step to end while every call is refused.
            let _ = self.revoke_participant(&caller.scope_id, &participant).await;
            return Err(error);
        }
        Ok((state, participant))
    }

    /// Close `participant` as revoked, once, and say so in the audit.
    async fn revoke_participant(&self, scope_id: &str, participant: &Arc<PeerParticipant>) -> Result<bool> {
        let decide = {
            let (this, id) = (self.clone(), participant.participant_id.clone());
            move |state: &PeerScopeState| {
                let now = state.participants.get(&id);
                Ok(now.and_then(|now| this.closing(state, now, PeerCloseReason::Revoked)))
            }
        };
        let options = AppendOptions::default();
        let result = self.append(scope_id, Some(participant), options, decide).await?;
        if result.event.is_none() {
            return Ok(false);
        }
        let reason = match binding_kind(participant) {
            PeerBindingKind::Principal => "peers.participate no longer granted",
            PeerBindingKind::Step => "peers.use no longer granted",
        };
        self.audit(PeerAuditFact {
            participant_id: Some(participant.participant_id.clone()),
            principal_id: Some(participant.owner_principal_id.clone()),
            reason: Some(reason.to_owned()),
            ..PeerAuditFact::new(PeerAuditAction::Revoked, scope_id)
        });
        let id = &participant.participant_id;
        self.lifecycle(PeerLifecycleKind::Closed, scope_id, id, participant.generation);
        Ok(true)
    }

    async fn hand(
        &self,
        state: &PeerScopeState,
        message: &PeerMessageRecord,
        recipient: &Arc<PeerParticipant>,
    ) -> Result<PeerHandedMessage> {
        let envelope = &message.envelope;
        let sender = (state.participants.get(&envelope.sender.participant_id)).ok_or_else(not_found)?;
        let mut artifact_refs = Vec::new();
        for reference in &envelope.artifact_refs {
            if self.visible(reference, recipient).await? {
                artifact_refs.push(reference.clone());
            }
        }
        let delivery = message.deliveries.get(&recipient.participant_id);
        Ok(PeerHandedMessage {
            message_id: envelope.message_id.clone(),
            sender: PeerHandedSender {
                participant_id: sender.participant_id.clone(),
                label: sender.label.clone(),
                role: sender.role.clone(),
            },
            kind: envelope.kind,
            priority: envelope.priority,
            intent: envelope.intent,
            created_at: envelope.created_at.clone(),
            in_reply_to: envelope.in_reply_to.clone(),
            thread_id: envelope.thread_id.clone(),
            body: envelope.body.clone(),
            dropped_refs: envelope.artifact_refs.len() - artifact_refs.len(),
            artifact_refs,
            redelivery: delivery.is_some_and(|delivery| delivery.redelivery == Some(true)),
        })
    }

    /// Append for `participant`'s run (under its lease fence), then tell listeners and waiters.
    async fn append(
        &self,
        scope_id: &str,
        participant: Option<&PeerParticipant>,
        options: AppendOptions<'_>,
        decide: impl Fn(&PeerScopeState) -> Decision + 'static,
    ) -> Result<MailboxAppendResult> {
        let append = MailboxAppendOptions {
            limits: options.limits,
            guard: self.guard_for(participant.and_then(step_run_of)),
        };
        let result = self.journal().append(scope_id, Rc::new(decide), append).await?;
        if let Some(event) = &result.event {
            self.changed(scope_id, event.seq(), options.wake);
        }
        Ok(result)
    }

    /// The guard for one write, run under the journal's lock: the run's lease fence, and the fence
    /// of the call the write is made for (`with_peer_write_fence`), as it stands when the write is
    /// asked for.
    fn guard_for(&self, run_id: Option<&str>) -> Option<WriteGuard> {
        let lease = run_id.zip(self.0.options.guard.clone()).map(|(run_id, guard)| {
            let run_id = run_id.to_owned();
            Rc::new(move || guard(&run_id)) as WriteGuard
        });
        match (lease, peer_write_fence()) {
            (Some(lease), Some(call)) => Some(Rc::new(move || {
                lease()?;
                call()
            })),
            (lease, call) => lease.or(call),
        }
    }

    fn changed(&self, scope_id: &str, seq: i64, wake: Wake<'_>) {
        // What a write sets off is not the writing call's own: never held to its fence.
        outside_peer_write_fence(|| {
            // Whoever re-reads for this change reads presence too: a presence-only one due is not
            // needed.
            if let Some(pending) = self.0.presence_windows.borrow_mut().get_mut(scope_id) {
                *pending = false;
            }
            self.0.listeners.emit(&PeerChange {
                scope_id: scope_id.to_owned(),
                seq,
            });
            self.wake(scope_id, wake);
        });
    }

    fn wake(&self, scope_id: &str, who: Wake<'_>) {
        let woken: Vec<_> = (self.0.waiters.borrow().iter())
            .filter(|waiter| waiter.scope_id == scope_id)
            .filter(|waiter| match who {
                Wake::All => true,
                Wake::Only(ids) => ids.contains(&waiter.participant_id),
            })
            .map(|waiter| waiter.wake.clone())
            .collect();
        for wake in woken {
            wake();
        }
    }
}

#[async_trait(?Send)]
impl PeerService for JournalPeerService {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        let this = self.clone();
        finish(async move { this.do_register(input).await }).await
    }

    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        let this = self.clone();
        finish(async move { this.do_advance(input).await }).await
    }

    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        let (this, scope_id, participant_id) = (self.clone(), scope_id.to_owned(), participant_id.to_owned());
        finish(async move { this.do_close(&scope_id, &participant_id, reason).await }).await
    }

    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        let (this, caller) = (self.clone(), caller.clone());
        finish(async move { this.do_discover(&caller, page).await }).await
    }

    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        let (this, caller) = (self.clone(), caller.clone());
        finish(async move { this.do_send(&caller, input).await }).await
    }

    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        let (this, caller) = (self.clone(), caller.clone());
        finish(async move { this.do_claim(&caller, options).await }).await
    }

    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        let (this, caller, claim_id) = (self.clone(), caller.clone(), claim_id.to_owned());
        finish(async move { this.do_confirm(&caller, &claim_id).await }).await
    }

    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        let (this, caller, claim_id) = (self.clone(), caller.clone(), claim_id.to_owned());
        finish(async move { this.do_release(&caller, &claim_id, options).await }).await
    }

    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        let (this, caller) = (self.clone(), caller.clone());
        finish(async move { this.do_unacknowledged(&caller, bounds).await }).await
    }

    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        let (this, caller, message_ids) = (self.clone(), caller.clone(), message_ids.to_vec());
        finish(async move { this.do_acknowledge(&caller, message_ids).await }).await
    }

    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        let (this, caller) = (self.clone(), caller.clone());
        finish(async move { this.do_wait(&caller, options).await }).await
    }

    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        self.do_participants(scope_id).await
    }

    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.do_messages(scope_id, filter).await
    }

    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        let state = self.journal().state(scope_id).await?;
        Ok(state.messages.get(message_id).map(|message| (**message).clone()))
    }

    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        let (this, scope_id, message_id) = (self.clone(), scope_id.to_owned(), message_id.to_owned());
        finish(async move { this.do_cancel(&scope_id, &message_id, actor).await }).await
    }

    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription {
        self.0.listeners.subscribe(move |change| listener(change))
    }

    fn on_presence_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Option<Subscription> {
        Some(self.0.presence_listeners.subscribe(move |change| listener(change)))
    }
}

fn check_delivery_mode(mode: PeerDeliveryMode) -> Result<()> {
    if PEER_SUPPORTED_DELIVERY_MODES.contains(&mode.as_str()) {
        return Ok(());
    }
    refuse(
        ErrorCode::PeerUnsupported,
        &format!("delivery mode \"{mode}\" is reserved"),
    )
}

fn binding_kind(participant: &PeerParticipant) -> PeerBindingKind {
    if is_principal(participant) {
        PeerBindingKind::Principal
    } else {
        PeerBindingKind::Step
    }
}

/// Its node grants `receive`, and its session can.
fn receives(participant: &PeerParticipant) -> bool {
    participant.can.contains(&PeerAction::Receive) && participant.delivery_mode != PeerDeliveryMode::None
}

fn live_deliveries(message: &PeerMessageRecord) -> impl Iterator<Item = &PeerDelivery> {
    (message.deliveries.values()).filter(|delivery| is_live_peer_delivery(delivery.state))
}

/// The message ids `participant`'s current generation holds under `claim_id`; at least one.
fn held_under(state: &PeerScopeState, participant: &PeerParticipant, claim_id: &str) -> Result<Vec<String>> {
    let held: Vec<_> = (state.messages.values())
        .filter(|message| {
            let delivery = message.deliveries.get(&participant.participant_id);
            delivery.is_some_and(|delivery| {
                delivery.state == PeerDeliveryState::Claimed
                    && (delivery.claim.as_ref())
                        .is_some_and(|claim| claim.claim_id == claim_id && claim.generation == participant.generation)
            })
        })
        .map(|message| message.envelope.message_id.clone())
        .collect();
    if held.is_empty() {
        return refuse(
            ErrorCode::PeerStale,
            "the claim is unknown, lapsed or of another generation",
        );
    }
    Ok(held)
}

/// The first of `messages` within both bounds, and always at least one.
fn pick(
    messages: impl Iterator<Item = Arc<PeerMessageRecord>>,
    max_messages: i64,
    max_bytes: i64,
) -> Vec<Arc<PeerMessageRecord>> {
    let mut picked = Vec::new();
    let mut bytes = 0;
    for message in messages {
        if i64::try_from(picked.len()).map_or(true, |count| count >= max_messages) {
            break;
        }
        let size = peer_body_bytes(&message.envelope.body);
        if !picked.is_empty() && bytes + size > max_bytes {
            break;
        }
        bytes += size;
        picked.push(message);
    }
    picked
}

fn lower(asked: Option<i64>, most: i64) -> i64 {
    asked.unwrap_or(most).min(most)
}

fn unsigned(ms: i64) -> u64 {
    u64::try_from(ms).unwrap_or(0)
}

/// A repeated registration must name what the first did (`PeerService::register`): groups, binding,
/// role, label, owner, actions, steering, inbox turns and bridge origin. A new attempt or delivery
/// mode is `advance_generation`'s, not a mismatch.
fn same_registration(existing: &PeerParticipant, input: &PeerRegistration) -> bool {
    existing.groups == input.groups
        && existing.binding == input.binding
        && existing.role == input.role
        && existing.label == input.label
        && existing.owner_principal_id == input.owner_principal_id
        && existing.can == input.can
        && existing.steer == input.steer
        && existing.inbox_turns == input.inbox_turns
        && existing.bridged == input.bridged
}

fn without_body(message: &PeerMessageRecord) -> PeerMessageRecord {
    PeerMessageRecord {
        envelope: Arc::new(PeerEnvelope {
            body: String::new(),
            ..(*message.envelope).clone()
        }),
        ..message.clone()
    }
}
