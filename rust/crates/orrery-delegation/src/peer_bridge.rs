//! The delegation bridge for peer collaboration (#376, plan §2.7; experimental flag
//! `peer-collaboration`): agents of a delegated remote run (#883) join the parent's collaboration group.
//! Each scope keeps its one home (the daemon that owns its root run); the bridge only moves messages
//! between the two. From packages/daemon/src/delegation/peer-bridge.ts.
//!
//! - **Mirrors.** Every participant of the bridged group on one side gets a mirror on the other: a
//!   participant registered with `bridged: { workspaceId, remoteParticipantId }`, whose id is derived from
//!   that origin (so registering it again returns the same one, and a reconnect or a delegating session
//!   recovered from its receipt finds it). A mirror carries the real participant's label, role and grant.
//!   Each pass reads both ends' recorded mirrors (matched by the other end's workspace and the origin
//!   participant), never a map kept in memory, so a recovered delegating session reconciles them too. A
//!   mirror whose participant went away or no longer has the same grant is retired (closed) before that
//!   pass forwards anything, so nothing goes through it under a grant its origin no longer holds. Only a
//!   mirror whose participant closed normally, with the same grant, drains first: the messages that
//!   participant sent before it closed (already admitted on its own side) still go out as its mirror in
//!   that pass, and the mirror closes after the forwarding.
//! - **Each delegated run's mirrors are its own.** One scope may hold the mirrors of several delegated
//!   runs, on the same remote too. An end lists only the mirrors registered under its own binding, so one
//!   run's bridge never reads another's as mirrors whose origin went away.
//! - **The end.** Once the delegated run ended and its last pass ran, [`PeerBridge::close`] closes every
//!   mirror still open on both ends: nobody pumps them again. Each end is closed whatever the other does.
//! - **Forwarding is delivery to a mirror.** A message sent to a mirror waits in the mirror's mailbox like
//!   any other. The bridge claims it there, sends it on the other side as the sender's mirror to the real
//!   recipient, and confirms the claim. Each end admits it under its own rules and grants, so authority is
//!   checked at both ends (the remote under its enrolled principal, the home under the parent run owner).
//! - **Idempotent both ways.** The forwarded copy's idempotency key is the original message's id and the
//!   recipient's, and the far end's journal says who has one (`counterparts`). So a pass that forwarded and
//!   then lost its confirmation (a dropped connection, a delegating session recovered from its receipt) is
//!   a replay: one message for each recipient, never two. A claim that is never confirmed lapses and comes
//!   back by the service's own rules.
//! - **Its bounds.** A release before 0.12 put only the original's id in the key. `counterparts` reads a
//!   scope's first 10,000 messages and one answer holds 10,000 entries, so a copy that is not listed may
//!   still exist: before a message that came back is sent under the key of today, the far end is asked
//!   whether it holds the older one. If it does and nothing says whose copy that is, only a replay under
//!   the older key passes; anything else is refused and its sender told, rather than delivered twice. A key
//!   is held as long as the service keeps it (`idempotency_retention_ms` after its message ended).
//! - **Refusals come back.** When the far end refuses a forward (the recipient closed, a limit, a grant),
//!   the sender gets a `status` message from the recipient's mirror saying so. That message is the
//!   refusal's durable record: the original is settled only once it is written, and a write that fails
//!   leaves the claim to be tried again (a repeat write is a replay). A failure that is not a refusal
//!   releases the claim as possibly delivered and ends the pass, to be tried again at the next.
//! - **What does not cross.** Artifact references do not cross daemons in this release: they are dropped
//!   and the body says how many. `in_reply_to` and `thread_id` are translated to the other side's ids when
//!   this bridge forwarded the message they name; otherwise they are left out. The translation is read back
//!   from the journals when memory does not have it (a forwarded copy's key names its original,
//!   `counterparts`), so it survives a recovered delegating session. Only what a bridge's own mirrors sent
//!   is a copy: every other participant chooses its keys itself.
//!
//! Transport: a [`PeerBridgeEnd`] is what one side offers the pump, in the types of the bridge methods
//! (protocol 2.102). [`LocalPeerBridgeEnd`] serves it over a `PeerService`; the remote end over the
//! delegation connection is `peer_bridge_remote`'s, and the parent's `DaemonSession` runs
//! [`PeerBridge::pump`] on its poll.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::errors::auth_forbidden;
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Promise, Result};
use orrery_contracts::agents::TurnCollaborationLimits;
use orrery_core::peers::{
    PeerClaimOptions, PeerMessageFilter, PeerRegistration, PeerReleaseOptions, PeerSendInput, PeerService,
    is_peer_error_code,
};
use orrery_model::{
    PEER_MESSAGE_ID_SCHEMA, PEER_PARTICIPANT_ID_SCHEMA, PeerAction, PeerAttempt, PeerBinding, PeerBindingStep,
    PeerBridgedOrigin, PeerCloseReason, PeerDeliveredVia, PeerDeliveryMode, PeerMessageKind, PeerParticipant,
    PeerParticipantState, PeerScope, RunCollaboration,
};
use orrery_protocol::{
    HelloResult, PeerBridgeCaller, PeerBridgeHandedMessage, PeerBridgeHandedMessageSender, PeerBridgeParticipant,
    PeerBridgeParticipantBridged, PeersBridgeClaimResult, PeersBridgeMirrorParamsOf, PeersBridgeSendParamsInput,
    PeersBridgeSendResult,
};

