//! Peer collaboration's operator reads (#377, protocol 2.100; experimental flag `peer-collaboration`,
//! ADR 0013): `peers.participants.list`, `peers.messages.list`, `peers.messages.get`, and the change
//! seam `peers.changed` is pushed from.
//!
//! A thin projection over the one `PeerService`: the same functions the peer tools call, so an
//! operator sees exactly the state an agent acted on. The guard has already checked `runs.read` on
//! the named run before a call gets here (orrery-auth's operations.rs, resource `run`), and a run's
//! access is its root run's, so the scope is found from the root: one root run and every run under it
//! (`peer_run_scope_id`).
//!
//! Three rules this layer keeps:
//!
//! - **Hidden equals missing.** A run that does not exist answers `RUN_NOT_FOUND` exactly as the
//!   guard answers a hidden one. A message outside the named run's scope answers `PEER_NOT_FOUND`
//!   exactly as an id that was never issued. A participant filter naming someone outside the scope
//!   answers an empty page, as one naming a participant with no messages does.
//! - **Bodies appear only in `peers.messages.get`.** Summaries carry the body's size, never its text.
//! - **Unknown is not zero.** A queue figure the service cannot know (a run another process drives)
//!   stays `null` on the wire.
//!
//! Constructed only when the daemon has a peer service and the flag is on, so with the flag off the
//! methods are not in the table at all and answer as unknown methods do.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::changes::{PeersChange, PeersChangeSource};
use orrery_auth::errors::run_not_found;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, Subscription};
use orrery_core::peers::{
    PeerCancelActor, PeerChange, PeerMessageFilter, PeerMessageRecord, PeerParticipantSnapshot, PeerService,
    peer_body_bytes, peer_run_scope_id,
};
use orrery_js::string::locale_compare;
use orrery_model::PeerBinding;
use orrery_protocol::{
    PeerDeliveryView, PeerMessageSummaryView, PeerMessageSummaryViewSender, PeerMessageView, PeerParticipantView,
    PeerParticipantViewBridgedFrom, PeerPrincipalParticipantView, PeersMessagesCancelParams, PeersMessagesCancelResult,
    PeersMessagesGetParams, PeersMessagesGetResult, PeersMessagesListParams, PeersMessagesListResult,
    PeersParticipantsListParams, PeersParticipantsListResult,
};

/// What a run's `run.created` says of its place in its tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerRunFacts {
    pub parent_run_id: Option<String>,
}

/// A run's parent, from its `run.created`, by the run's id; `None` when there is no such run.
pub type PeerRunLookup = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Option<PeerRunFacts>>>>;

pub struct PeersModelOptions {
    pub service: Rc<dyn PeerService>,
    pub run: PeerRunLookup,
    pub now: Option<Rc<dyn Fn() -> String>>,
    /// Told when a change cannot be pushed because its scope's root run could not be found (an
    /// unreadable log, or a scope with no step participant yet). The next change to that scope tries
    /// again; nothing is cached for a failure.
    pub warn: Option<Rc<dyn Fn(&str)>>,
    /// The most scope roots remembered; the oldest is forgotten first and found again when needed.
    pub max_cached_roots: Option<usize>,
}

impl PeersModelOptions {
    /// With what has no default.
    pub fn new(service: Rc<dyn PeerService>, run: PeerRunLookup) -> Self {
        PeersModelOptions {
            service,
            run,
            now: None,
            warn: None,
            max_cached_roots: None,
        }
    }
}

/// The collaboration scope a run is in: its root run's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerRunScope {
    pub root_run_id: String,
    pub scope_id: String,
}

/// The deepest a parent chain is followed before the run is treated as missing.
const MAX_DEPTH: usize = 64;
/// Scope roots remembered by default, like `RunAccess`'s bound on its own cache.
const MAX_CACHED_ROOTS: usize = 1024;

/// The same answer, word for word, as an id that was never issued (orrery-peers).
pub fn peer_not_found() -> OrreryError {
    OrreryError::new(ErrorCode::PeerNotFound, "no such peer or message")
}

