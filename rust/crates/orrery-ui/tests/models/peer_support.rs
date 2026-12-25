//! A peer service over a mailbox journal in memory, and participants to call it.
//!
//! The TypeScript's tests use its `FakePeerService`. Here it is the daemon's own service, set to
//! answer as that fake does where the two differ: an open participant reads `idle`, and every
//! artifact reference is readable to participants.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{FakeClock, OrreryError, Result, Subscription};
use orrery_core::features::only_features;
use orrery_core::peers::*;
use orrery_model::{
    PeerAction, PeerArtifactRef, PeerAttempt, PeerBinding, PeerBindingStep, PeerCloseReason, PeerDeliveryMode,
    PeerParticipant, PeerPresence, PeerScope, PeerScopeRun,
};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions};
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::local;

/// 2026-12-10T09:00:00.000Z
const T0: i64 = 1_796_893_200_000;

/// Run a test with the `peer-collaboration` flag on.
pub fn with_the_flag(test: impl Future<Output = ()>) {
    let _on = only_features(&["peer-collaboration"]);
    local(test);
}

pub fn peer_service() -> JournalPeerService {
    let clock = Rc::new(FakeClock::at(T0));
    let mut options = JournalPeerServiceOptions::new(Rc::new(InMemoryMailboxJournal::new(clock.clone())));
    options.clock = clock;
    options.presence = Some(Rc::new(|_, _| Box::pin(async { Ok(PeerPresence::Idle) })));
    options.artifact_visible = Some(Rc::new(|_, _| Box::pin(async { Ok(true) })));
    JournalPeerService::new(options)
}

/// A step of `run_id`, in the tree of `root_run_id`.
pub fn registration(root_run_id: &str, run_id: &str, name: &str) -> PeerRegistration {
    PeerRegistration {
        scope: PeerScope::Run(PeerScopeRun {
            scope_id: peer_run_scope_id(root_run_id),
            root_run_id: root_run_id.to_owned(),
        }),
        binding: PeerBinding::Step(PeerBindingStep::new(
            run_id.to_owned(),
            format!("step-{name}"),
            name.to_owned(),
        )),
        groups: vec!["build-team".to_owned()],
        role: None,
        label: name.to_owned(),
        owner_principal_id: "bot".to_owned(),
        attempt: PeerAttempt::new(format!("step-{name}")),
        can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
        delivery_mode: PeerDeliveryMode::Tools,
        steer: false,
        inbox_turns: 1,
        bridged: None,
        limits: None,
        max_participants: None,
    }
}

/// The service, with a key for each message that is sent.
pub struct Peers {
    pub service: JournalPeerService,
    calls: Cell<u32>,
}

impl Peers {
    pub fn new() -> Self {
        Peers {
            service: peer_service(),
            calls: Cell::new(0),
        }
    }

    pub async fn register(&self, registration: PeerRegistration) -> PeerCaller {
        let participant = self.service.register(registration).await.unwrap();
        PeerCaller {
            scope_id: participant.scope_id,
            participant_id: participant.participant_id,
            generation: participant.generation,
        }
    }

    pub async fn join(&self, root_run_id: &str, run_id: &str, name: &str) -> PeerCaller {
        self.register(registration(root_run_id, run_id, name)).await
    }

    pub async fn send(&self, from: &PeerCaller, to: &[&PeerCaller], body: &str) -> PeerSendResult {
        self.send_with(from, to, body, |_| {}).await
    }

    /// A message with these references: an artifact, and the run the sender says it is in.
    pub async fn send_refs(
        &self,
        from: &PeerCaller,
        to: &PeerCaller,
        body: &str,
        refs: &[(&str, Option<&str>)],
    ) -> PeerSendResult {
        let refs = refs.iter().map(|&(artifact_id, run_id)| PeerArtifactRef {
            artifact_id: artifact_id.to_owned(),
            run_id: run_id.map(str::to_owned),
        });
        self.send_with(from, &[to], body, |input| input.artifact_refs = refs.collect())
            .await
    }

    pub async fn send_with(
        &self,
        from: &PeerCaller,
        to: &[&PeerCaller],
        body: &str,
        set: impl FnOnce(&mut PeerSendInput),
    ) -> PeerSendResult {
        let call = format!("c{}", self.calls.replace(self.calls.get() + 1) + 1);
        let mut input = PeerSendInput {
            to: to.iter().map(|peer| peer.participant_id.clone()).collect(),
            body: body.to_owned(),
            idempotency_key: derived_peer_idempotency_key(&from.participant_id, from.generation, &call, None),
            ..PeerSendInput::default()
        };
        set(&mut input);
        self.service.send(from, input).await.unwrap()
    }
}

