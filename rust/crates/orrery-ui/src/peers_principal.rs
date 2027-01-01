//! A coordinator thread as a principal participant in peer collaboration (#1890, protocol 2.104;
//! experimental flags `peer-collaboration` and `coordinator`, ADR 0013 and ADR 0014): `peers.join`,
//! `peers.send`, `peers.inbox` and `peers.ack`.
//!
//! Nothing here is a second peer service. The thread's participant is registered in, and every
//! operation goes through, the one `PeerService` the steps' tools, checkpoint delivery, the bridge
//! and the operator reads use, so its sends are durable, ordered, bounded and acknowledged exactly as
//! a step's are, and the service asks the principal's live `peers.participate` (and that it may still
//! read the scope's root run) before each one (the peer authority).
//!
//! Who participates is never named in the params. The guard binds the caller (`mutation_actor`) and
//! the daemon names the coordinator thread the call is made for: the approved action's `via` (join and
//! send, which are made only as approved coordinator actions) or the gateway's read on behalf of the
//! thread (`MethodContext::coordinator_thread`, inbox and acknowledge). The participant's address is
//! derived from the scope, that principal and that thread (`principal_peer_participant_id`). Before
//! anything is read or written, the thread must be open and owned by the caller: a thread that is
//! someone else's, closed or unknown answers `PEER_NOT_FOUND`, exactly as a participant that does not
//! exist. So a coordinator thread may participate only as its owner, and never as another thread.
//!
//! A call with no thread (a person's own client) answers `PEER_UNSUPPORTED`: a principal
//! participating with no coordinator thread stays reserved.
//!
//! An inbox read is replayable until acknowledged, so nothing has to be settled once its answer is
//! delivered. A read first returns this participant's received, unacknowledged messages again (same
//! ids, flagged `redelivery`: possibly seen before; `PeerService::unacknowledged`, which writes nothing
//! and spends no delivery attempt). Only when there are none does it claim its next waiting messages
//! and confirm them (`received`) at once, before it answers: a confirmation that fails gives the claim
//! back unused. So whatever happens to the answer afterwards (a refusal by the gateway's checks, a
//! result the coordinator service withholds at its last turn, session or authority check, a daemon
//! that goes away after journaling it), the batch is not stranded: the same thread's next read
//! returns it, and `peers.ack` retires it. Acknowledging is idempotent (an already acknowledged id is
//! acknowledged again, a no-op), and an id never handed to this participant is not acknowledged. The
//! participant is the scope's, principal's and thread's own (`principal_peer_participant_id`), so no
//! other thread or principal reads or acknowledges its batch. Since a new batch is claimed only once
//! every earlier one is acknowledged, what is held unacknowledged is one claim's batch (or one per
//! concurrent read), and a replay is bounded as a claim is; a coordinator that never acknowledges
//! sees that batch again rather than newer messages, which wait (and expire) as pending. A step
//! participant's receipt is unchanged: exactly once, never replayed.
//!
//! What it reads is data. Its inbox carries the verified sender and the fixed notice
//! (`PEER_PRINCIPAL_CONTENT_NOTICE`); nothing a peer writes reaches the coordinator except as a read's
//! answer, and every change the coordinator makes from it is still an action a person decides.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, finish};
use orrery_core::peers::{
    PeerBatchBounds, PeerCaller, PeerClaimBatch, PeerClaimOptions, PeerHandedMessage, PeerPageRequest,
    PeerParticipantSnapshot, PeerRegistration, PeerReleaseOptions, PeerSendInput, PeerService,
    principal_peer_participant_id,
};
use orrery_core::util::hash::sha256;
use orrery_model::{
    CoordinatorVia, PeerAction, PeerAttempt, PeerBinding, PeerBindingPrincipal, PeerDeliveredVia, PeerDeliveryMode,
    PeerIntent, PeerParticipantState, PeerPresence, PeerScope, PeerScopeRun,
};
use orrery_protocol::generated::peers::{PEER_PRINCIPAL_CONTENT_NOTICE, PEER_PRINCIPAL_DIRECTORY_MAX};
use orrery_protocol::{
    PeerBridgeHandedMessageSender, PeerPrincipalDirectoryEntry, PeerPrincipalHandedMessage, PeersAckParams,
    PeersAckResult, PeersInboxParams, PeersInboxResult, PeersJoinParams, PeersJoinResult, PeersSendParams,
    PeersSendResult,
};

