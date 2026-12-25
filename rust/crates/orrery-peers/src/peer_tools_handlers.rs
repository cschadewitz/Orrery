//! The peer tools' handlers over `PeerService` (#376, ADR 0013 "Peer tools"; experimental flag
//! `peer-collaboration`): the one implementation of [`PeerToolHandlers`] that every route adapts,
//! the ACP relay's `orrery-peers` server, the Claude Agent SDK's in-process `orrery` server and
//! Codex app-server's `orrery` dynamic tools alike, so their rules cannot drift.
//!
//! - The caller is the binding the engine gave the call, never anything in the arguments. With no
//!   binding the call is refused as `NotParticipant`; outside a live turn as `NoTurn`.
//! - Every refusal is a fixed text (`peer_refusal`), chosen by the service's typed code alone. An
//!   error that is not a peer refusal answers [`PEER_TOOL_FAILED`]: its message never reaches the
//!   agent.
//! - `inbox_read` claims a batch and answers with it and a fresh `receipt`, but does not confirm
//!   it: an answer handed out can still be lost on its way. The batch counts as `received` only
//!   when the agent passes that answer's receipt to `inbox_ack`. A batch nobody receipted goes back
//!   as possibly delivered at the turn's end (`settle_receipts`) or at its claim's deadline. A call
//!   that ended before its answer was formed releases the claim untouched.
//! - `peer_send` without a key uses `derived_peer_idempotency_key` from the route's tool-call id.
//!   Where the route supplies a stable id for one tool call (the agent's own), a repeated transport
//!   call of it cannot send twice; where it mints one per call (the relay), the key does not dedup.
//!
//! From packages/agents/src/peer-tools-handlers.ts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{OrreryError, Result, finish};
use orrery_core::peers::{
    PeerCaller, PeerClaimOptions, PeerHandedMessage, PeerLimits, PeerPageRequest, PeerReleaseOptions, PeerSendInput,
    PeerService, PeerWaitOptions, PeerWaitOutcome, derived_peer_idempotency_key,
};
use orrery_guards::peer_tools::{
    InboxAckResult, InboxReadResult, InboxWaitOutcome, InboxWaitResult, PEER_MESSAGE_NOTICE, PEER_TOOL_FAILED,
    PeerInboxMessage, PeerInboxSender, PeerListEntry, PeerSendResult, PeerSteerOutcome, PeerToolBinding,
    PeerToolCallContext, PeerToolHandlers, PeerToolOutcome, PeerToolRefusal, PeerToolRefusalCode, PeersListResult,
    peer_refusal,
};
use orrery_js::buffer::to_base64url;
use orrery_model::{
    InboxAckArgs, InboxReadArgs, InboxWaitArgs, PeerArtifactRef, PeerDeliveredVia, PeerDeliveryMode, PeerErrorCode,
    PeerIntent, PeerSendArgs, PeerToolName, PeersListArgs,
};
use orrery_sys::crypto::random_bytes;

#[derive(Clone, Default)]
pub struct PeerToolHandlerOptions {
    /// The participant's effective limits (`inbox_wait_*_ms`, `max_batch_*`). Default: Orrery's own.
    pub limits: Option<PeerLimits>,
    /// Whether a `steer` request can be tried in the recipient's running turn (#1854). `None`:
    /// never, and `peer_send` says `not-available` for every steer request.
    pub steer_available: Option<Rc<dyn Fn(&PeerToolBinding) -> bool>>,
    /// Told of every call's outcome, for the step's record. Ids and codes only, never bodies.
    pub on_outcome: Option<Rc<dyn Fn(&PeerToolCallRecord)>>,
}

/// One call as the step records it. Never a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerToolCallRecord {
    pub tool: PeerToolName,
    pub participant_id: Option<String>,
    /// Why it was refused; `None` when it was not.
    pub refused: Option<PeerToolRefusalCode>,
    /// The messages the call sent, handed over or acknowledged.
    pub message_ids: Vec<String>,
}

/// The refusal for whatever the service failed with: its peer code, or [`PEER_TOOL_FAILED`] for
/// anything else.
pub fn peer_tool_refusal_for(error: &OrreryError) -> PeerToolRefusal {
    let code = error
        .is_orrery()
        .then(|| PeerErrorCode::parse(error.code().as_str()))
        .flatten();
    match code {
        Some(code) => {
            let limit = error
                .detail("limit")
                .and_then(|limit| limit.as_str().map(str::to_owned));
            peer_refusal(PeerToolRefusalCode::Peer(code), limit.as_deref())
        }
        None => PeerToolRefusal {
            code: PeerToolRefusalCode::Peer(PeerErrorCode::PeerUnavailable),
            text: PEER_TOOL_FAILED.to_owned(),
        },
    }
}