/// The `collaboration` to record for one admission, from the field the caller sent. Refused
/// (`NOT_SUPPORTED`) by a daemon that does not take it; refused like any other forbidden statement when it
/// names this daemon's own workspace (a bridge never mirrors a daemon into itself) or a workspace other
/// than the admission's own `origin`.
pub fn collaboration_to_record(
    field: Option<RunCollaboration>,
    takes: bool,
    workspace_id: Option<&str>,
    origin_workspace_id: Option<&str>,
) -> Result<Option<RunCollaboration>> {
    let Some(field) = field else { return Ok(None) };
    if !takes {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            "this daemon does not take the collaboration admit field",
        ));
    }
    if workspace_id == Some(field.workspace_id.as_str()) {
        return Err(auth_forbidden());
    }
    if origin_workspace_id.is_some_and(|origin| origin != field.workspace_id) {
        return Err(auth_forbidden());
    }
    Ok(Some(field))
}

/// The remote takes the `collaboration` admit field: by `admitFields`, never by protocol minor.
pub fn takes_collaboration(hello: &HelloResult) -> bool {
    takes_field(hello, "collaboration")
}

/// The daemon lists `field` in its `hello.admitFields`.
pub(crate) fn takes_field(hello: &HelloResult, field: &str) -> bool {
    let fields = hello.admit_fields.iter().flatten();
    fields.into_iter().any(|listed| listed == field)
}