/// A step participant as an operator sees it; `None` for any other binding.
pub fn participant_view(snapshot: &PeerParticipantSnapshot) -> Option<PeerParticipantView> {
    let participant = &snapshot.participant;
    // A principal participant (#1890) is not a step visit: `principal_participant_view` shows it.
    let binding = match &participant.binding {
        PeerBinding::Step(binding) => binding,
        PeerBinding::Principal(_) => return None,
    };
    Some(PeerParticipantView {
        participant_id: participant.participant_id.clone(),
        label: participant.label.clone(),
        role: participant.role.clone(),
        groups: participant.groups.clone(),
        run_id: binding.run_id.clone(),
        node_id: binding.node_id.clone(),
        branch_key: binding.branch_key.clone(),
        step_run_id: participant.attempt.step_run_id.clone(),
        generation: participant.generation,
        delivery_mode: participant.delivery_mode,
        presence: snapshot.presence,
        state: participant.state,
        close_reason: participant.close_reason,
        steer: participant.steer,
        bridged_from: (participant.bridged.as_ref()).map(|bridged| PeerParticipantViewBridgedFrom {
            workspace_id: bridged.workspace_id.clone(),
        }),
        queue_depth: snapshot.queue_depth,
        oldest_pending_at: snapshot.oldest_pending_at.clone(),
        last_received_at: snapshot.last_received_at.clone(),
    })
}

/// A principal participant as an operator sees it; `None` for any other binding.
pub fn principal_participant_view(snapshot: &PeerParticipantSnapshot) -> Option<PeerPrincipalParticipantView> {
    let participant = &snapshot.participant;
    let binding = match &participant.binding {
        PeerBinding::Principal(binding) => binding,
        PeerBinding::Step(_) => return None,
    };
    Some(PeerPrincipalParticipantView {
        participant_id: participant.participant_id.clone(),
        principal_id: binding.principal_id.clone(),
        label: participant.label.clone(),
        role: participant.role.clone(),
        groups: participant.groups.clone(),
        generation: participant.generation,
        delivery_mode: participant.delivery_mode,
        presence: snapshot.presence,
        state: participant.state,
        close_reason: participant.close_reason,
        queue_depth: snapshot.queue_depth,
        oldest_pending_at: snapshot.oldest_pending_at.clone(),
        last_received_at: snapshot.last_received_at.clone(),
    })
}

fn delivery_views(record: &PeerMessageRecord) -> Vec<PeerDeliveryView> {
    let mut views: Vec<_> = (record.deliveries.values())
        .map(|delivery| PeerDeliveryView {
            recipient: delivery.recipient.clone(),
            seq: delivery.seq,
            state: delivery.state,
            attempts: delivery.attempts,
            received_via: delivery.received_via,
            redelivery: delivery.redelivery.filter(|redelivery| *redelivery),
            undeliverable_reason: delivery.undeliverable_reason,
            cancelled_by: delivery.cancelled_by,
            updated_at: delivery.updated_at.clone(),
        })
        .collect();
    views.sort_by(|a, b| locale_compare(&a.recipient, &b.recipient));
    views
}

/// A message's metadata. `body_bytes` is the stored body's size; the text itself is never copied.
pub fn message_summary(record: &PeerMessageRecord, body_bytes: i64) -> PeerMessageSummaryView {
    let envelope = &record.envelope;
    PeerMessageSummaryView {
        message_id: envelope.message_id.clone(),
        sender: PeerMessageSummaryViewSender {
            participant_id: envelope.sender.participant_id.clone(),
            generation: envelope.sender.generation,
        },
        kind: envelope.kind,
        priority: envelope.priority,
        intent: envelope.intent,
        in_reply_to: envelope.in_reply_to.clone(),
        thread_id: envelope.thread_id.clone(),
        created_at: envelope.created_at.clone(),
        expires_at: envelope.expires_at.clone(),
        body_bytes,
        artifact_ref_count: i64::try_from(envelope.artifact_refs.len()).unwrap_or(i64::MAX),
        forwarding: None,
        group: envelope.provenance.group.clone(),
        deliveries: delivery_views(record),
    }
}

