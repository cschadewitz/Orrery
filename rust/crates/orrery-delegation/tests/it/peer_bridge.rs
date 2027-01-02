//! The delegation bridge for peer collaboration (#376): two daemons, each with its own scope and peer
//! service. Mirrors both ways, a question and its answer across, a repeat after a lost confirmation and
//! after a restarted parent (replayed, never doubled), a refusal at the far end reported to the sender,
//! artifact references dropped with a note, and a closed participant's mirror closed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::errors::code_of;
use orrery_base::{AbortController, AbortSignal, ErrorCode, FakeClock, OrreryError, Promise, Result, json};
use orrery_contracts::agents::TurnCollaborationLimits;
use orrery_core::peers::{
    PeerCaller, PeerClaimOptions, PeerHandedMessage, PeerMessageFilter, PeerRegistration, PeerSendInput,
    PeerSendResult, PeerService, derived_peer_idempotency_key, peer_run_scope_id,
};
use orrery_delegation::peer_bridge::{
    BoundedPeerBridgeEnd, BridgedOrigin, LocalPeerBridgeEnd, PeerBridge, PeerBridgeClosing, PeerBridgeEnd,
    PeerBridgePass, bridged_copy, bridged_idempotency_key, collaboration_to_record, takes_collaboration,
};
use orrery_model::{
    PeerAction, PeerArtifactRef, PeerAttempt, PeerBinding, PeerBindingStep, PeerCloseReason, PeerDeliveredVia,
    PeerDeliveryMode, PeerDeliveryState, PeerMessageKind, PeerParticipant, PeerParticipantState, PeerScope,
    PeerScopeRun, RUN_COLLABORATION_SCHEMA, RunCollaboration,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_protocol::{
    HelloResult, PROTOCOL_VERSION, PeerBridgeCaller, PeerBridgeParticipant, PeersBridgeClaimResult,
    PeersBridgeMirrorParamsOf, PeersBridgeSendParamsInput, PeersBridgeSendResult,
};
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::local;

pub const GROUP: &str = "build";
pub const LIMITS: TurnCollaborationLimits = TurnCollaborationLimits {
    max_batch_messages: 16,
    max_batch_bytes: 65_536,
};

pub fn peer_service() -> Rc<JournalPeerService> {
    // What a stopped pass gave back can be claimed again at once.
    peer_service_after(0, FakeClock::new())
}

/// One whose claims come back `backoff_ms` after a stopped pass gave them back.
pub fn peer_service_after(backoff_ms: i64, clock: FakeClock) -> Rc<JournalPeerService> {
    let clock = Rc::new(clock);
    let journal = Rc::new(InMemoryMailboxJournal::new(clock.clone()));
    Rc::new(JournalPeerService::new(JournalPeerServiceOptions {
        clock,
        backoff_ms: Some(backoff_ms),
        artifact_visible: Some(Rc::new(|_, _| Box::pin(async { Ok(true) }))),
        ..JournalPeerServiceOptions::new(journal)
    }))
}

/// One daemon: a scope and its peer service.
#[derive(Clone)]
pub struct Daemon {
    pub service: Rc<dyn PeerService>,
    pub root: String,
    pub owner: String,
    workspace: String,
    sent: Rc<Cell<u32>>,
}

impl Daemon {
    pub fn new(service: Rc<dyn PeerService>, root: &str, owner: &str, workspace: &str) -> Self {
        Daemon {
            service,
            root: root.into(),
            owner: owner.into(),
            workspace: workspace.into(),
            sent: Rc::default(),
        }
    }

    pub fn scope_id(&self) -> String {
        peer_run_scope_id(&self.root)
    }

    fn scope(&self) -> PeerScope {
        PeerScope::Run(PeerScopeRun {
            scope_id: self.scope_id(),
            root_run_id: self.root.clone(),
        })
    }

    pub async fn join(&self, node: &str) -> PeerCaller {
        let step = format!("step_{node}");
        let participant = self
            .service
            .register(PeerRegistration {
                scope: self.scope(),
                binding: PeerBinding::Step(PeerBindingStep::new(self.root.clone(), step.clone(), node.into())),
                groups: vec![GROUP.into()],
                role: None,
                label: node.into(),
                owner_principal_id: self.owner.clone(),
                attempt: PeerAttempt::new(step),
                can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
                delivery_mode: PeerDeliveryMode::Tools,
                steer: false,
                inbox_turns: 1,
                bridged: None,
                limits: None,
                max_participants: None,
            })
            .await
            .unwrap();
        PeerCaller {
            scope_id: self.scope_id(),
            participant_id: participant.participant_id,
            generation: participant.generation,
        }
    }

    pub fn end(&self) -> LocalPeerBridgeEnd {
        LocalPeerBridgeEnd {
            service: self.service.clone(),
            scope: self.scope(),
            workspace_id: self.workspace.clone(),
            group: GROUP.into(),
            binding: PeerBindingStep::new(self.root.clone(), "step_delegated".into(), "delegated".into()),
            attempt: PeerAttempt::new("step_delegated".into()),
            owner_principal_id: self.owner.clone(),
        }
    }

    pub async fn try_send(
        &self,
        from: &PeerCaller,
        to: &str,
        body: &str,
        set: impl FnOnce(&mut PeerSendInput),
    ) -> Result<PeerSendResult> {
        let sent = self.sent.replace(self.sent.get() + 1);
        let mut input = PeerSendInput {
            to: vec![to.into()],
            body: body.into(),
            idempotency_key: derived_peer_idempotency_key(&from.participant_id, 1, &format!("call-{sent}"), None),
            ..Default::default()
        };
        set(&mut input);
        self.service.send(from, input).await
    }

    /// Its message id.
    pub async fn send(&self, from: &PeerCaller, to: &str, body: &str) -> String {
        self.try_send(from, to, body, |_| {}).await.unwrap().message_id
    }

    /// This side's mirror of a participant of the other side.
    pub async fn mirror_of(&self, of: &PeerCaller) -> PeerParticipant {
        let participants = self.service.participants(&self.scope_id()).await.unwrap();
        participants
            .into_iter()
            .map(|snapshot| snapshot.participant)
            .find(|participant| {
                let origin = participant.bridged.as_ref();
                origin.is_some_and(|origin| origin.remote_participant_id == of.participant_id)
            })
            .expect("a mirror of the participant")
    }

    /// Everything that waits for `caller`, received.
    pub async fn inbox(&self, caller: &PeerCaller) -> Vec<PeerHandedMessage> {
        let options = PeerClaimOptions::via(PeerDeliveredVia::Tools);
        let batch = self.service.claim(caller, options).await.unwrap();
        if let Some(claim) = &batch.claim_id {
            self.service.confirm(caller, claim).await.unwrap();
        }
        batch.messages
    }

    pub async fn bodies(&self, caller: &PeerCaller) -> Vec<String> {
        let inbox = self.inbox(caller).await;
        inbox.into_iter().map(|message| message.body).collect()
    }

    pub async fn close(&self, caller: &PeerCaller, reason: PeerCloseReason) {
        let closed = self.service.close(&caller.scope_id, &caller.participant_id, reason);
        closed.await.unwrap();
    }

    async fn delivery(&self, message_id: &str, to: &str) -> PeerDeliveryState {
        let record = self.service.message(&self.scope_id(), message_id).await.unwrap();
        record.unwrap().deliveries[to].state
    }
}

/// The parent's daemon with a lead, the remote's with a worker, and the bridge between them.
struct TwoDaemons {
    home: Daemon,
    remote: Daemon,
    lead: PeerCaller,
    worker: PeerCaller,
    bridge: PeerBridge,
}

async fn two_daemons() -> TwoDaemons {
    two_daemons_from(peer_service()).await
}

async fn two_daemons_from(home: Rc<dyn PeerService>) -> TwoDaemons {
    let home = Daemon::new(home, "run_HOME", "home-owner", "ws-home");
    let remote = Daemon::new(peer_service(), "run_REMOTE", "remote-owner", "ws-remote");
    TwoDaemons {
        lead: home.join("lead").await,
        worker: remote.join("worker").await,
        bridge: bridge(home.end(), remote.end()),
        home,
        remote,
    }
}

pub fn bridge(home: impl PeerBridgeEnd + 'static, remote: impl PeerBridgeEnd + 'static) -> PeerBridge {
    PeerBridge::new(Rc::new(home), Rc::new(remote), LIMITS)
}

/// Without the copies that a release before 0.12 sent, whose entry is the message's id alone.
fn without_old(pairs: &mut Vec<(String, String)>) {
    let old = pairs.iter().filter(|(_, copied)| !copied.contains(':'));
    let old: Vec<String> = old.map(|(copy_id, _)| copy_id.clone()).collect();
    pairs.retain(|(copy_id, _)| !old.contains(copy_id));
}

type OnSend = Box<dyn Fn() -> Option<OrreryError>>;

/// An end with some of it changed.
struct Changed {
    end: LocalPeerBridgeEnd,
    /// Changes what a pass reads of the participants.
    sees: Option<Box<dyn Fn(&mut Vec<PeerBridgeParticipant>)>>,
    /// Fails a send.
    on_send: Option<OnSend>,
    /// Hands over what this makes of a send, and fails: the connection drops before the answer.
    drops: Option<fn(&mut PeersBridgeSendParamsInput)>,
    /// Fails the next confirmation.
    loses_confirm: Cell<bool>,
    /// What becomes of the list of copies.
    lists: fn(&mut Vec<(String, String)>),
}

/// As a release before 0.12 lists the copies: without the recipient.
fn unnamed(pairs: &mut Vec<(String, String)>) {
    for (_, copied) in pairs {
        copied.truncate("msg_".len() + 26);
    }
}

impl Changed {
    fn new(end: LocalPeerBridgeEnd) -> Self {
        Changed {
            end,
            sees: None,
            on_send: None,
            drops: None,
            loses_confirm: Cell::new(false),
            lists: |_| {},
        }
    }

    fn on_send(end: LocalPeerBridgeEnd, on_send: impl Fn() -> Option<OrreryError> + 'static) -> Self {
        Changed {
            on_send: Some(Box::new(on_send)),
            ..Changed::new(end)
        }
    }
}

/// An end that is down: every operation is started, and fails with this or never answers.
struct Down {
    end: LocalPeerBridgeEnd,
    fails: Option<&'static str>,
    started: Rc<RefCell<Vec<&'static str>>>,
}

impl Down {
    async fn start<T>(&self, operation: &'static str) -> Result<T> {
        self.started.borrow_mut().push(operation);
        match self.fails {
            Some(message) => Err(OrreryError::plain(message)),
            None => std::future::pending().await,
        }
    }
}

#[async_trait(?Send)]
impl PeerBridgeEnd for Down {
    fn workspace_id(&self) -> &str {
        self.end.workspace_id()
    }
    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>> {
        self.start("participants").await
    }
    async fn mirror(&self, _: PeersBridgeMirrorParamsOf, _: &str) -> Result<PeerBridgeCaller> {
        self.start("mirror").await
    }
    async fn close_mirror(&self, _: &PeerBridgeCaller) -> Result<()> {
        self.start("closeMirror").await
    }
    async fn claim(&self, _: &PeerBridgeCaller, _: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult> {
        self.start("claim").await
    }
    async fn confirm(&self, _: &PeerBridgeCaller, _: &str) -> Result<()> {
        self.start("confirm").await
    }
    async fn release(&self, _: &PeerBridgeCaller, _: &str, _: bool) -> Result<()> {
        self.start("release").await
    }
    async fn send(&self, _: &PeerBridgeCaller, _: PeersBridgeSendParamsInput) -> Result<PeersBridgeSendResult> {
        self.start("send").await
    }
    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        self.start("counterparts").await
    }
}

fn lost() -> OrreryError {
    OrreryError::plain("connection lost")
}

fn too_many() -> OrreryError {
    OrreryError::new(ErrorCode::PeerLimit, "too many").with_details(json!({ "limit": "sendsPerMinute" }))
}

#[async_trait(?Send)]
impl PeerBridgeEnd for Changed {
    fn workspace_id(&self) -> &str {
        self.end.workspace_id()
    }
    async fn participants(&self) -> Result<Vec<PeerBridgeParticipant>> {
        let mut participants = self.end.participants().await?;
        if let Some(sees) = &self.sees {
            sees(&mut participants);
        }
        Ok(participants)
    }
    async fn mirror(&self, of: PeersBridgeMirrorParamsOf, from_workspace_id: &str) -> Result<PeerBridgeCaller> {
        self.end.mirror(of, from_workspace_id).await
    }
    async fn close_mirror(&self, mirror: &PeerBridgeCaller) -> Result<()> {
        self.end.close_mirror(mirror).await
    }
    async fn claim(&self, r#as: &PeerBridgeCaller, limits: TurnCollaborationLimits) -> Result<PeersBridgeClaimResult> {
        self.end.claim(r#as, limits).await
    }
    async fn confirm(&self, r#as: &PeerBridgeCaller, claim_id: &str) -> Result<()> {
        match self.loses_confirm.take() {
            true => Err(lost()),
            false => self.end.confirm(r#as, claim_id).await,
        }
    }
    async fn release(&self, r#as: &PeerBridgeCaller, claim_id: &str, may_have_reached: bool) -> Result<()> {
        self.end.release(r#as, claim_id, may_have_reached).await
    }
    async fn send(
        &self,
        r#as: &PeerBridgeCaller,
        mut input: PeersBridgeSendParamsInput,
    ) -> Result<PeersBridgeSendResult> {
        if let Some(change) = self.drops {
            change(&mut input);
            let _ = self.end.send(r#as, input).await;
            return Err(lost());
        }
        match self.on_send.as_ref().and_then(|on_send| on_send()) {
            Some(error) => Err(error),
            None => self.end.send(r#as, input).await,
        }
    }
    async fn counterparts(&self) -> Result<Vec<(String, String)>> {
        let mut pairs = self.end.counterparts().await?;
        (self.lists)(&mut pairs);
        Ok(pairs)
    }
}

fn pass() -> PeerBridgePass {
    PeerBridgePass::default()
}

fn interrupted() -> Option<String> {
    Some("connection lost".into())
}

#[test]
fn mirrors_each_sides_participants_on_the_other_once_with_their_origin() {
    local(async {
        let t = two_daemons().await;
        assert_eq!(t.bridge.pump().await, PeerBridgePass { mirrored: 2, ..pass() });
        assert_eq!(t.bridge.pump().await, pass());
        let worker = t.home.mirror_of(&t.worker).await;
        assert_eq!(
            (worker.label.as_str(), worker.owner_principal_id.as_str()),
            ("worker", "home-owner")
        );
        assert_eq!(worker.bridged.unwrap().workspace_id, "ws-remote");
        assert_eq!(worker.attempt.workspace_id.as_deref(), Some("ws-remote"));
        let lead = t.remote.mirror_of(&t.lead).await;
        assert_eq!((lead.label.as_str(), lead.inbox_turns), ("lead", 0));
        assert_eq!(lead.bridged.unwrap().workspace_id, "ws-home");
    });
}

/// Instead of stalling the mailbox.
#[test]
fn settles_a_message_whose_sender_closed_before_it_was_ever_mirrored() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let late = t.home.join("late").await;
        let orphan = t.home.send(&late, &worker_here, "sent, then gone").await;
        t.home.close(&late, PeerCloseReason::StepFailed).await;
        let after = t.home.send(&t.lead, &worker_here, "still flows").await;
        let crossed = PeerBridgePass {
            forwarded: 1,
            refused: 1,
            ..pass()
        };
        assert_eq!(t.bridge.pump().await, crossed);
        assert_eq!(t.remote.bodies(&t.worker).await, ["still flows"]);
        assert_ne!(t.home.delivery(&orphan, &worker_here).await, PeerDeliveryState::Pending);
        assert_eq!(t.home.delivery(&after, &worker_here).await, PeerDeliveryState::Received);
    });
}

#[test]
fn carries_a_question_across_and_its_answer_back_as_a_reply_to_the_original() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let asks = |input: &mut PeerSendInput| input.kind = Some(PeerMessageKind::Question);
        let question = t
            .home
            .try_send(&t.lead, &worker_here, "which port?", asks)
            .await
            .unwrap();
        assert_eq!(t.bridge.pump().await, PeerBridgePass { forwarded: 1, ..pass() });
        let got = t.remote.inbox(&t.worker).await.remove(0);
        let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
        assert_eq!(
            (got.body.as_str(), got.kind),
            ("which port?", PeerMessageKind::Question)
        );
        assert_eq!(got.sender.participant_id, lead_there);
        // The original is settled at home: the mirror received it.
        let original = t.home.delivery(&question.message_id, &worker_here).await;
        assert_eq!(original, PeerDeliveryState::Received);

        let answers = |input: &mut PeerSendInput| {
            input.kind = Some(PeerMessageKind::Answer);
            input.in_reply_to = Some(got.message_id.clone());
        };
        t.remote
            .try_send(&t.worker, &lead_there, "8080", answers)
            .await
            .unwrap();
        assert_eq!(t.bridge.pump().await, PeerBridgePass { forwarded: 1, ..pass() });
        let answer = t.home.inbox(&t.lead).await.remove(0);
        assert_eq!((answer.body.as_str(), answer.kind), ("8080", PeerMessageKind::Answer));
        assert_eq!(answer.in_reply_to, Some(question.message_id));
        assert_eq!(answer.sender.participant_id, worker_here);
    });
}

