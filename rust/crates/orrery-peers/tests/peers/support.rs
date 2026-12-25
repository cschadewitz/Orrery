//! What the peer tests share: a service over a journal in memory, and participants to call it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_core::peers::*;
use orrery_model::*;
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, PeerAuditFact, StepPeerDelivery};
use orrery_store::{MailboxAppendOptions, MailboxAppendResult, MailboxDecide, MailboxJournal};

pub const ROOT: &str = "run_ROOT";
/// 2026-12-10T00:00:00.000Z
pub const T0: i64 = 1_796_860_800_000;

pub fn scope_id() -> String {
    peer_run_scope_id(ROOT)
}

/// What `InMemoryMailboxJournal` promises, without the inbox under it: the reducer's checks, the
/// guard before every write, and one append at a time.
#[derive(Default)]
pub struct Journal {
    scopes: RefCell<BTreeMap<String, Vec<Rc<PeerEvent>>>>,
    states: RefCell<HashMap<String, Rc<PeerScopeState>>>,
    turn: tokio::sync::Mutex<()>,
    /// Fails every read while set.
    pub broken: Cell<bool>,
}

#[async_trait(?Send)]
impl MailboxJournal for Journal {
    fn durable(&self) -> bool {
        false
    }

    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult> {
        let _turn = self.turn.lock().await;
        let state = self.state(scope_id).await?;
        let Some(draft) = decide(&state)? else {
            return Ok(MailboxAppendResult { event: None, state });
        };
        let event = with_peer_event_seq(draft, state.next_seq);
        let next = Rc::new(apply_peer_event(&state, &event, options.limits.as_ref())?);
        for _ in 0..2 {
            if let Some(guard) = &options.guard {
                guard()?;
            }
            tokio::task::yield_now().await;
        }
        let event = Rc::new(event);
        (self.scopes.borrow_mut().entry(scope_id.to_owned()).or_default()).push(event.clone());
        self.states.borrow_mut().insert(scope_id.to_owned(), next.clone());
        Ok(MailboxAppendResult {
            event: Some(event),
            state: next,
        })
    }

    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>> {
        Ok(self.scopes.borrow().get(scope_id).cloned().unwrap_or_default())
    }

    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>> {
        tokio::task::yield_now().await;
        if self.broken.get() {
            return Err(orrery_base::OrreryError::plain("the journal cannot be read"));
        }
        Ok(self.states.borrow().get(scope_id).cloned().unwrap_or_default())
    }

    async fn list(&self) -> Result<Vec<String>> {
        Ok(self.scopes.borrow().keys().cloned().collect())
    }
}

/// `registration(name, overrides)`: the overrides are fields of the TypeScript's object.
pub fn registration(name: &str) -> PeerRegistration {
    PeerRegistration {
        scope: PeerScope::Run(PeerScopeRun {
            scope_id: scope_id(),
            root_run_id: ROOT.into(),
        }),
        binding: PeerBinding::Step(PeerBindingStep::new(ROOT.into(), format!("step_{name}"), name.into())),
        groups: vec!["build-team".into()],
        role: None,
        label: name.into(),
        owner_principal_id: "owner".into(),
        attempt: PeerAttempt::new(format!("step_{name}")),
        can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
        delivery_mode: PeerDeliveryMode::Tools,
        steer: false,
        inbox_turns: 1,
        bridged: None,
        limits: None,
        max_participants: None,
    }
}

pub struct Peers {
    pub service: JournalPeerService,
    pub journal: Rc<Journal>,
    pub clock: FakeClock,
    pub audit: Rc<RefCell<Vec<PeerAuditFact>>>,
    calls: Cell<u32>,
}

impl Peers {
    pub fn new() -> Self {
        Self::with(|_| {})
    }

    pub fn limited(limits: Json) -> Self {
        Self::with(move |options| options.limits = Some(limits_of(limits)))
    }

    pub fn with(set: impl FnOnce(&mut JournalPeerServiceOptions)) -> Self {
        Self::over(Rc::default(), FakeClock::at(T0), set)
    }

    /// A service over a journal that has been used before: a new process on the same store.
    pub fn over(journal: Rc<Journal>, clock: FakeClock, set: impl FnOnce(&mut JournalPeerServiceOptions)) -> Self {
        let audit = Rc::new(RefCell::new(Vec::new()));
        let mut options = JournalPeerServiceOptions::new(journal.clone());
        options.clock = Rc::new(clock.clone());
        options.audit = Some({
            let audit = audit.clone();
            Rc::new(move |fact| audit.borrow_mut().push(fact))
        });
        set(&mut options);
        Peers {
            service: JournalPeerService::new(options),
            journal,
            clock,
            audit,
            calls: Cell::new(0),
        }
    }

    pub async fn try_join(&self, registration: PeerRegistration) -> Result<PeerCaller> {
        let participant = self.service.register(registration).await?;
        Ok(PeerCaller {
            scope_id: participant.scope_id,
            participant_id: participant.participant_id,
            generation: participant.generation,
        })
    }