/// A handed message as `inbox_read` shows it: the verified sender, framed under the fixed notice.
pub fn peer_inbox_message(message: &PeerHandedMessage) -> PeerInboxMessage {
    PeerInboxMessage {
        message_id: message.message_id.clone(),
        from: PeerInboxSender {
            id: message.sender.participant_id.clone(),
            label: message.sender.label.clone(),
            role: said(message.sender.role.as_ref()),
        },
        kind: message.kind,
        priority: message.priority,
        sent_at: message.created_at.clone(),
        in_reply_to: said(message.in_reply_to.as_ref()),
        thread_id: said(message.thread_id.as_ref()),
        body: message.body.clone(),
        artifact_refs: message.artifact_refs.iter().map(|r| r.artifact_id.clone()).collect(),
        refs_withheld: (message.dropped_refs > 0).then_some(message.dropped_refs as i64),
        redelivery: message.redelivery.then_some(true),
    }
}

/// A text that says something.
fn said(text: Option<&String>) -> Option<String> {
    text.filter(|text| !text.is_empty()).cloned()
}

/// The five peer tools over a `PeerService`, and the receipt boundary for what `inbox_read` handed
/// out. A tool's answer can be lost between Orrery and the agent (the relay, a dropped connection, a
/// turn that ended), so returning it is not receipt. Knowing a message id is not receipt either: the
/// agent may have it from an earlier answer that carried the same message. So each answer that hands
/// a batch over carries its own unguessable `receipt`, kept for the caller's enrolled generation
/// alone. The batch is confirmed (`received`) only when `inbox_ack` passes that receipt, once.
/// Whatever is still open when the turn ends is released as possibly delivered (`settle_receipts`)
/// and comes back marked as a possible repeat; a claim nobody settles lapses at its deadline, with
/// the same mark.
#[async_trait(?Send)]
pub trait PeerToolHandlersWithReceipts: PeerToolHandlers {
    /// The turn of `caller`'s session ended: release its open `inbox_read` batches as possibly
    /// delivered.
    async fn settle_receipts(&self, caller: &PeerCaller);
}

/// The five peer tools over `service`, with the receipt boundary of
/// [`PeerToolHandlersWithReceipts`].
pub fn peer_tool_handlers(service: Rc<dyn PeerService>, options: PeerToolHandlerOptions) -> Rc<ServicePeerTools> {
    Rc::new(ServicePeerTools(Rc::new(Inner {
        service,
        limits: options.limits.unwrap_or(PeerLimits::DEFAULTS),
        options,
        open: RefCell::default(),
    })))
}

#[derive(Clone)]
pub struct ServicePeerTools(Rc<Inner>);

struct Inner {
    service: Rc<dyn PeerService>,
    limits: PeerLimits,
    options: PeerToolHandlerOptions,
    /// `inbox_read` batches handed out and not yet received, by caller generation: claim id by
    /// receipt.
    open: RefCell<HashMap<PeerCaller, IndexMap<String, String>>>,
}

/// The verified caller, or the refusal for a call that has none or is outside a live turn.
fn caller_of(context: &PeerToolCallContext) -> PeerToolOutcome<PeerCaller> {
    let Some(binding) = &context.binding else {
        return Err(peer_refusal(PeerToolRefusalCode::NotParticipant, None));
    };
    if context.turn_id.is_none() {
        return Err(peer_refusal(PeerToolRefusalCode::NoTurn, None));
    }
    Ok(PeerCaller {
        scope_id: binding.scope_id.clone(),
        participant_id: binding.participant_id.clone(),
        generation: binding.generation,
    })
}

/// What a tool's work answers: its outcome, and the messages the record names.
type Answer<T> = Result<(PeerToolOutcome<T>, Vec<String>)>;