/// After a lost confirmation and a restarted parent.
#[test]
fn forwards_a_repeat_as_a_replay_never_a_second_message() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        t.home.send(&t.lead, &worker_here, "once").await;
        // The home end loses the confirmation once, after the far end admitted the copy.
        let flaky = Changed::new(t.home.end());
        flaky.loses_confirm.set(true);
        let first = PeerBridgePass {
            forwarded: 1,
            interrupted: interrupted(),
            ..pass()
        };
        assert_eq!(bridge(flaky, t.remote.end()).pump().await, first);
        // A restarted parent: a new bridge, nothing in memory.
        let restarted = bridge(t.home.end(), t.remote.end()).pump().await;
        assert_eq!(restarted, PeerBridgePass { replayed: 1, ..pass() });
        assert_eq!(t.remote.bodies(&t.worker).await, ["once"]);
    });
}

#[test]
fn a_restarted_parent_still_threads_a_reply() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
        let question = t.home.send(&t.lead, &worker_here, "which test fails?").await;
        t.bridge.pump().await;
        let copy = t.remote.inbox(&t.worker).await.remove(0).message_id;
        let answers = |input: &mut PeerSendInput| input.in_reply_to = Some(copy);
        t.remote
            .try_send(&t.worker, &lead_there, "the parser one", answers)
            .await
            .unwrap();
        bridge(t.home.end(), t.remote.end()).pump().await;
        let answer = t.home.inbox(&t.lead).await.remove(0);
        assert_eq!(
            (answer.body.as_str(), answer.in_reply_to),
            ("the parser one", Some(question))
        );
    });
}