use crate::peers_model::{PeerRunScope, peer_not_found, principal_participant_view};

/// The label every principal participant shows its peers. Which person or thread is never shown to agents.
pub const PRINCIPAL_PARTICIPANT_LABEL: &str = "Coordinator";
/// Its role, as a peer's `peers_list` shows it.
pub const PRINCIPAL_PARTICIPANT_ROLE: &str = "coordinator";

/// The scope of a run's root, or `RUN_NOT_FOUND` (`PeersModel::scope_of`), by the run's id.
pub type PeerScopeOf = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<PeerRunScope>>>;
/// The owner of an open coordinator thread, by its id; `None` for one that is closed, purged or unknown.
pub type ThreadOwner = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Option<String>>>>;

pub struct PrincipalPeersOptions {
    pub service: Rc<dyn PeerService>,
    pub scope_of: PeerScopeOf,
    pub thread_owner: ThreadOwner,
    /// A group's participant bound (`collaboration.groups.<name>.maxParticipants`), when it has one.
    pub group_bound: Option<Rc<dyn Fn(&str) -> Option<i64>>>,
}

/// Who a call is for: the guard-bound caller, and the thread the daemon made it for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrincipalPeersCaller {
    pub principal_id: Option<String>,
    /// The approved action's route; set only by the daemon's coordinator execution path.
    pub via: Option<CoordinatorVia>,
    /// The thread a coordinator read is made for; set only by the daemon's coordinator read path.
    pub thread: Option<String>,
}

/// A peer send's idempotency key: the approved action's, so a repeated execution is one message.
pub fn principal_send_key(action: &str) -> String {
    format!("coordinator:{}", sha256(action))
}

fn unsupported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::PeerUnsupported, message)
}

struct Who {
    principal_id: String,
    thread: String,
}

#[derive(Clone)]
pub struct PrincipalPeersModel(Rc<PrincipalPeersOptions>);

pub fn principal_peers_model(options: PrincipalPeersOptions) -> PrincipalPeersModel {
    PrincipalPeersModel(Rc::new(options))
}

impl PrincipalPeersModel {
    fn service(&self) -> &Rc<dyn PeerService> {
        &self.0.service
    }

    /// The verified principal and thread, refusing a thread that is not the caller's own open one. An
    /// action's `via` must name the thread a read named, if both are present.
    async fn who(&self, caller: &PrincipalPeersCaller, action: bool) -> Result<Who> {
        if action && caller.via.is_none() {
            return Err(unsupported(
                "a principal participant joins and sends only as an approved coordinator action",
            ));
        }
        let named = caller.via.as_ref().map(|via| &via.coordinator);
        let (Some(principal_id), Some(thread)) = (&caller.principal_id, named.or(caller.thread.as_ref())) else {
            return Err(unsupported(
                "a principal participant is a coordinator thread; a call with no thread is reserved",
            ));
        };
        if let (Some(named), Some(read_for)) = (named, &caller.thread)
            && read_for != named
        {
            return Err(peer_not_found());
        }
        // Cross-principal refusal: only the thread's owner participates as it, and only while it is open.
        if (self.0.thread_owner)(thread.clone()).await?.as_ref() != Some(principal_id) {
            return Err(peer_not_found());
        }
        Ok(Who {
            principal_id: principal_id.clone(),
            thread: thread.clone(),
        })
    }