impl Inner {
    /// Runs one call, recording its outcome; a failure becomes the fixed refusal for its code. The
    /// call goes to its end when the route stops waiting for it: what it claimed must be settled.
    async fn run<T: 'static, W: Future<Output = Answer<T>> + 'static>(
        self: &Rc<Self>,
        tool: PeerToolName,
        context: PeerToolCallContext,
        body: impl FnOnce(Rc<Inner>, PeerCaller, PeerToolCallContext) -> W,
    ) -> PeerToolOutcome<T> {
        let participant_id = (context.binding.as_ref())
            .map(|binding| binding.participant_id.clone())
            .filter(|id| !id.is_empty());
        let this = self.clone();
        let record = move |refused: Option<PeerToolRefusalCode>, message_ids: Vec<String>| {
            if let Some(told) = &this.options.on_outcome {
                told(&PeerToolCallRecord {
                    tool,
                    participant_id: participant_id.clone(),
                    refused,
                    message_ids,
                });
            }
        };
        let caller = match caller_of(&context) {
            Ok(caller) => caller,
            Err(refusal) => {
                record(Some(refusal.code), Vec::new());
                return Err(refusal);
            }
        };
        let work = body(self.clone(), caller, context);
        finish(async move {
            let (outcome, ids) = match work.await {
                Ok(answered) => answered,
                Err(error) => (Err(peer_tool_refusal_for(&error)), Vec::new()),
            };
            match &outcome {
                Ok(_) => record(None, ids),
                Err(refusal) => record(Some(refusal.code), Vec::new()),
            }
            outcome
        })
        .await
    }

    async fn peers_list(&self, caller: PeerCaller, args: PeersListArgs) -> Answer<PeersListResult> {
        let page = PeerPageRequest {
            cursor: args.cursor,
            limit: args.limit,
        };
        let page = self.service.discover(&caller, page).await?;
        let peers = page.items.into_iter().map(|peer| PeerListEntry {
            id: peer.participant_id,
            label: peer.label,
            role: said(peer.role.as_ref()),
            receives: peer.receives,
            delivery: match peer.delivery_mode {
                PeerDeliveryMode::Pull => PeerDeliveryMode::None,
                mode => mode,
            },
            presence: peer.presence,
            accepts_steer: peer.steer,
        });
        let listed = PeersListResult {
            peers: peers.collect(),
            next_cursor: said(page.next_cursor.as_ref()),
        };
        Ok((Ok(listed), Vec::new()))
    }

    async fn peer_send(
        &self,
        caller: PeerCaller,
        args: PeerSendArgs,
        context: PeerToolCallContext,
    ) -> Answer<PeerSendResult> {
        let asked_to_steer = args.steer == Some(true);
        let idempotency_key = args.idempotency_key.unwrap_or_else(|| {
            // The turn too: a route's call id may repeat in another turn (#376 integration).
            derived_peer_idempotency_key(
                &caller.participant_id,
                caller.generation,
                &context.tool_call_id,
                context.turn_id.as_deref(),
            )
        });
        let refs = args.artifact_refs.unwrap_or_default().into_iter();
        let input = PeerSendInput {
            to: args.to,
            body: args.body,
            kind: args.kind,
            priority: args.priority,
            intent: asked_to_steer.then_some(PeerIntent::Steer),
            in_reply_to: said(args.in_reply_to.as_ref()),
            thread_id: said(args.thread_id.as_ref()),
            artifact_refs: refs.map(PeerArtifactRef::new).collect(),
            idempotency_key,
        };
        let sent = self.service.send(&caller, input).await?;
        let steer = asked_to_steer.then(|| {
            let available = match (&context.binding, &self.options.steer_available) {
                (Some(binding), Some(available)) => available(binding),
                _ => false,
            };
            if available {
                PeerSteerOutcome::Requested
            } else {
                PeerSteerOutcome::NotAvailable
            }
        });
        let ids = vec![sent.message_id.clone()];
        let sent = PeerSendResult {
            message_id: sent.message_id,
            accepted: true,
            replayed: sent.replayed,
            recipients: sent.recipients as i64,
            expires_at: sent.expires_at,
            steer,
        };
        Ok((Ok(sent), ids))
    }

    async fn inbox_read(
        &self,
        caller: PeerCaller,
        args: InboxReadArgs,
        context: PeerToolCallContext,
    ) -> Answer<InboxReadResult> {
        let most = self.limits.max_batch_messages;
        let options = PeerClaimOptions {
            via: PeerDeliveredVia::Tools,
            max_messages: Some(args.max.unwrap_or(most).min(most)),
            max_bytes: Some(self.limits.max_batch_bytes),
        };
        let batch = self.service.claim(&caller, options).await?;
        let mut receipt = None;
        if let Some(claim_id) = batch.claim_id.filter(|id| !id.is_empty()) {
            // The call ended before its answer could go back: nothing reached the agent.
            if context.signal.aborted() {
                let untouched = PeerReleaseOptions::default();
                self.service.release(&caller, &claim_id, untouched).await?;
                return Ok((Err(peer_refusal(PeerToolRefusalCode::NoTurn, None)), Vec::new()));
            }
            if let Some(committing) = &context.committing {
                committing()?;
            }
            // Not confirmed here: handing the answer out is not receipt. Its receipt is.
            let fresh = to_base64url(&random_bytes::<18>());
            let mut open = self.open.borrow_mut();
            open.entry(caller).or_default().insert(fresh.clone(), claim_id);
            receipt = Some(fresh);
        }
        let ids = batch
            .messages
            .iter()
            .map(|message| message.message_id.clone())
            .collect();
        let read = InboxReadResult {
            notice: PEER_MESSAGE_NOTICE.to_owned(),
            messages: batch.messages.iter().map(peer_inbox_message).collect(),
            remaining: batch.remaining as i64,
            receipt,
        };
        Ok((Ok(read), ids))
    }