#[test]
fn tells_the_sender_when_the_far_end_refuses_and_does_not_retry() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let refusing = Changed::on_send(t.remote.end(), || Some(too_many()));
        let bridge = bridge(t.home.end(), refusing);
        let sent = t.home.send(&t.lead, &worker_here, "hello").await;
        assert_eq!(bridge.pump().await, PeerBridgePass { refused: 1, ..pass() });
        let note = t.home.inbox(&t.lead).await.remove(0);
        assert_eq!(
            (note.kind, note.in_reply_to.as_ref()),
            (PeerMessageKind::Status, Some(&sent))
        );
        let says = format!("Message {sent} was not delivered across the delegation bridge: PEER_LIMIT.");
        assert_eq!(note.body, says);
        assert_eq!(bridge.pump().await, pass());
    });
}

#[test]
fn drops_artifact_references_with_a_note() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
        let refers = |input: &mut PeerSendInput| input.artifact_refs = vec![PeerArtifactRef::new("art_1".into())];
        t.remote
            .try_send(&t.worker, &lead_there, "see the report", refers)
            .await
            .unwrap();
        t.bridge.pump().await;
        let got = t.home.inbox(&t.lead).await.remove(0);
        assert!(got.artifact_refs.is_empty());
        let body = "see the report\n\n(1 artifact reference(s) not forwarded: references do not cross daemons)";
        assert_eq!(got.body, body);
    });
}