    /// The thread's participant in the run's scope as its current generation, or the refusal.
    async fn participant_of(&self, run_id: &str, caller: &PrincipalPeersCaller, action: bool) -> Result<PeerCaller> {
        let who = self.who(caller, action).await?;
        let scope_id = (self.0.scope_of)(run_id.to_owned()).await?.scope_id;
        let participant_id = principal_peer_participant_id(&scope_id, &who.principal_id, &who.thread);
        let found = self.snapshot(&scope_id, &participant_id).await?;
        let participant = found.ok_or_else(peer_not_found)?.participant;
        if participant.state == PeerParticipantState::Closed {
            return Err(OrreryError::new(
                ErrorCode::PeerClosed,
                "this thread's participation is closed; join again from a new thread",
            ));
        }
        Ok(PeerCaller {
            scope_id,
            participant_id,
            generation: participant.generation,
        })
    }

    async fn snapshot(&self, scope_id: &str, participant_id: &str) -> Result<Option<PeerParticipantSnapshot>> {
        let snapshots = self.service().participants(scope_id).await?;
        Ok((snapshots.into_iter()).find(|snapshot| snapshot.participant.participant_id == participant_id))
    }

    async fn directory(&self, caller: &PeerCaller) -> Result<Vec<PeerPrincipalDirectoryEntry>> {
        let page = PeerPageRequest {
            cursor: None,
            limit: Some(PEER_PRINCIPAL_DIRECTORY_MAX),
        };
        let page = self.service().discover(caller, page).await?;
        Ok((page.items.into_iter())
            .map(|entry| PeerPrincipalDirectoryEntry {
                participant_id: entry.participant_id,
                label: entry.label,
                role: entry.role,
                node_id: entry.node_id,
                groups: entry.groups,
                delivery_mode: entry.delivery_mode,
                presence: entry.presence,
                steer: entry.steer,
                receives: entry.receives,
            })
            .collect())
    }

    pub async fn join(&self, params: PeersJoinParams, caller: &PrincipalPeersCaller) -> Result<PeersJoinResult> {
        let Who { principal_id, thread } = self.who(caller, true).await?;
        let PeerRunScope { scope_id, root_run_id } = (self.0.scope_of)(params.run_id).await?;
        // Only groups the scope's own participants already use: a thread joins a collaboration that
        // exists, never opens one. A group nobody is in answers as one that does not exist.
        let mut open = self.service().participants(&scope_id).await?;
        open.retain(|snapshot| {
            snapshot.participant.state == PeerParticipantState::Registered
                && matches!(snapshot.participant.binding, PeerBinding::Step(_))
        });
        for group in &params.groups {
            if !open.iter().any(|open| open.participant.groups.contains(group)) {
                return Err(peer_not_found());
            }
        }
        let mut bounds = IndexMap::new();
        if let Some(bound_of) = &self.0.group_bound {
            for group in &params.groups {
                if let Some(bound) = bound_of(group) {
                    bounds.insert(group.clone(), bound);
                }
            }
        }
        let registration = PeerRegistration {
            scope: PeerScope::Run(PeerScopeRun {
                scope_id: scope_id.clone(),
                root_run_id,
            }),
            binding: PeerBinding::Principal(PeerBindingPrincipal {
                principal_id: principal_id.clone(),
                thread_id: Some(thread.clone()),
            }),
            groups: params.groups,
            role: Some(PRINCIPAL_PARTICIPANT_ROLE.to_owned()),
            label: PRINCIPAL_PARTICIPANT_LABEL.to_owned(),
            owner_principal_id: principal_id,
            attempt: PeerAttempt::new(thread),
            can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
            delivery_mode: PeerDeliveryMode::Pull,
            steer: false,
            inbox_turns: 0,
            bridged: None,
            limits: None,
            max_participants: (!bounds.is_empty()).then_some(bounds),
        };
        let registered = self.service().register(registration).await?;
        let own = PeerCaller {
            scope_id: scope_id.clone(),
            participant_id: registered.participant_id.clone(),
            generation: registered.generation,
        };
        let snapshot = self.snapshot(&scope_id, &registered.participant_id).await?;
        let snapshot = snapshot.unwrap_or(PeerParticipantSnapshot {
            participant: registered,
            presence: PeerPresence::Unknown,
            queue_depth: None,
            oldest_pending_at: None,
            last_received_at: None,
        });
        Ok(PeersJoinResult {
            // It was registered as a principal's just now, so there is always a view of it.
            participant: principal_participant_view(&snapshot).ok_or_else(peer_not_found)?,
            peers: self.directory(&own).await?,
        })
    }