pub fn message_view(record: &PeerMessageRecord) -> PeerMessageView {
    let PeerMessageSummaryView {
        message_id,
        sender,
        kind,
        priority,
        intent,
        in_reply_to,
        thread_id,
        created_at,
        expires_at,
        body_bytes,
        artifact_ref_count,
        forwarding,
        group,
        deliveries,
    } = message_summary(record, peer_body_bytes(&record.envelope.body));
    PeerMessageView {
        message_id,
        sender,
        kind,
        priority,
        intent,
        in_reply_to,
        thread_id,
        created_at,
        expires_at,
        body_bytes,
        artifact_ref_count,
        forwarding,
        group,
        deliveries,
        body: record.envelope.body.clone(),
        artifact_refs: record.envelope.artifact_refs.clone(),
    }
}

struct Inner {
    options: PeersModelOptions,
    /// Scope id to root run, learned from reads and resolved for changes; a root never changes.
    /// Insertion order is age: the first key is the one least recently learned or used.
    roots: RefCell<IndexMap<String, String>>,
}

#[derive(Clone)]
pub struct PeersModel(Rc<Inner>);

pub fn peers_model(options: PeersModelOptions) -> PeersModel {
    PeersModel(Rc::new(Inner {
        options,
        roots: RefCell::default(),
    }))
}

impl PeersModel {
    fn service(&self) -> &Rc<dyn PeerService> {
        &self.0.options.service
    }

    fn remember(&self, scope_id: &str, root_run_id: &str) {
        let max = self.0.options.max_cached_roots.unwrap_or(MAX_CACHED_ROOTS).max(1);
        let mut roots = self.0.roots.borrow_mut();
        roots.shift_remove(scope_id);
        roots.insert(scope_id.to_owned(), root_run_id.to_owned());
        while roots.len() > max {
            roots.shift_remove_index(0);
        }
    }

    async fn root(&self, run_id: &str) -> Result<String> {
        let mut current = run_id.to_owned();
        for _ in 0..MAX_DEPTH {
            let facts = (self.0.options.run)(current.clone()).await?;
            let facts = facts.ok_or_else(|| run_not_found(run_id))?;
            match facts.parent_run_id {
                Some(parent) => current = parent,
                None => return Ok(current),
            }
        }
        Err(run_not_found(run_id))
    }

    /// The scope of the run's root, or `RUN_NOT_FOUND`. For the control methods beside these reads.
    pub async fn scope_of(&self, run_id: &str) -> Result<PeerRunScope> {
        let root_run_id = self.root(run_id).await?;
        let scope_id = peer_run_scope_id(&root_run_id);
        self.remember(&scope_id, &root_run_id);
        Ok(PeerRunScope { root_run_id, scope_id })
    }

    /// The root run of a scope no read has named yet: from any of its step participants.
    async fn root_of_scope(&self, scope_id: &str) -> Result<Option<String>> {
        let known = self.0.roots.borrow().get(scope_id).cloned();
        if let Some(known) = known {
            self.remember(scope_id, &known);
            return Ok(Some(known));
        }
        for snapshot in self.service().participants(scope_id).await? {
            let PeerBinding::Step(binding) = &snapshot.participant.binding else {
                continue;
            };
            let Ok(root) = self.root(&binding.run_id).await else {
                continue;
            };
            if peer_run_scope_id(&root) == scope_id {
                self.remember(scope_id, &root);
                return Ok(Some(root));
            }
        }
        Ok(None)
    }

    pub async fn participants(&self, params: PeersParticipantsListParams) -> Result<PeersParticipantsListResult> {
        let scope = self.scope_of(&params.run_id).await?;
        let observed_at = match &self.0.options.now {
            Some(now) => now(),
            None => orrery_js::date::now_iso(),
        };
        let snapshots = self.service().participants(&scope.scope_id).await?;
        let mut participants: Vec<_> = snapshots.iter().filter_map(participant_view).collect();
        participants.sort_by(|a, b| {
            locale_compare(&a.label, &b.label).then_with(|| locale_compare(&a.participant_id, &b.participant_id))
        });
        // 2.104 (#1890): principal participants apart, and the key only when there is one, so the
        // answer is the one a client always read while no coordinator thread participates.
        let mut principals: Vec<_> = snapshots.iter().filter_map(principal_participant_view).collect();
        principals.sort_by(|a, b| locale_compare(&a.participant_id, &b.participant_id));
        Ok(PeersParticipantsListResult {
            participants,
            principals: (!principals.is_empty()).then_some(principals),
            observed_at,
        })
    }