#[test]
fn closes_a_mirror_when_its_participant_closes_and_refuses_messages_to_it_at_home() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        t.remote.close(&t.worker, PeerCloseReason::StepCompleted).await;
        assert_eq!(t.bridge.pump().await, PeerBridgePass { closed: 1, ..pass() });
        let worker_here = t.home.mirror_of(&t.worker).await;
        assert_eq!(worker_here.state, PeerParticipantState::Closed);
        let late = t
            .home
            .try_send(&t.lead, &worker_here.participant_id, "late", |_| {})
            .await;
        assert!(late.unwrap_err().is_orrery());
    });
}

/// In the same pass.
#[test]
fn carries_a_participants_last_words_before_closing_its_mirror() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
        // The remote agent answers and its step ends before the next poll.
        t.remote.send(&t.worker, &lead_there, "done: the parser test").await;
        t.remote.close(&t.worker, PeerCloseReason::StepCompleted).await;
        let last = PeerBridgePass {
            forwarded: 1,
            closed: 1,
            ..pass()
        };
        assert_eq!(t.bridge.pump().await, last);
        assert_eq!(t.home.bodies(&t.lead).await, ["done: the parser test"]);
        assert_eq!(t.home.mirror_of(&t.worker).await.state, PeerParticipantState::Closed);
    });
}