/// What a changed service answers to `participants`.
#[derive(Clone, Copy)]
pub enum Participants {
    Real,
    None,
    Unreadable,
}

/// A service of which a test changes some answers.
pub struct Changed {
    pub service: JournalPeerService,
    /// A message its `message` no longer finds.
    pub gone: Option<String>,
    pub participants: Cell<Participants>,
    /// Its next `confirm` fails.
    pub refuses_confirm: Cell<bool>,
    /// Who listens, for a test that tells the changes itself.
    listener: RefCell<Option<Rc<dyn Fn(&PeerChange)>>>,
}

impl Changed {
    pub fn new(service: JournalPeerService) -> Self {
        Changed {
            service,
            gone: None,
            participants: Cell::new(Participants::Real),
            refuses_confirm: Cell::new(false),
            listener: RefCell::default(),
        }
    }

    pub fn tell(&self, scope_id: &str, seq: i64) {
        let listener = self.listener.borrow().clone().unwrap();
        listener(&PeerChange {
            scope_id: scope_id.to_owned(),
            seq,
        });
    }
}

#[async_trait(?Send)]
impl PeerService for Changed {
    async fn register(&self, input: PeerRegistration) -> Result<PeerParticipant> {
        self.service.register(input).await
    }
    async fn advance_generation(&self, input: PeerAdvance) -> Result<PeerParticipant> {
        self.service.advance_generation(input).await
    }
    async fn close(&self, scope_id: &str, participant_id: &str, reason: PeerCloseReason) -> Result<()> {
        self.service.close(scope_id, participant_id, reason).await
    }
    async fn discover(&self, caller: &PeerCaller, page: PeerPageRequest) -> Result<PeerPage<PeerDirectoryEntry>> {
        self.service.discover(caller, page).await
    }
    async fn send(&self, caller: &PeerCaller, input: PeerSendInput) -> Result<PeerSendResult> {
        self.service.send(caller, input).await
    }
    async fn claim(&self, caller: &PeerCaller, options: PeerClaimOptions) -> Result<PeerClaimBatch> {
        self.service.claim(caller, options).await
    }
    async fn confirm(&self, caller: &PeerCaller, claim_id: &str) -> Result<()> {
        if self.refuses_confirm.take() {
            return Err(OrreryError::plain("the journal refused the write"));
        }
        self.service.confirm(caller, claim_id).await
    }
    async fn release(&self, caller: &PeerCaller, claim_id: &str, options: PeerReleaseOptions) -> Result<()> {
        self.service.release(caller, claim_id, options).await
    }
    async fn unacknowledged(&self, caller: &PeerCaller, bounds: PeerBatchBounds) -> Result<PeerUnacknowledged> {
        self.service.unacknowledged(caller, bounds).await
    }
    async fn acknowledge(&self, caller: &PeerCaller, message_ids: &[String]) -> Result<PeerAckResult> {
        self.service.acknowledge(caller, message_ids).await
    }
    async fn wait(&self, caller: &PeerCaller, options: PeerWaitOptions) -> Result<PeerWaitOutcome> {
        self.service.wait(caller, options).await
    }
    async fn participants(&self, scope_id: &str) -> Result<Vec<PeerParticipantSnapshot>> {
        match self.participants.get() {
            Participants::Real => self.service.participants(scope_id).await,
            Participants::None => Ok(Vec::new()),
            Participants::Unreadable => Err(OrreryError::plain("journal unreadable")),
        }
    }
    async fn messages(&self, scope_id: &str, filter: PeerMessageFilter) -> Result<PeerPage<PeerMessageRecord>> {
        self.service.messages(scope_id, filter).await
    }
    async fn message(&self, scope_id: &str, message_id: &str) -> Result<Option<PeerMessageRecord>> {
        if self.gone.as_deref() == Some(message_id) {
            return Ok(None);
        }
        self.service.message(scope_id, message_id).await
    }
    async fn cancel(&self, scope_id: &str, message_id: &str, actor: PeerCancelActor) -> Result<()> {
        self.service.cancel(scope_id, message_id, actor).await
    }
    fn on_change(&self, listener: Rc<dyn Fn(&PeerChange)>) -> Subscription {
        *self.listener.borrow_mut() = Some(listener);
        Subscription::new(|| {})
    }
}