    pub async fn messages(&self, params: PeersMessagesListParams) -> Result<PeersMessagesListResult> {
        let scope = self.scope_of(&params.run_id).await?;
        let filter = PeerMessageFilter {
            participant_id: params.participant_id,
            state: params.state,
            cursor: params.cursor,
            limit: Some(params.limit.unwrap_or(50)),
        };
        let page = self.service().messages(&scope.scope_id, filter).await?;
        let mut messages = Vec::with_capacity(page.items.len());
        for record in &page.items {
            // The service leaves bodies out of a page; one lookup per row (at most 200) gives the size.
            // A message gone between the page and the lookup is left out, as a moment later it would
            // be: its size is unknown, and unknown is never reported as 0.
            let full = (self.service())
                .message(&scope.scope_id, &record.envelope.message_id)
                .await?;
            if let Some(full) = full {
                messages.push(message_summary(record, peer_body_bytes(&full.envelope.body)));
            }
        }
        Ok(PeersMessagesListResult {
            messages,
            next_cursor: page.next_cursor,
        })
    }

    pub async fn message(&self, params: PeersMessagesGetParams) -> Result<PeersMessagesGetResult> {
        let scope = self.scope_of(&params.run_id).await?;
        let record = self.service().message(&scope.scope_id, &params.message_id).await?;
        let record = record.ok_or_else(peer_not_found)?;
        Ok(PeersMessagesGetResult {
            message: message_view(&record),
        })
    }

    /// `peers.messages.cancel` (#377, 2.101): cancel every delivery of the message not yet received,
    /// as an operator. `PEER_STATE` when every delivery is already received or ended; a message
    /// outside the run's scope is `PEER_NOT_FOUND`. Receipt wins a race: a delivery received first
    /// stays received, and the answer shows it.
    pub async fn cancel(
        &self,
        params: PeersMessagesCancelParams,
        principal_id: String,
    ) -> Result<PeersMessagesCancelResult> {
        let scope = self.scope_of(&params.run_id).await?;
        let actor = PeerCancelActor::Operator { principal_id };
        self.service()
            .cancel(&scope.scope_id, &params.message_id, actor)
            .await?;
        let record = self.service().message(&scope.scope_id, &params.message_id).await?;
        let record = record.ok_or_else(peer_not_found)?;
        Ok(PeersMessagesCancelResult {
            message: message_summary(&record, peer_body_bytes(&record.envelope.body)),
        })
    }

    /// The service's change seam with each scope named by its root run. Unresolvable ones are
    /// reported (`warn`).
    pub fn changes(&self) -> Rc<dyn PeersChangeSource> {
        Rc::new(self.clone())
    }

    /// A change whose root cannot be found is not pushed, but never silently: it is reported,
    /// and the next change to that scope looks again.
    fn dropped(&self, scope_id: &str, why: &str) {
        if let Some(warn) = &self.0.options.warn {
            warn(&format!("peers.changed for scope {scope_id} not sent: {why}"));
        }
    }

    fn push(&self, listener: Rc<dyn Fn(&PeersChange)>, change: &PeerChange, presence: bool) {
        let (this, change) = (self.clone(), change.clone());
        orrery_base::spawn(async move {
            match this.root_of_scope(&change.scope_id).await {
                Ok(Some(run_id)) => listener(&PeersChange {
                    run_id,
                    seq: change.seq,
                    presence,
                }),
                Ok(None) => this.dropped(&change.scope_id, "no root run found yet"),
                Err(error) => this.dropped(&change.scope_id, error.message()),
            }
        });
    }
}

#[async_trait(?Send)]
impl PeersChangeSource for PeersModel {
    async fn root_of(&self, run_id: &str) -> Result<Option<String>> {
        Ok(self.root(run_id).await.ok())
    }

    fn on_change(&self, listener: Rc<dyn Fn(&PeersChange)>) -> Subscription {
        let push = |presence: bool| -> Rc<dyn Fn(&PeerChange)> {
            let (this, listener) = (self.clone(), listener.clone());
            Rc::new(move |change| this.push(listener.clone(), change, presence))
        };
        let journal = self.service().on_change(push(false));
        // Presence-only changes (#2254), already coalesced per scope by the service.
        let presence = self.service().on_presence_change(push(true));
        Subscription::new(move || {
            drop(journal);
            drop(presence);
        })
    }
}