/// How a pass reads one participant: with less of a grant, or not at all.
fn without_receive(id: &str) -> Option<Box<dyn Fn(&mut Vec<PeerBridgeParticipant>)>> {
    let id = id.to_owned();
    Some(Box::new(move |participants| {
        let regranted = participants
            .iter_mut()
            .filter(|participant| participant.participant_id == id);
        regranted.for_each(|participant| participant.can.retain(|action| *action != PeerAction::Receive));
    }))
}

fn without(id: &str) -> Option<Box<dyn Fn(&mut Vec<PeerBridgeParticipant>)>> {
    let id = id.to_owned();
    Some(Box::new(move |participants| {
        participants.retain(|participant| participant.participant_id != id)
    }))
}

#[test]
fn retires_a_mirror_whose_origin_is_granted_differently_or_missing_before_anything_goes_through_it() {
    for sees in [without_receive, without] {
        local(async move {
            let t = two_daemons().await;
            t.bridge.pump().await;
            let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
            let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
            // Waiting both ways when the worker's grant changes (or it is gone): its words to the lead, and
            // the lead's to it.
            let from_worker = t.remote.send(&t.worker, &lead_there, "sent under the old grant").await;
            t.home.send(&t.lead, &worker_here, "to the old grant").await;
            let seen = Changed {
                sees: sees(&t.worker.participant_id),
                ..Changed::new(t.remote.end())
            };
            let bridge = bridge(t.home.end(), seen);
            let first = bridge.pump().await;
            assert_eq!((first.forwarded, first.replayed, first.closed), (0, 0, 1));
            assert_eq!(first.interrupted, None);
            let mirror = t.home.mirror_of(&t.worker).await;
            assert_eq!(mirror.state, PeerParticipantState::Closed);
            // Nothing crossed either way: the lead got nothing, and the worker got nothing.
            assert!(t.home.bodies(&t.lead).await.is_empty());
            assert!(t.remote.bodies(&t.worker).await.is_empty());
            // The worker's message is settled at its side, not left pending to be retried.
            let settled = t.remote.delivery(&from_worker, &lead_there).await;
            assert_eq!(settled, PeerDeliveryState::Received);
            // And it stays that way on the next pass: the mirror never reopens.
            let next = bridge.pump().await;
            assert_eq!((next.forwarded, next.mirrored), (0, 0));
            assert!(t.home.bodies(&t.lead).await.is_empty());
        });
    }
}

#[test]
fn retires_a_mirror_whose_grant_changed_even_when_forwarding_fails_in_the_same_pass() {
    local(async {
        let t = two_daemons().await;
        let helper = t.remote.join("helper").await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        t.home.send(&t.lead, &worker_here, "hello").await;
        // The helper's grant changed; the worker's did not. Every send to the remote fails.
        let failing = Changed {
            sees: without_receive(&helper.participant_id),
            ..Changed::on_send(t.remote.end(), || Some(lost()))
        };
        let stopped = PeerBridgePass {
            closed: 1,
            interrupted: interrupted(),
            ..pass()
        };
        assert_eq!(bridge(t.home.end(), failing).pump().await, stopped);
        assert_eq!(t.home.mirror_of(&helper).await.state, PeerParticipantState::Closed);
        assert_ne!(t.home.mirror_of(&t.worker).await.state, PeerParticipantState::Closed);
    });
}

/// Then closes its mirror.
#[test]
fn drains_a_closed_participants_last_words_after_a_failed_pass() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let lead_there = t.remote.mirror_of(&t.lead).await.participant_id;
        t.remote.send(&t.worker, &lead_there, "done: the parser test").await;
        t.remote.close(&t.worker, PeerCloseReason::StepCompleted).await;
        let failing = Changed::on_send(t.home.end(), || Some(lost()));
        let stopped = PeerBridgePass {
            interrupted: interrupted(),
            ..pass()
        };
        assert_eq!(bridge(failing, t.remote.end()).pump().await, stopped);
        // Not closed early: the next pass (a recovered session's, nothing in memory) still carries it.
        assert_ne!(t.home.mirror_of(&t.worker).await.state, PeerParticipantState::Closed);
        let recovered = PeerBridgePass {
            forwarded: 1,
            closed: 1,
            ..pass()
        };
        assert_eq!(bridge(t.home.end(), t.remote.end()).pump().await, recovered);
        assert_eq!(t.home.bodies(&t.lead).await, ["done: the parser test"]);
        assert_eq!(t.home.mirror_of(&t.worker).await.state, PeerParticipantState::Closed);
    });
}

#[test]
fn reconciles_from_recorded_mirrors_after_a_restart() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        t.remote.close(&t.worker, PeerCloseReason::StepCompleted).await;
        // A restarted parent: nothing in memory, only what each end recorded.
        let restarted = bridge(t.home.end(), t.remote.end()).pump().await;
        assert_eq!(restarted, PeerBridgePass { closed: 1, ..pass() });
        assert_eq!(t.home.mirror_of(&t.worker).await.state, PeerParticipantState::Closed);
        // Mirrors are matched by the other end's workspace: one from elsewhere is not this bridge's.
        let elsewhere = LocalPeerBridgeEnd {
            workspace_id: "ws-elsewhere".into(),
            ..t.remote.end()
        };
        assert_eq!(bridge(t.home.end(), elsewhere).pump().await.closed, 0);
    });
}