    pub async fn join(&self, name: &str) -> PeerCaller {
        self.try_join(registration(name)).await.unwrap()
    }

    /// A send under a key of its own.
    pub async fn try_send(
        &self,
        from: &PeerCaller,
        to: &[&PeerCaller],
        body: &str,
        set: impl FnOnce(&mut PeerSendInput),
    ) -> Result<PeerSendResult> {
        let call = self.calls.replace(self.calls.get() + 1) + 1;
        let key = derived_peer_idempotency_key(&from.participant_id, from.generation, &format!("call-{call}"), None);
        let mut input = message(to, body, &key);
        set(&mut input);
        self.service.send(from, input).await
    }

    pub async fn send(&self, from: &PeerCaller, to: &[&PeerCaller], body: &str) -> String {
        let sent = self.try_send(from, to, body, |_| {}).await.unwrap();
        assert!(!sent.replayed);
        sent.message_id
    }

    pub async fn claim(&self, caller: &PeerCaller, via: PeerDeliveredVia) -> PeerClaimBatch {
        self.service.claim(caller, PeerClaimOptions::via(via)).await.unwrap()
    }

    pub async fn advance_generation(&self, caller: &PeerCaller, step_run_id: &str) -> Result<PeerParticipant> {
        let advance = PeerAdvance {
            scope_id: caller.scope_id.clone(),
            participant_id: caller.participant_id.clone(),
            attempt: PeerAttempt::new(step_run_id.into()),
            delivery_mode: PeerDeliveryMode::Tools,
        };
        self.service.advance_generation(advance).await
    }

    pub async fn close(&self, caller: &PeerCaller, reason: PeerCloseReason) -> Result<()> {
        (self.service.close(&caller.scope_id, &caller.participant_id, reason)).await
    }

    pub async fn delivery(&self, message_id: &str, to: &PeerCaller) -> PeerDelivery {
        let record = self.service.message(&scope_id(), message_id).await.unwrap().unwrap();
        record.deliveries[&to.participant_id].clone()
    }

    pub async fn delivery_state(&self, message_id: &str, to: &PeerCaller) -> PeerDeliveryState {
        self.delivery(message_id, to).await.state
    }
}

pub fn message(to: &[&PeerCaller], body: &str, key: &str) -> PeerSendInput {
    PeerSendInput {
        to: to.iter().map(|peer| peer.participant_id.clone()).collect(),
        body: body.into(),
        idempotency_key: key.into(),
        ..PeerSendInput::default()
    }
}

pub fn limits_of(limits: Json) -> PeerLimitsInput {
    serde_json::from_value(limits).unwrap()
}

/// The code a call is refused with, or `resolved`.
pub fn code<T>(result: Result<T>) -> String {
    match result {
        Ok(_) => "resolved".to_owned(),
        Err(error) => {
            assert!(error.is_orrery(), "{error:?}");
            error.code().as_str().to_owned()
        }
    }
}

pub fn bodies(batch: &PeerClaimBatch) -> Vec<&str> {
    batch.messages.iter().map(|message| message.body.as_str()).collect()
}

/// Start `work` now, as calling an async function does.
pub fn start<T: 'static>(work: impl Future<Output = T> + 'static) -> tokio::task::JoinHandle<T> {
    orrery_base::spawn(work)
}

/// Whether the error has this code and this one detail.
pub fn refused_with<T>(result: Result<T>, code: ErrorCode, key: &str, value: &str) -> bool {
    result.is_err_and(|error| error.is(code) && error.detail(key) == Some(&json!(value)))
}

/// What a step hands to checkpoint and live delivery for `caller`.
pub fn delivery_of(service: Rc<dyn PeerService>, caller: &PeerCaller, clock: &FakeClock) -> StepPeerDelivery {
    let (caller, clock) = (caller.clone(), clock.clone());
    StepPeerDelivery {
        service,
        caller: Rc::new(move || Some(caller.clone())),
        inbox_turns: 1,
        max_batch_messages: PeerLimits::DEFAULTS.max_batch_messages,
        max_batch_bytes: PeerLimits::DEFAULTS.max_batch_bytes,
        now: Some(Rc::new(move || orrery_base::Clock::now(&clock))),
        settle_receipts: None,
    }
}

/// The deliveries to `to`, in the order of the messages.
pub async fn deliveries_of(peers: &Peers, to: &PeerCaller) -> Vec<PeerDelivery> {
    let filter = PeerMessageFilter {
        participant_id: Some(to.participant_id.clone()),
        ..PeerMessageFilter::default()
    };
    let page = peers.service.messages(&scope_id(), filter).await.unwrap();
    page.items
        .iter()
        .map(|message| message.deliveries[&to.participant_id].clone())
        .collect()
}

pub async fn states_of(peers: &Peers, to: &PeerCaller) -> Vec<PeerDeliveryState> {
    deliveries_of(peers, to)
        .await
        .iter()
        .map(|delivery| delivery.state)
        .collect()
}