    pub async fn send(&self, params: PeersSendParams, caller: &PrincipalPeersCaller) -> Result<PeersSendResult> {
        let own = self.participant_of(&params.run_id, caller, true).await?;
        // `who` refused a call with no `via`.
        let action = caller.via.as_ref().map(|via| via.action.as_str()).unwrap_or_default();
        let input = PeerSendInput {
            to: params.to,
            body: params.body,
            kind: params.kind,
            priority: params.priority,
            // Never `steer`: putting words into a running turn is `message_agent`'s, with its own card.
            intent: Some(PeerIntent::Inbox),
            in_reply_to: params.in_reply_to,
            thread_id: params.thread_id,
            artifact_refs: Vec::new(),
            idempotency_key: principal_send_key(action),
        };
        let sent = self.service().send(&own, input).await?;
        Ok(PeersSendResult {
            message_id: sent.message_id,
            replayed: sent.replayed,
            recipients: count(sent.recipients),
            expires_at: sent.expires_at,
        })
    }

    pub async fn inbox(&self, params: PeersInboxParams, caller: &PrincipalPeersCaller) -> Result<PeersInboxResult> {
        let own = self.participant_of(&params.run_id, caller, false).await?;
        let peers = self.directory(&own).await?;
        // What this thread was handed and has not acknowledged comes back first, flagged `redelivery`.
        let bounds = PeerBatchBounds {
            max_messages: params.max_messages,
            max_bytes: None,
        };
        let held = self.service().unacknowledged(&own, bounds).await?;
        let (messages, remaining) = if held.messages.is_empty() {
            // Nothing outstanding: the next waiting messages, received before the read answers. From
            // here on a lost answer leaves them unacknowledged, so the next read returns them again.
            let (service, max_messages) = (self.service().clone(), params.max_messages);
            let claimed = finish(async move { receive(&*service, &own, max_messages).await }).await?;
            (claimed.messages, claimed.remaining)
        } else {
            (held.messages, held.remaining)
        };
        Ok(PeersInboxResult {
            notice: PEER_PRINCIPAL_CONTENT_NOTICE.to_owned(),
            messages: messages.into_iter().map(handed).collect(),
            remaining: count(remaining),
            peers,
        })
    }

    pub async fn ack(&self, params: PeersAckParams, caller: &PrincipalPeersCaller) -> Result<PeersAckResult> {
        let own = self.participant_of(&params.run_id, caller, false).await?;
        let result = self.service().acknowledge(&own, &params.message_ids).await?;
        Ok(PeersAckResult {
            acknowledged: result.acknowledged,
            not_acknowledged: result.not_acknowledged,
        })
    }
}

/// Claim the participant's next waiting messages and confirm them.
async fn receive(service: &dyn PeerService, own: &PeerCaller, max_messages: Option<i64>) -> Result<PeerClaimBatch> {
    let options = PeerClaimOptions {
        max_messages,
        ..PeerClaimOptions::via(PeerDeliveredVia::Tools)
    };
    let claimed = service.claim(own, options).await?;
    if let Some(claim_id) = &claimed.claim_id
        && let Err(error) = service.confirm(own, claim_id).await
    {
        // Not received: given back unused, claimable again at once and unmarked.
        let unused = PeerReleaseOptions {
            may_have_reached: false,
            unused: true,
        };
        let _ = service.release(own, claim_id, unused).await;
        return Err(error);
    }
    Ok(claimed)
}

fn count(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn handed(message: PeerHandedMessage) -> PeerPrincipalHandedMessage {
    PeerPrincipalHandedMessage {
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
        dropped_refs: count(message.dropped_refs),
        redelivery: message.redelivery,
    }
}