#[test]
fn settles_a_refused_forward_only_once_the_senders_status_message_is_written() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let refusing = Changed::on_send(t.remote.end(), || Some(too_many()));
        let losing = RefCell::new(Some(lost()));
        let lossy = Changed::on_send(t.home.end(), move || losing.take());
        let sent = t.home.send(&t.lead, &worker_here, "hello").await;
        let bridge = bridge(lossy, refusing);
        let stopped = PeerBridgePass {
            interrupted: interrupted(),
            ..pass()
        };
        assert_eq!(bridge.pump().await, stopped);
        assert_eq!(t.home.delivery(&sent, &worker_here).await, PeerDeliveryState::Pending);
        assert_eq!(bridge.pump().await, PeerBridgePass { refused: 1, ..pass() });
        assert_eq!(t.home.delivery(&sent, &worker_here).await, PeerDeliveryState::Received);
        let notes: Vec<_> = t.home.inbox(&t.lead).await.iter().map(|note| note.kind).collect();
        assert_eq!(notes, [PeerMessageKind::Status]);
    });
}

fn closing(closed: usize, failed: &[&str]) -> PeerBridgeClosing {
    PeerBridgeClosing {
        closed,
        failed: failed.iter().map(|&failed| failed.to_owned()).collect(),
    }
}

#[test]
fn leaves_another_delegated_runs_mirrors_alone_on_the_same_remote_and_in_the_same_group() {
    local(async {
        let t = two_daemons().await;
        // A second step delegated to the same remote daemon: another run there, so another scope.
        let second = Daemon::new(peer_service(), "run_REMOTE", "remote-owner", "ws-remote");
        let other = second.join("other").await;
        let here = LocalPeerBridgeEnd {
            binding: PeerBindingStep::new(t.home.root.clone(), "step_second".into(), "delegated".into()),
            ..t.home.end()
        };
        let bridge = bridge(here, second.end());
        for _ in 0..2 {
            assert_eq!(t.bridge.pump().await.closed, 0);
            assert_eq!(bridge.pump().await.closed, 0);
        }
        let states = async || {
            let (mine, others) = (t.home.mirror_of(&t.worker).await, t.home.mirror_of(&other).await);
            (mine.state, others.state)
        };
        let (open, closed) = (PeerParticipantState::Registered, PeerParticipantState::Closed);
        assert_eq!(states().await, (open, open));
        assert_eq!(bridge.close().await, closing(2, &[]));
        assert_eq!(states().await, (open, closed));
    });
}

#[test]
fn closes_every_mirror_on_both_ends_once_the_delegated_run_ended_one_end_failing_or_not() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let waiting = t.home.send(&t.lead, &worker_here, "too late").await;
        let home_down = Down {
            end: t.home.end(),
            fails: Some("journal busy"),
            started: Rc::default(),
        };
        let home_down = bridge(home_down, t.remote.end());
        // The lead is still open at home: its mirror on the remote closes all the same.
        assert_eq!(home_down.close().await, closing(1, &["home: journal busy"]));
        assert_eq!(t.remote.mirror_of(&t.lead).await.state, PeerParticipantState::Closed);
        assert_eq!(
            t.home.mirror_of(&t.worker).await.state,
            PeerParticipantState::Registered
        );
        assert_eq!(t.bridge.close().await, closing(1, &[]));
        assert_eq!(t.bridge.close().await, closing(0, &[]));
        assert_eq!(
            t.home.delivery(&waiting, &worker_here).await,
            PeerDeliveryState::Undeliverable
        );
    });
}

#[test]
fn stops_a_pass_and_a_close_at_their_bound_when_an_end_hangs_starts_nothing_more_and_closes_the_other_end() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let soon = || AbortSignal::timeout(Duration::from_millis(50));
        let signal = Rc::new(RefCell::new(soon()));
        let bounded = |end: Rc<dyn PeerBridgeEnd>| BoundedPeerBridgeEnd {
            end,
            signal: {
                let signal = signal.clone();
                Rc::new(move || signal.borrow().clone())
            },
        };
        // The parent's end once its journal hangs: every operation starts and never answers.
        let started = Rc::default();
        let hung = Down {
            end: t.home.end(),
            fails: None,
            started: Rc::clone(&started),
        };
        let bridge = bridge(bounded(Rc::new(hung)), bounded(Rc::new(t.remote.end())));
        assert_eq!(bridge.pump().await.interrupted, Some("out of time".into()));
        *signal.borrow_mut() = soon();
        assert_eq!(bridge.close().await, closing(1, &["home: out of time"]));
        assert_eq!(t.remote.mirror_of(&t.lead).await.state, PeerParticipantState::Closed);
        assert_eq!(*started.borrow(), ["participants", "participants"]);
        // Past the bound nothing is even started.
        assert_eq!(
            bridge.close().await,
            closing(0, &["home: out of time", "remote: out of time"])
        );
        assert_eq!(started.borrow().len(), 2);
    });
}