    async fn inbox_wait(
        &self,
        caller: PeerCaller,
        args: InboxWaitArgs,
        context: PeerToolCallContext,
    ) -> Answer<InboxWaitResult> {
        let asked = args.timeout_ms.unwrap_or(self.limits.inbox_wait_default_ms);
        let options = PeerWaitOptions {
            timeout_ms: asked.min(self.limits.inbox_wait_max_ms),
            signal: Some(context.signal),
        };
        let (outcome, pending) = match self.service.wait(&caller, options).await? {
            PeerWaitOutcome::Ready { pending } => (InboxWaitOutcome::Ready, Some(pending as i64)),
            PeerWaitOutcome::Timeout => (InboxWaitOutcome::Timeout, None),
            PeerWaitOutcome::Cancelled => (InboxWaitOutcome::Cancelled, None),
        };
        Ok((Ok(InboxWaitResult { outcome, pending }), Vec::new()))
    }

    async fn inbox_ack(&self, caller: PeerCaller, args: InboxAckArgs) -> Answer<InboxAckResult> {
        // Only this generation's own, still open receipt confirms a batch, and only once. An id
        // alone confirms nothing: a message still claimed stays not acknowledged.
        let claim_id = args.receipt.and_then(|receipt| {
            let mut open = self.open.borrow_mut();
            open.get_mut(&caller)?.shift_remove(&receipt)
        });
        if let Some(claim_id) = claim_id {
            // A claim that lapsed already went back as possibly delivered: its messages are then
            // reported not acknowledged, which is true. Any refusal for the caller itself (stale,
            // closed) comes from `acknowledge` below.
            let _ = self.service.confirm(&caller, &claim_id).await;
        }
        let acked = self.service.acknowledge(&caller, &args.message_ids).await?;
        let ids = acked.acknowledged.clone();
        let acked = InboxAckResult {
            acknowledged: acked.acknowledged,
            not_acknowledged: acked.not_acknowledged,
        };
        Ok((Ok(acked), ids))
    }
}

#[async_trait(?Send)]
impl PeerToolHandlers for ServicePeerTools {
    async fn peers_list(&self, args: PeersListArgs, context: PeerToolCallContext) -> PeerToolOutcome<PeersListResult> {
        let work = |this: Rc<Inner>, caller, _| async move { this.peers_list(caller, args).await };
        self.0.run(PeerToolName::PeersList, context, work).await
    }

    async fn peer_send(&self, args: PeerSendArgs, context: PeerToolCallContext) -> PeerToolOutcome<PeerSendResult> {
        let work = |this: Rc<Inner>, caller, context| async move { this.peer_send(caller, args, context).await };
        self.0.run(PeerToolName::PeerSend, context, work).await
    }

    async fn inbox_read(&self, args: InboxReadArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxReadResult> {
        let work = |this: Rc<Inner>, caller, context| async move { this.inbox_read(caller, args, context).await };
        self.0.run(PeerToolName::InboxRead, context, work).await
    }

    async fn inbox_wait(&self, args: InboxWaitArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxWaitResult> {
        let work = |this: Rc<Inner>, caller, context| async move { this.inbox_wait(caller, args, context).await };
        self.0.run(PeerToolName::InboxWait, context, work).await
    }

    async fn inbox_ack(&self, args: InboxAckArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxAckResult> {
        let work = |this: Rc<Inner>, caller, _| async move { this.inbox_ack(caller, args).await };
        self.0.run(PeerToolName::InboxAck, context, work).await
    }
}

#[async_trait(?Send)]
impl PeerToolHandlersWithReceipts for ServicePeerTools {
    async fn settle_receipts(&self, caller: &PeerCaller) {
        let mine = self.0.open.borrow_mut().remove(caller);
        let (service, caller) = (self.0.service.clone(), caller.clone());
        finish(async move {
            for claim_id in mine.unwrap_or_default().into_values() {
                let options = PeerReleaseOptions {
                    may_have_reached: true,
                    ..PeerReleaseOptions::default()
                };
                let _ = service.release(&caller, &claim_id, options).await;
            }
        })
        .await;
    }
}