/// What one side of the bridge offers the pump.
#[async_trait(?Send)]
pub trait PeerBridgeEnd {
    /// The daemon workspace this side runs in.
    fn workspace_id(&self) -> &str;
    /// Every participant of the bridged group on this side, with this bridge's own mirrors and no other's.
    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>>;
    /// The mirror of `of` (a participant of the other side), registered once; its caller.
    async fn mirror(&self, of: PeersBridgeMirrorParamsOf, from_workspace_id: &str) -> Result<PeerBridgeCaller>;
    /// Close the mirror of a participant that closed on the other side.
    async fn close_mirror(&self, mirror: &PeerBridgeCaller) -> Result<()>;
    async fn claim(&self, r#as: &PeerBridgeCaller, limits: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult>;
    async fn confirm(&self, r#as: &PeerBridgeCaller, claim_id: &str) -> Result<()>;
    async fn release(&self, r#as: &PeerBridgeCaller, claim_id: &str, may_have_reached: bool) -> Result<()>;
    async fn send(&self, r#as: &PeerBridgeCaller, input: PeersBridgeSendParamsInput) -> Result<PeersBridgeSendResult>;
    /// Every forwarded copy this bridge's mirrors sent on this side, as `(copy id, what it copies)`, read
    /// from its journal's first 10,000 messages ([`bridged_copy`], [`BridgedOrigin::read`]). A copy whose key
    /// names no recipient is listed with the one it went to, then as its key has it: a release before 0.12
    /// reads only the latter, and lists nothing else. An end that has none leaves the translation to memory.
    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
}

/// The prefix of a forwarded copy's idempotency key; `refused:` follows it for a refusal's status.
const BRIDGE_KEY_PREFIX: &str = "bridge:";

/// What a forwarded copy copies: the original message, for one of its recipients.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgedOrigin<'a> {
    pub message_id: &'a str,
    /// `None` of a copy that a release before 0.12 sent: its key names the message only.
    pub recipient_id: Option<&'a str>,
}

impl<'a> BridgedOrigin<'a> {
    /// What `copied` says, as `counterparts` gives it: `<message id>:<recipient id>`. `None` when it names
    /// no message.
    pub fn read(copied: &'a str) -> Option<Self> {
        let (message_id, recipient_id) = match copied.split_once(':') {
            Some((message, recipient)) => (message, Some(recipient)),
            None => (copied, None),
        };
        let named = PEER_MESSAGE_ID_SCHEMA.accepts(&message_id.into())
            && recipient_id.is_none_or(|id| PEER_PARTICIPANT_ID_SCHEMA.accepts(&id.into()));
        named.then_some(BridgedOrigin {
            message_id,
            recipient_id,
        })
    }
}

/// What a forwarded copy's key says it copies, or `None` for any other key (a refusal's included). Says
/// nothing of who sent it: only a bridge's own mirror sends copies.
pub fn bridged_copy(idempotency_key: &str) -> Option<&str> {
    idempotency_key
        .strip_prefix(BRIDGE_KEY_PREFIX)
        .filter(|copied| BridgedOrigin::read(copied).is_some())
}

/// A role that is not empty: an empty one is left out of what crosses the bridge.
fn named(role: Option<String>) -> Option<String> {
    role.filter(|role| !role.is_empty())
}

/// The key a forwarded copy is admitted under: the original and the recipient, so a repeat is a replay, and
/// a message to several agents of the far end is copied for each of them.
pub fn bridged_idempotency_key(message_id: &str, recipient_id: &str) -> String {
    format!("{BRIDGE_KEY_PREFIX}{message_id}:{recipient_id}")
}

/// The key of the `status` that tells a sender what was refused; the refused recipient's mirror sends it.
fn refusal_key(message_id: &str) -> String {
    format!("{BRIDGE_KEY_PREFIX}refused:{message_id}")
}

/// A bridge end over this daemon's own `PeerService`.
#[derive(Clone)]
pub struct LocalPeerBridgeEnd {
    pub service: Rc<dyn PeerService>,
    pub scope: PeerScope,
    pub workspace_id: String,
    /// The bridged group.
    pub group: String,
    /// The binding mirrors register under: the delegated step's on the parent, the remote run's on the
    /// remote.
    pub binding: PeerBindingStep,
    pub attempt: PeerAttempt,
    /// Whose `peers.use` the mirrors run under on this side.
    pub owner_principal_id: String,
}

impl LocalPeerBridgeEnd {
    fn scope_id(&self) -> &str {
        scope_id(&self.scope)
    }

    /// Everyone in the scope, whatever their groups.
    pub(crate) async fn everyone(&self) -> Result<Vec<PeerParticipant>> {
        let snapshots = self.service.participants(self.scope_id()).await?;
        Ok(snapshots.into_iter().map(|snapshot| snapshot.participant).collect())
    }

    /// The bridged group's participants, mirrors included.
    pub(crate) async fn members(&self) -> Result<Vec<PeerParticipant>> {
        let mut members = self.everyone().await?;
        members.retain(|participant| participant.groups.contains(&self.group));
        Ok(members)
    }

    /// Whether `mirror` was registered under this end's binding: by the bridge of that delegated step, not
    /// another's.
    fn bound_here(&self, mirror: &PeerParticipant) -> bool {
        matches!(
            &mirror.binding,
            PeerBinding::Step(step)
                if step.run_id == self.binding.run_id && step.delegation_id == self.binding.delegation_id
        )
    }

    /// Whether `participant` is a mirror registered through this end: by its owner, for its run and
    /// delegation.
    pub(crate) fn holds(&self, participant: &PeerParticipant) -> bool {
        participant.bridged.is_some()
            && participant.owner_principal_id == self.owner_principal_id
            && self.bound_here(participant)
    }
}

pub(crate) fn scope_id(scope: &PeerScope) -> &str {
    match scope {
        PeerScope::Run(run) => &run.scope_id,
        PeerScope::Workspace(workspace) => &workspace.scope_id,
    }
}

pub(crate) fn wire_participant(participant: PeerParticipant) -> PeerBridgeParticipant {
    PeerBridgeParticipant {
        participant_id: participant.participant_id,
        scope_id: participant.scope_id,
        generation: participant.generation,
        label: participant.label,
        role: named(participant.role),
        groups: participant.groups,
        can: participant.can,
        state: participant.state,
        bridged: participant.bridged.map(|origin| PeerBridgeParticipantBridged {
            workspace_id: origin.workspace_id,
            remote_participant_id: origin.remote_participant_id,
        }),
    }
}

fn caller(wire: &PeerBridgeCaller) -> orrery_core::peers::PeerCaller {
    orrery_core::peers::PeerCaller {
        scope_id: wire.scope_id.clone(),
        participant_id: wire.participant_id.clone(),
        generation: wire.generation,
    }
}

#[async_trait(?Send)]
impl PeerBridgeEnd for LocalPeerBridgeEnd {
    fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>> {
        let mut members = self.members().await?;
        members.retain(|participant| participant.bridged.is_none() || self.bound_here(participant));
        Ok(members.into_iter().map(wire_participant).collect())
    }

    async fn mirror(&self, of: PeersBridgeMirrorParamsOf, from_workspace_id: &str) -> Result<PeerBridgeCaller> {
        // A mirror receives by the bridge's claims, which the tools mode allows.
        let delivery_mode = match of.can.contains(&PeerAction::Receive) {
            true => PeerDeliveryMode::Tools,
            false => PeerDeliveryMode::None,
        };
        let registered = self
            .service
            .register(PeerRegistration {
                scope: self.scope.clone(),
                binding: PeerBinding::Step(self.binding.clone()),
                groups: vec![self.group.clone()],
                role: named(of.role),
                label: of.label,
                owner_principal_id: self.owner_principal_id.clone(),
                attempt: PeerAttempt {
                    workspace_id: Some(from_workspace_id.to_owned()),
                    ..self.attempt.clone()
                },
                can: of.can,
                delivery_mode,
                steer: false,
                inbox_turns: 0,
                bridged: Some(PeerBridgedOrigin {
                    workspace_id: from_workspace_id.to_owned(),
                    remote_participant_id: of.participant_id,
                }),
                limits: None,
                max_participants: None,
            })
            .await?;
        Ok(PeerBridgeCaller {
            scope_id: self.scope_id().to_owned(),
            participant_id: registered.participant_id,
            generation: registered.generation,
        })
    }

    async fn close_mirror(&self, mirror: &PeerBridgeCaller) -> Result<()> {
        self.service
            .close(&mirror.scope_id, &mirror.participant_id, PeerCloseReason::RunEnded)
            .await
    }

    async fn claim(&self, r#as: &PeerBridgeCaller, limits: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult> {
        let options = PeerClaimOptions {
            via: PeerDeliveredVia::Tools,
            max_messages: Some(limits.max_batch_messages),
            max_bytes: Some(limits.max_batch_bytes),
        };
        let batch = self.service.claim(&caller(r#as), options).await?;
        let messages = batch.messages.into_iter().map(|message| PeerBridgeHandedMessage {
            message_id: message.message_id,
            sender: PeerBridgeHandedMessageSender {
                participant_id: message.sender.participant_id,
                label: message.sender.label,
                role: message.sender.role,
            },
            kind: message.kind,
            priority: message.priority,
            intent: message.intent,
            created_at: message.created_at,
            in_reply_to: message.in_reply_to,
            thread_id: message.thread_id,
            body: message.body,
            artifact_refs: message.artifact_refs,
            dropped_refs: message.dropped_refs as i64,
            redelivery: message.redelivery,
        });
        Ok(PeersBridgeClaimResult {
            claim_id: batch.claim_id,
            messages: messages.collect(),
            remaining: batch.remaining as i64,
        })
    }

    async fn confirm(&self, r#as: &PeerBridgeCaller, claim_id: &str) -> Result<()> {
        self.service.confirm(&caller(r#as), claim_id).await
    }

    async fn release(&self, r#as: &PeerBridgeCaller, claim_id: &str, may_have_reached: bool) -> Result<()> {
        let options = PeerReleaseOptions {
            may_have_reached,
            unused: false,
        };
        self.service.release(&caller(r#as), claim_id, options).await
    }

    async fn send(&self, r#as: &PeerBridgeCaller, input: PeersBridgeSendParamsInput) -> Result<PeersBridgeSendResult> {
        let sent = self
            .service
            .send(
                &caller(r#as),
                PeerSendInput {
                    to: input.to,
                    body: input.body,
                    kind: input.kind,
                    priority: input.priority,
                    intent: input.intent,
                    in_reply_to: input.in_reply_to,
                    thread_id: input.thread_id,
                    artifact_refs: Vec::new(),
                    idempotency_key: input.idempotency_key,
                },
            )
            .await?;
        Ok(PeersBridgeSendResult {
            message_id: sent.message_id,
            replayed: sent.replayed,
            recipients: sent.recipients as i64,
            expires_at: sent.expires_at,
        })
    }

    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        // Only what this bridge's own mirrors sent is a copy: any other participant chooses its keys
        // itself, so one that looks like a copy's says nothing.
        let mut mirrors = self.everyone().await?;
        mirrors.retain(|participant| self.holds(participant));
        let mirrors: HashSet<String> = mirrors.into_iter().map(|mirror| mirror.participant_id).collect();
        let mut pairs = Vec::new();
        let mut cursor = None;
        for _ in 0..50 {
            let filter = PeerMessageFilter {
                limit: Some(200),
                cursor,
                ..Default::default()
            };
            let found = self.service.messages(self.scope_id(), filter).await?;
            for message in found.items {
                let envelope = &message.envelope;
                if !mirrors.contains(&envelope.sender.participant_id) {
                    continue;
                }
                let Some(copied) = bridged_copy(&envelope.idempotency_key) else {
                    continue;
                };
                let names_no_recipient =
                    BridgedOrigin::read(copied).is_some_and(|origin| origin.recipient_id.is_none());
                if let ([recipient], true) = (&envelope.recipients[..], names_no_recipient) {
                    pairs.push((envelope.message_id.clone(), format!("{copied}:{recipient}")));
                }
                pairs.push((envelope.message_id.clone(), copied.to_owned()));
            }
            cursor = found.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(pairs)
    }
}

/// What one pass did, for the session's log. Ids and counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerBridgePass {
    pub mirrored: usize,
    pub closed: usize,
    pub forwarded: usize,
    pub replayed: usize,
    pub refused: usize,
    /// The pass stopped at a failure that is not a refusal; the rest waits for the next pass.
    pub interrupted: Option<String>,
}

/// `end`, held to `signal` as read at each operation: once it aborts, the operation under way is no longer
/// waited for and no other starts, so a pass or a close over it stops there. An operation already handed to
/// the journal or the remote may still take effect; every one is safe to repeat.
pub struct BoundedPeerBridgeEnd {
    pub end: Rc<dyn PeerBridgeEnd>,
    pub signal: Rc<dyn Fn() -> AbortSignal>,
}

impl BoundedPeerBridgeEnd {
    /// `work` on the end, which goes on by itself when it is no longer waited for.
    async fn within<T: Clone + 'static>(
        &self,
        work: impl AsyncFnOnce(&dyn PeerBridgeEnd) -> Result<T> + 'static,
    ) -> Result<T> {
        let signal = (self.signal)();
        let out_of_time = || Err(OrreryError::plain("out of time"));
        if signal.aborted() {
            return out_of_time();
        }
        // Whichever is first: what the work comes to, or the abort, also where that is what ends the work.
        let (settled, settle) = Promise::with_resolver();
        let settle = Rc::new(settle);
        let _stop = signal.on_abort({
            let settle = settle.clone();
            move |_| settle.resolve(out_of_time())
        });
        let end = self.end.clone();
        drop(Promise::start(async move { settle.resolve(work(&*end).await) }));
        settled.await
    }
}

#[async_trait(?Send)]
impl PeerBridgeEnd for BoundedPeerBridgeEnd {
    fn workspace_id(&self) -> &str {
        self.end.workspace_id()
    }

    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>> {
        self.within(async |end| end.participants().await).await
    }

    async fn mirror(&self, of: PeersBridgeMirrorParamsOf, from_workspace_id: &str) -> Result<PeerBridgeCaller> {
        let from = from_workspace_id.to_owned();
        self.within(async move |end| end.mirror(of, &from).await).await
    }

    async fn close_mirror(&self, mirror: &PeerBridgeCaller) -> Result<()> {
        let mirror = mirror.clone();
        self.within(async move |end| end.close_mirror(&mirror).await).await
    }

    async fn claim(&self, r#as: &PeerBridgeCaller, limits: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult> {
        let mirror = r#as.clone();
        self.within(async move |end| end.claim(&mirror, limits).await).await
    }

    async fn confirm(&self, r#as: &PeerBridgeCaller, claim_id: &str) -> Result<()> {
        let (mirror, claim) = (r#as.clone(), claim_id.to_owned());
        self.within(async move |end| end.confirm(&mirror, &claim).await).await
    }

    async fn release(&self, r#as: &PeerBridgeCaller, claim_id: &str, may_have_reached: bool) -> Result<()> {
        let (mirror, claim) = (r#as.clone(), claim_id.to_owned());
        self.within(async move |end| end.release(&mirror, &claim, may_have_reached).await)
            .await
    }

    async fn send(&self, r#as: &PeerBridgeCaller, input: PeersBridgeSendParamsInput) -> Result<PeersBridgeSendResult> {
        let mirror = r#as.clone();
        self.within(async move |end| end.send(&mirror, input).await).await
    }

    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        self.within(async |end| end.counterparts().await).await
    }
}

/// What closing the bridge did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerBridgeClosing {
    /// Mirrors closed, on both ends.
    pub closed: usize,
    /// The first failure of each end that could not be closed; closing again takes up what is left.
    pub failed: Vec<String>,
}

/// The two ends of one delegation, and the messages known to have crossed.
#[derive(Clone)]
pub struct PeerBridge(Rc<Inner>);

struct Inner {
    /// The parent's side: the scope's home.
    home: Rc<dyn PeerBridgeEnd>,
    /// The delegated run's side.
    remote: Rc<dyn PeerBridgeEnd>,
    limits: TurnCollaborationLimits,
    crossed: RefCell<Crossed>,
    /// Whether this pass already read the journals' copies (once per pass, only when memory misses).
    recalled: Cell<bool>,
    running: RefCell<Option<Promise<PeerBridgePass>>>,
}

/// What crossed the bridge, either way.
#[derive(Default)]
struct Crossed {
    /// A copy's id to its original's.
    originals: HashMap<String, String>,
    /// An original's id to its copies' ids, by recipient (`None` when the key named none).
    copies: HashMap<String, IndexMap<Option<String>, String>>,
}

impl Crossed {
    fn add(&mut self, copy: &str, origin: BridgedOrigin<'_>) {
        self.originals.insert(copy.to_owned(), origin.message_id.to_owned());
        let copies = self.copies.entry(origin.message_id.to_owned()).or_default();
        copies.insert(origin.recipient_id.map(str::to_owned), copy.to_owned());
    }

    /// The original of `message_id`, or its copy for `recipient`.
    fn exact(&self, message_id: &str, recipient: &str) -> Option<String> {
        let copy = || self.copies.get(message_id)?.get(&Some(recipient.to_owned()));
        self.originals.get(message_id).or_else(copy).cloned()
    }

    fn latest_copy(&self, message_id: &str) -> Option<String> {
        self.copies.get(message_id)?.values().last().cloned()
    }

    /// Who has a copy of `message_id`, as far as `recipient` is concerned.
    fn held_by(&self, message_id: &str, recipient: &str) -> Held {
        let Some(copies) = self.copies.get(message_id) else {
            return Held::NotListed;
        };
        if copies.contains_key(&Some(recipient.to_owned())) {
            return Held::ByIt;
        }
        // A release before 0.12 sent no more than one: where it is said whose that is, it is another's.
        match copies.get(&None) {
            None => Held::NotListed,
            Some(unnamed) if copies.iter().any(|(to, copy)| to.is_some() && copy == unnamed) => Held::NotByIt,
            Some(_) => Held::BySomeone,
        }
    }
}

/// Whether `far` holds the key of `copy` for `sender`. Asked with a message from the sender to itself, which no
/// release admits: a key that is held is a conflict, and only then is the recipient looked at.
async fn holds_key(
    far: &dyn PeerBridgeEnd,
    sender: &PeerBridgeCaller,
    copy: PeersBridgeSendParamsInput,
) -> Result<bool> {
    let to_itself = PeersBridgeSendParamsInput {
        to: vec![sender.participant_id.clone()],
        ..copy
    };
    match far.send(sender, to_itself).await {
        Ok(_) => Ok(true),
        Err(error) if error.is(ErrorCode::PeerIdempotencyConflict) => Ok(true),
        Err(error) if error.is(ErrorCode::PeerNotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether a recipient has a copy of a message, as the journals say.
enum Held {
    ByIt,
    NotByIt,
    /// There is one under the key of a release before 0.12, and the far end does not say whose it is.
    BySomeone,
    /// None that this recipient could have is listed. A list has an end, so that alone proves nothing.
    NotListed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Home,
    Remote,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Side::Home => "home",
            Side::Remote => "remote",
        }
    }

    fn other(self) -> Side {
        match self {
            Side::Home => Side::Remote,
            Side::Remote => Side::Home,
        }
    }
}

/// Mirrors that a side holds, read from its own records each pass: real id on the other side to mirror.
type MirrorMap = IndexMap<String, PeerBridgeParticipant>;
/// A side's participants that are not mirrors, by id.
type RealMap = HashMap<String, PeerBridgeParticipant>;

/// Where a recorded mirror stands against its origin as this pass read it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The origin is open with the same grant; the mirror carries messages both ways.
    Live,
    /// The origin closed with the same grant (its step ended). For the rest of this pass its mirror sends
    /// only what the origin had sent before it closed (already admitted on the origin's side), and what
    /// waits for it is refused by the far end; then it closes.
    Draining,
    /// The mirror is closed, or its origin is gone or no longer has the same grant. Nothing is delivered
    /// through it.
    Retired,
}

fn standing(origin: Option<&PeerBridgeParticipant>, mirror: &PeerBridgeParticipant) -> Standing {
    let Some(origin) = origin.filter(|origin| same_grant(origin, mirror)) else {
        return Standing::Retired;
    };
    match (mirror.state, origin.state) {
        (PeerParticipantState::Closed, _) => Standing::Retired,
        (_, PeerParticipantState::Closed) => Standing::Draining,
        _ => Standing::Live,
    }
}

fn same_grant(a: &PeerBridgeParticipant, b: &PeerBridgeParticipant) -> bool {
    a.can.len() == b.can.len() && a.can.iter().all(|action| b.can.contains(action))
}

fn caller_of(participant: &PeerBridgeParticipant) -> PeerBridgeCaller {
    PeerBridgeCaller {
        scope_id: participant.scope_id.clone(),
        participant_id: participant.participant_id.clone(),
        generation: participant.generation,
    }
}

fn real_of(all: Vec<PeerBridgeParticipant>) -> RealMap {
    let real = all.into_iter().filter(|participant| participant.bridged.is_none());
    real.map(|participant| (participant.participant_id.clone(), participant))
        .collect()
}

/// A forwarding from one side's mirrors to the other side's real participants.
struct Crossing<'a> {
    side: Side,
    /// The real participants of `side`, who send.
    real: &'a RealMap,
    /// The real participants of the far side, who receive.
    far_real: &'a RealMap,
    /// Real participant on the far side to its mirror on `side`.
    held: &'a MirrorMap,
    /// Real participant on `side` to its mirror on the far side.
    far_held: &'a MirrorMap,
}

impl PeerBridge {
    pub fn new(home: Rc<dyn PeerBridgeEnd>, remote: Rc<dyn PeerBridgeEnd>, limits: TurnCollaborationLimits) -> Self {
        PeerBridge(Rc::new(Inner {
            home,
            remote,
            limits,
            crossed: RefCell::default(),
            recalled: Cell::new(false),
            running: RefCell::default(),
        }))
    }

    /// Mirror both ways, then forward what waits for mirrors on each side. Never two at once: a call while
    /// a pass runs is told of that pass.
    pub fn pump(&self) -> Promise<PeerBridgePass> {
        let mut running = self.0.running.borrow_mut();
        let inner = self.0.clone();
        running
            .get_or_insert_with(|| {
                Promise::spawn(async move {
                    let pass = inner.pass().await;
                    inner.running.take();
                    pass
                })
            })
            .clone()
    }

    /// The delegated run ended: close every mirror still open on both ends, whatever their origins' state.
    /// What still waits for one becomes undeliverable. Never fails; safe to call again.
    pub async fn close(&self) -> PeerBridgeClosing {
        let closing = RefCell::default();
        // Side by side: an end that is slow or gone takes none of the other's time.
        tokio::join!(
            self.0.close_side(Side::Home, &closing),
            self.0.close_side(Side::Remote, &closing),
        );
        closing.into_inner()
    }
}

impl Inner {
    fn end(&self, side: Side) -> &dyn PeerBridgeEnd {
        match side {
            Side::Home => &*self.home,
            Side::Remote => &*self.remote,
        }
    }

    /// Read the journals' copies, once in a pass.
    async fn recall(&self) -> Result<()> {
        if self.recalled.replace(true) {
            return Ok(());
        }
        for end in [&self.home, &self.remote] {
            for (copy, copied) in end.counterparts().await? {
                // Read here again: a remote of an older release lists any key that looks like a copy's.
                if let Some(origin) = BridgedOrigin::read(&copied) {
                    self.crossed.borrow_mut().add(&copy, origin);
                }
            }
        }
        Ok(())
    }

    /// The other side's id for `message_id`, in a message to `recipient`: from memory, else from what the
    /// journals record. Of several copies the recipient's own, else the latest.
    async fn translate(&self, message_id: Option<&str>, recipient: &str) -> Result<Option<String>> {
        let Some(message_id) = message_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let exact = || self.crossed.borrow().exact(message_id, recipient);
        if let Some(known) = exact() {
            return Ok(Some(known));
        }
        self.recall().await?;
        Ok(exact().or_else(|| self.crossed.borrow().latest_copy(message_id)))
    }

    /// The mirrors `side` holds of the other side's participants: by the verified workspace and origin.
    fn recorded_mirrors(&self, side: Side, all: &[PeerBridgeParticipant]) -> MirrorMap {
        let workspace = self.end(side.other()).workspace_id();
        let mirrors = all.iter().filter_map(|participant| {
            let origin = participant.bridged.as_ref()?;
            (origin.workspace_id == workspace).then(|| (origin.remote_participant_id.clone(), participant.clone()))
        });
        mirrors.collect()
    }

    /// Mirror `from`'s real participants on the other side when it does not record a mirror of them yet (a
    /// recovered delegating session starts from the recorded mirrors, not from memory).
    async fn register(&self, from: Side, all: &[PeerBridgeParticipant], recorded: &MirrorMap) -> Result<usize> {
        let mut mirrored = 0;
        for participant in all {
            if participant.bridged.is_some()
                || participant.state == PeerParticipantState::Closed
                || recorded.contains_key(&participant.participant_id)
            {
                continue;
            }
            let of = PeersBridgeMirrorParamsOf {
                participant_id: participant.participant_id.clone(),
                label: participant.label.clone(),
                role: named(participant.role.clone()),
                can: participant.can.clone(),
            };
            let to = self.end(from.other());
            match to.mirror(of, self.end(from).workspace_id()).await {
                Ok(_) => mirrored += 1,
                // A mirror closed earlier stays closed; anything else is retried at the next pass.
                Err(error) if error.is(ErrorCode::PeerClosed) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(mirrored)
    }

    /// Close the mirrors held of `from`'s participants whose standing against their origin is `which`: the
    /// retired ones before any forwarding (an origin gone or with another grant), the draining ones after
    /// it (an origin that closed normally). A mirror never reopens.
    async fn close_mirrors(
        &self,
        from: Side,
        real: &RealMap,
        recorded: &mut MirrorMap,
        which: Standing,
    ) -> Result<usize> {
        let mut closed = 0;
        for (origin, mirror) in recorded {
            if mirror.state == PeerParticipantState::Closed || standing(real.get(origin), mirror) != which {
                continue;
            }
            self.end(from.other()).close_mirror(&caller_of(mirror)).await?;
            mirror.state = PeerParticipantState::Closed;
            closed += 1;
        }
        Ok(closed)
    }

    /// Forward what waits in a side's mirrors to the other side's real participants.
    async fn forward(&self, crossing: Crossing<'_>, tally: &mut PeerBridgePass) -> Result<()> {
        // A retired mirror is never claimed from (it is closed already). A draining one is: what waits for
        // it goes to its closed origin, where the far end refuses it and its sender hears why, as for any
        // closed recipient.
        for (recipient, record) in crossing.held {
            if standing(crossing.far_real.get(recipient), record) == Standing::Retired {
                continue;
            }
            let mirror = caller_of(record);
            let end = self.end(crossing.side);
            loop {
                let batch = end.claim(&mirror, self.limits).await?;
                let Some(claim) = batch.claim_id.filter(|_| !batch.messages.is_empty()) else {
                    break;
                };
                let settled = async {
                    for message in &batch.messages {
                        self.carry(&crossing, recipient, &mirror, message, tally).await?;
                    }
                    end.confirm(&mirror, &claim).await
                };
                if let Err(error) = settled.await {
                    // Some of the batch may have gone: back as possibly delivered; the keys make it a
                    // replay. Never confirmed here: the journal says received only after every forward or
                    // refusal in the batch was written.
                    let _ = end.release(&mirror, &claim, true).await;
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// One claimed message, to `recipient` on the far side as its sender's mirror there.
    async fn carry(
        &self,
        crossing: &Crossing<'_>,
        recipient: &str,
        mirror: &PeerBridgeCaller,
        message: &PeerBridgeHandedMessage,
        tally: &mut PeerBridgePass,
    ) -> Result<()> {
        let sender = &message.sender.participant_id;
        let origin = crossing.real.get(sender);
        let Some(sender_mirror) = crossing.far_held.get(sender) else {
            // Its sender is itself a mirror (never mirrored back) or not mirrored yet.
            let Some(origin) = origin else { return Ok(()) };
            // It closed before it was ever mirrored: never will be, so, as for a closed mirror, there is
            // nobody on the far side to send it as. Settled, not retried forever.
            if origin.state == PeerParticipantState::Closed {
                tally.refused += 1;
                return Ok(());
            }
            // The batch waits for the next pass.
            return Err(OrreryError::plain(format!("participant {sender} is not mirrored yet")));
        };
        // Checked against the sender's grant as this pass read it, not only the mirror's record: a mirror
        // whose origin is gone or has another grant sends nothing. A draining one sends: its origin sent
        // this before it closed, under the same grant.
        if standing(origin, sender_mirror) == Standing::Retired {
            // Its sender's mirror is retired: settled, never delivered under the old grant.
            tally.refused += 1;
            return Ok(());
        }
        let in_reply_to = self.translate(message.in_reply_to.as_deref(), recipient).await?;
        let thread_id = self.translate(message.thread_id.as_deref(), recipient).await?;
        let dropped = message.artifact_refs.len() as i64 + message.dropped_refs;
        let body = match dropped {
            0 => message.body.clone(),
            _ => format!(
                "{}\n\n({dropped} artifact reference(s) not forwarded: references do not cross daemons)",
                message.body
            ),
        };
        let copy = PeersBridgeSendParamsInput {
            to: vec![recipient.to_owned()],
            body,
            kind: Some(message.kind),
            priority: Some(message.priority),
            intent: Some(message.intent),
            in_reply_to,
            thread_id,
            idempotency_key: bridged_idempotency_key(&message.message_id, recipient),
        };
        // The far end checks the sender's grant there.
        let (far, sender_mirror) = (self.end(crossing.side.other()), caller_of(sender_mirror));
        let already = self.already_copied(far, &sender_mirror, message, recipient, &copy);
        let sent = match already.await {
            Ok(true) => {
                tally.replayed += 1;
                return Ok(());
            }
            Ok(false) => far.send(&sender_mirror, copy).await,
            Err(error) => Err(error),
        };
        match sent {
            Ok(sent) => {
                let origin = BridgedOrigin {
                    message_id: &message.message_id,
                    recipient_id: Some(recipient),
                };
                self.crossed.borrow_mut().add(&sent.message_id, origin);
                match sent.replayed {
                    true => tally.replayed += 1,
                    false => tally.forwarded += 1,
                }
            }
            Err(error) if error.is_orrery() && is_peer_error_code(error.code()) => {
                // Refused at the far end: the sender hears it from the recipient's mirror. That status
                // message is the refusal's durable record, so the original is settled only once it is
                // written; a write that fails leaves the claim to be tried again (its key makes a second
                // write a replay).
                let status = PeersBridgeSendParamsInput {
                    to: vec![sender.clone()],
                    body: format!(
                        "Message {} was not delivered across the delegation bridge: {}.",
                        message.message_id,
                        error.code()
                    ),
                    kind: Some(PeerMessageKind::Status),
                    priority: None,
                    intent: None,
                    in_reply_to: Some(message.message_id.clone()),
                    thread_id: None,
                    idempotency_key: refusal_key(&message.message_id),
                };
                self.end(crossing.side).send(mirror, status).await?;
                tally.refused += 1;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Whether `recipient` has a copy of `message` already, from a pass whose confirmation was lost. The
    /// journals say so, whatever the copy holds: a reference in it may be translated in another way by now,
    /// and sending it again would then be refused for its content.
    async fn already_copied(
        &self,
        far: &dyn PeerBridgeEnd,
        sender_mirror: &PeerBridgeCaller,
        message: &PeerBridgeHandedMessage,
        recipient: &str,
        copy: &PeersBridgeSendParamsInput,
    ) -> Result<bool> {
        if !message.redelivery {
            return Ok(false);
        }
        self.recall().await?;
        let held = self.crossed.borrow().held_by(&message.message_id, recipient);
        let older = PeersBridgeSendParamsInput {
            idempotency_key: format!("{BRIDGE_KEY_PREFIX}{}", message.message_id),
            ..copy.clone()
        };
        match held {
            Held::ByIt => return Ok(true),
            Held::NotByIt => return Ok(false),
            Held::NotListed if !holds_key(far, sender_mirror, older.clone()).await? => return Ok(false),
            Held::NotListed | Held::BySomeone => {}
        }
        // Nothing says whose it is. Sent again under its own key it is a replay, and this recipient's, or
        // refused. A refusal stands: it may be this recipient's all the same, who must not get it twice.
        let replayed = far.send(sender_mirror, older).await?;
        let origin = BridgedOrigin {
            message_id: &message.message_id,
            recipient_id: Some(recipient),
        };
        self.crossed.borrow_mut().add(&replayed.message_id, origin);
        Ok(true)
    }

    async fn close_side(&self, side: Side, closing: &RefCell<PeerBridgeClosing>) {
        let closed = async {
            let all = self.end(side).participants().await?;
            for mirror in self.recorded_mirrors(side, &all).values() {
                if mirror.state == PeerParticipantState::Closed {
                    continue;
                }
                self.end(side).close_mirror(&caller_of(mirror)).await?;
                closing.borrow_mut().closed += 1;
            }
            Ok::<_, OrreryError>(())
        };
        if let Err(error) = closed.await {
            let failed = format!("{}: {}", side.name(), error.message());
            closing.borrow_mut().failed.push(failed);
        }
    }

    async fn pass(&self) -> PeerBridgePass {
        self.recalled.set(false);
        let mut tally = PeerBridgePass::default();
        if let Err(error) = self.run(&mut tally).await {
            tally.interrupted = Some(error.message().to_owned());
        }
        tally
    }

    async fn everyone(&self) -> Result<(Vec<PeerBridgeParticipant>, Vec<PeerBridgeParticipant>)> {
        tokio::try_join!(self.home.participants(), self.remote.participants())
    }

    async fn run(&self, tally: &mut PeerBridgePass) -> Result<()> {
        let (home, remote) = self.everyone().await?;
        let at_home = self.recorded_mirrors(Side::Home, &home);
        let at_remote = self.recorded_mirrors(Side::Remote, &remote);
        tally.mirrored += self.register(Side::Remote, &remote, &at_home).await?;
        tally.mirrored += self.register(Side::Home, &home, &at_remote).await?;
        // Read again: the mirrors registered just now are the ones forwarding goes through.
        let (home, remote) = self.everyone().await?;
        let mut at_home = self.recorded_mirrors(Side::Home, &home);
        let mut at_remote = self.recorded_mirrors(Side::Remote, &remote);
        let (home, remote) = (real_of(home), real_of(remote));
        // Retire first, from the same read forwarding uses: a mirror whose origin is gone or no longer has
        // the same grant is closed before anything is delivered through it, so a forwarding failure below
        // cannot keep it open either.
        let retired = Standing::Retired;
        tally.closed += self.close_mirrors(Side::Remote, &remote, &mut at_home, retired).await?;
        tally.closed += self.close_mirrors(Side::Home, &home, &mut at_remote, retired).await?;
        let out = Crossing {
            side: Side::Home,
            real: &home,
            far_real: &remote,
            held: &at_home,
            far_held: &at_remote,
        };
        self.forward(out, tally).await?;
        let back = Crossing {
            side: Side::Remote,
            real: &remote,
            far_real: &home,
            held: &at_remote,
            far_held: &at_home,
        };
        self.forward(back, tally).await?;
        // Only then do the mirrors of participants that closed normally close: what those sent before they
        // closed has gone. A pass that stopped part way leaves them open for the next pass.
        let draining = Standing::Draining;
        tally.closed += self
            .close_mirrors(Side::Remote, &remote, &mut at_home, draining)
            .await?;
        tally.closed += self.close_mirrors(Side::Home, &home, &mut at_remote, draining).await?;
        Ok(())
    }
}