#[test]
fn an_operation_that_is_no_longer_waited_for_goes_on_by_itself() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        // The mirror's owner loses the time to wait while the close is written.
        let stop = AbortController::new();
        let end = BoundedPeerBridgeEnd {
            end: Rc::new(Changed::on_send(t.remote.end(), || None)),
            signal: Rc::new({
                let signal = stop.signal();
                move || signal.clone()
            }),
        };
        let mirror = t.remote.mirror_of(&t.lead).await;
        let mirror = PeerBridgeCaller {
            scope_id: mirror.scope_id,
            participant_id: mirror.participant_id,
            generation: mirror.generation,
        };
        let closing = Promise::start(async move { end.close_mirror(&mirror).await });
        stop.abort_default();
        let _ = closing.await;
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(t.remote.mirror_of(&t.lead).await.state, PeerParticipantState::Closed);
    });
}

#[test]
fn runs_one_pass_at_a_time() {
    local(async {
        let t = two_daemons().await;
        let (a, b) = (t.bridge.pump(), t.bridge.pump());
        // Both are told of the one pass, which a second would have found nothing left to do after.
        assert_eq!((a.await.mirrored, b.await.mirrored), (2, 2));
        assert_eq!(t.bridge.pump().await, pass());
    });
}

#[test]
fn reads_every_copy_a_side_admitted() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker_here = t.home.mirror_of(&t.worker).await.participant_id;
        let mut sent = Vec::new();
        for n in 0..3 {
            sent.push(t.home.send(&t.lead, &worker_here, &format!("note {n}")).await);
        }
        t.bridge.pump().await;
        let mut originals: Vec<_> = t.remote.end().counterparts().await.unwrap();
        let named = |copied: &str| {
            sent.iter()
                .position(|id| copied == format!("{id}:{}", t.worker.participant_id))
        };
        originals.sort_by_key(|(_, copied)| named(copied));
        let scope = t.remote.scope_id();
        let admitted = t.remote.service.messages(&scope, PeerMessageFilter::default()).await;
        assert_eq!(admitted.unwrap().items.len(), 3);
        let order: Vec<_> = originals.iter().map(|(_, copied)| named(copied)).collect();
        assert_eq!(order, [Some(0), Some(1), Some(2)]);
        assert!(t.home.end().counterparts().await.unwrap().is_empty());
    });
}

#[test]
fn a_copys_key_names_its_original_and_a_refusals_does_not() {
    let (message_id, recipient) = ("msg_0000000000000000000000000Z", "ppt_0000000000000000000000000Z");
    let key = bridged_idempotency_key(message_id, recipient);
    assert_eq!(key, format!("bridge:{message_id}:{recipient}"));
    // The second is a copy's of a release before 0.12.
    for (key, recipient_id) in [(key, Some(recipient)), (format!("bridge:{message_id}"), None)] {
        let origin = BridgedOrigin {
            message_id,
            recipient_id,
        };
        assert_eq!(bridged_copy(&key).and_then(BridgedOrigin::read), Some(origin), "{key}");
    }
    for other in [
        message_id,
        &format!("bridge:refused:{message_id}"),
        &format!("bridge:{message_id}:"),
        &format!("bridge:{message_id}:step"),
        &format!("bridge:{message_id}:{recipient}:"),
        "bridge:",
        "bridge:msg_1",
        "bridge:not-a-message",
    ] {
        assert_eq!(bridged_copy(other), None, "{other}");
    }
}

/// A message to two agents, each of whose copies lost its confirmation under the key that `change` made of
/// it: what the next pass did. Each agent has it once.
async fn forwarded_again(
    change: fn(&mut PeersBridgeSendParamsInput),
    lists: fn(&mut Vec<(String, String)>),
) -> PeerBridgePass {
    let clock = FakeClock::new();
    let t = two_daemons_from(peer_service_after(1_000, clock.clone())).await;
    let tester = t.remote.join("tester").await;
    t.bridge.pump().await;
    let mut to = Vec::new();
    for agent in [&t.worker, &tester] {
        to.push(t.home.mirror_of(agent).await.participant_id);
    }
    let sent = t.home.try_send(&t.lead, "", "once", |input| input.to = to).await;
    sent.unwrap();
    let cut = Changed {
        drops: Some(change),
        ..Changed::new(t.remote.end())
    };
    let cut = bridge(t.home.end(), cut);
    for _ in 0..2 {
        assert_eq!(cut.pump().await.interrupted, interrupted());
    }
    clock.advance(10_000);
    let after = Changed {
        lists,
        ..Changed::new(t.remote.end())
    };
    let again = bridge(t.home.end(), after).pump().await;
    for agent in [&t.worker, &tester] {
        assert_eq!(t.remote.bodies(agent).await, ["once"]);
    }
    assert!(t.home.inbox(&t.lead).await.is_empty());
    again
}

/// The next pass after a copy of a release before 0.12, which had no copy to name for the message that it
/// refers to, and was replaced before it was answered. What the next pass did, and what its sender hears.
async fn copied_without_its_reference(lists: fn(&mut Vec<(String, String)>)) -> (PeerBridgePass, Vec<String>) {
    let clock = FakeClock::new();
    let t = two_daemons_from(peer_service_after(1_000, clock.clone())).await;
    t.bridge.pump().await;
    let worker = t.home.mirror_of(&t.worker).await.participant_id;
    let first = t.home.send(&t.lead, &worker, "first").await;
    t.bridge.pump().await;
    let refer = |input: &mut PeerSendInput| input.in_reply_to = Some(first);
    t.home.try_send(&t.lead, &worker, "second", refer).await.unwrap();
    let before = Changed {
        drops: Some(|copy| {
            copy.idempotency_key.truncate("bridge:msg_".len() + 26);
            copy.in_reply_to = None;
        }),
        ..Changed::new(t.remote.end())
    };
    assert_eq!(bridge(t.home.end(), before).pump().await.interrupted, interrupted());
    clock.advance(10_000);
    let after = Changed {
        lists,
        ..Changed::new(t.remote.end())
    };
    let after = bridge(t.home.end(), after);
    let again = after.pump().await;
    assert_eq!(t.remote.bodies(&t.worker).await, ["first", "second"]);
    after.pump().await;
    assert!(t.remote.bodies(&t.worker).await.is_empty());
    (again, t.home.bodies(&t.lead).await)
}

#[test]
fn a_copy_whose_reference_was_another_is_not_sent_a_second_time() {
    local(async {
        let (again, heard) = copied_without_its_reference(|_| {}).await;
        assert_eq!(again, PeerBridgePass { replayed: 1, ..pass() });
        assert!(heard.is_empty(), "{heard:?}");
        // A remote before 0.12 does not say who has it, and a list may end before it: nobody gets it again, and
        // the sender hears of it.
        for lists in [unnamed, without_old] {
            let (again, heard) = copied_without_its_reference(lists).await;
            assert_eq!(again, PeerBridgePass { refused: 1, ..pass() });
            assert!(heard[0].ends_with("the delegation bridge: PEER_IDEMPOTENCY_CONFLICT."));
            assert_eq!(heard.len(), 1);
        }
    });
}

#[test]
fn a_message_whose_confirmations_were_lost_reaches_each_of_two_agents_once() {
    local(async {
        // A list that leaves the copies out proves nothing: each is a replay all the same.
        for lists in [|_: &mut Vec<_>| {}, |pairs: &mut Vec<_>| pairs.clear()] {
            let again = forwarded_again(|_| {}, lists).await;
            assert_eq!(again, PeerBridgePass { replayed: 2, ..pass() });
        }
        // A release before 0.12 wrote no recipient into the key, and could not copy it for the second agent.
        // Nor does such a remote say who has it.
        for lists in [|_: &mut Vec<_>| {}, unnamed] {
            let old_key =
                |copy: &mut PeersBridgeSendParamsInput| copy.idempotency_key.truncate("bridge:msg_".len() + 26);
            let expected = PeerBridgePass {
                replayed: 1,
                forwarded: 1,
                ..pass()
            };
            assert_eq!(forwarded_again(old_key, lists).await, expected);
        }
    });
}

#[test]
fn a_message_that_came_back_and_never_arrived_is_delivered_when_the_far_end_lists_nothing() {
    local(async {
        let t = two_daemons().await;
        t.bridge.pump().await;
        let worker = t.home.mirror_of(&t.worker).await.participant_id;
        t.home.send(&t.lead, &worker, "late").await;
        let cut = Changed::on_send(t.remote.end(), || Some(lost()));
        assert_eq!(bridge(t.home.end(), cut).pump().await.interrupted, interrupted());
        let after = Changed {
            lists: Vec::clear,
            ..Changed::new(t.remote.end())
        };
        let again = bridge(t.home.end(), after).pump().await;
        assert_eq!(again, PeerBridgePass { forwarded: 1, ..pass() });
        assert_eq!(t.remote.bodies(&t.worker).await, ["late"]);
    });
}

#[test]
fn the_collaboration_field_is_taken_by_admit_fields() {
    let hello = |fields: Option<&[&str]>| HelloResult {
        admit_fields: fields.map(|fields| fields.iter().map(|field| field.to_string()).collect()),
        ..HelloResult::new(PROTOCOL_VERSION, "test".into(), Vec::new())
    };
    assert!(takes_collaboration(&hello(Some(&["origin", "collaboration"]))));
    assert!(!takes_collaboration(&hello(Some(&["origin"]))));
    assert!(!takes_collaboration(&hello(None)));
    let field = |group: &str| json!({ "group": group, "workspaceId": "ws", "scopeId": "s" });
    assert!(RUN_COLLABORATION_SCHEMA.accepts(&field("build")));
    assert!(!RUN_COLLABORATION_SCHEMA.accepts(&field("Not A Group")));
}

#[test]
fn the_collaboration_field_is_recorded_only_by_a_daemon_that_takes_it() {
    let field = |workspace: &str| {
        Some(RunCollaboration {
            group: "build".into(),
            workspace_id: workspace.into(),
            scope_id: "psc_parent".into(),
        })
    };
    let here = Some("ws-remote");
    let code = |recorded: Result<Option<RunCollaboration>>| code_of(&recorded.unwrap_err()).to_string();
    assert_eq!(collaboration_to_record(None, false, here, None).unwrap(), None);
    let untaken = collaboration_to_record(field("ws-parent"), false, here, None);
    assert_eq!(code(untaken), "NOT_SUPPORTED");
    let recorded = collaboration_to_record(field("ws-parent"), true, here, Some("ws-parent"));
    assert_eq!(recorded.unwrap(), field("ws-parent"));
    // Never naming this daemon, or another origin.
    let own = collaboration_to_record(field("ws-remote"), true, here, None);
    assert_eq!(code(own), "AUTH_FORBIDDEN");
    let other = collaboration_to_record(field("ws-parent"), true, here, Some("ws-other"));
    assert_eq!(code(other), "AUTH_FORBIDDEN");
}
