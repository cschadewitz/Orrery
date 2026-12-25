//! Live delivery into a running turn (#1854; experimental flag `peer-collaboration`): the one engine
//! module through which text reaches a step's turn while it runs, for a peer's steer request and for
//! an operator's guidance alike (plan §7: one module, two sources).
//!
//! - **Sources.** [`LiveSource::Peer`]: messages waiting for the step's participant whose sender
//!   asked for `intent: "steer"`; they are claimed `via: "steer"`, framed as a checkpoint block (the
//!   same frame and notice), and handed to the turn. [`LiveSource::Operator`]: a person's guidance,
//!   for any agent step, in a collaboration group or not.
//! - **Outcomes.** `steered`: the running turn took it. `queued-for-checkpoint`: it goes with the
//!   step's next prompt instead (a peer message stays `pending` in its mailbox, an operator's words
//!   are held by the session or here, `take_queued`). `refused`: it goes nowhere, and the caller
//!   says why.
//! - **Never a second prompt.** Nothing here calls `prompt`. Text reaches a turn only through the
//!   session's native steer (`AgentSession::steering`): Codex app-server's `turn/steer`, the Claude
//!   Agent SDK's PostToolUse hook (`live_steer`; the spike in the plan's notes says why that and not
//!   a queued user message). A route with none (ACP, the stdio shim) falls back to the checkpoint.
//! - **Opt-in, bounded, audited.** Only a node that opted in (`collaboration.steer`, or the step's
//!   own opt-in outside a group) takes steers; at most `steersPerStep` per visit and
//!   `steersPerMinute` per recipient. A peer steer over the bounds is delivered at the checkpoint
//!   as an inbox message; an operator's is refused. Every attempt is audited: ids, counts and
//!   outcomes, never the text.
//! - **One admission budget for a person's words.** An operator's guidance takes a share of the
//!   same bounds whether the turn took it or it is held for the next prompt (queued here, or held
//!   by the session itself, `next-prompt`): accepted guidance is admitted text either way, so a
//!   route with no native steer cannot pile more into the next prompt than a steering route could
//!   send into the turn. Only guidance that surely went nowhere (a refusal, or a send that failed
//!   before it could have reached the session) gives its share back. A peer steer request that
//!   falls back to the checkpoint stays an inbox message, bounded by the mailbox, not here.
//! - **Confirmation order.** A peer batch is claimed first (`via: "steer"`, which the service limits
//!   to steer requests; a batch that holds anything else goes back untouched), then handed to the
//!   turn, then confirmed only when the session says it was steered. A turn that ends before it
//!   could take the batch releases it untouched (`not-steered`); an unknown answer (always, on the
//!   Claude Agent SDK's hook, which Claude Code never confirms) or an error after the words may
//!   have gone releases it as possibly delivered, so it comes back marked as a possible repeat.
//! - **Shares of the bounds** are taken before the first await and given back by identity whenever
//!   nothing was handed off: no steer request, a turn that ended, a mailbox read or claim that
//!   failed, a refusal before the send. A person's guidance held for the next prompt was handed
//!   off, so it keeps its share.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{
    AbortSignal, Clock, ErrorCode, OrreryError, Promise, Resolver, Result, Subscription, caught, system_clock,
};
use orrery_contracts::agents::{AgentSession, SteerFrom, SteerOptions, SteerOutcome};
use orrery_core::peers::{
    PeerCaller, PeerClaimBatch, PeerClaimOptions, PeerLimits, PeerMessageFilter, PeerReleaseOptions,
};
use orrery_js::string;
use orrery_model::{PeerDeliveredVia, PeerDeliveryState, PeerIntent};
use orrery_run::live_delivery::{
    EndLiveTurn, LiveAuditEntry, LiveDelivery, LiveOutcome, LiveRefusal, LiveSource, LiveSourceKind, OperatorGuidance,
    QueuedGuidance,
};

use crate::checkpoint::{StepPeerDelivery, peer_checkpoint_block, prompt_may_have_reached};
use crate::pending::person_guidance;

/// The step a live delivery serves.
#[derive(Clone)]
pub struct LiveTarget {
    pub step_run_id: String,
    pub node_id: String,
    /// The node opted in to in-turn steering. Default off everywhere.
    pub steer: bool,
    /// The step's participant, when it joined a collaboration group. Peer sources need it.
    pub peers: Option<StepPeerDelivery>,
}

#[derive(Clone)]
pub struct LiveDeliveryOptions {
    pub steers_per_step: i64,
    pub steers_per_minute: i64,
    pub clock: Rc<dyn Clock>,
    /// Every attempt, after it settled. Must not panic.
    pub audit: Option<Rc<dyn Fn(&LiveAuditEntry)>>,
}

impl LiveDeliveryOptions {
    pub fn new(limits: &PeerLimits) -> Self {
        LiveDeliveryOptions {
            steers_per_step: limits.steers_per_step,
            steers_per_minute: limits.steers_per_minute,
            clock: system_clock(),
            audit: None,
        }
    }
}

const MINUTE: i64 = 60_000;
const PEEK_PAGES: usize = 10;

/// What the audit says of a failure: Orrery's error code when there is one, else a fixed phrase.
/// Never an error's own message, which can carry anything (a path, a provider's or a store's text),
/// and never a reason a session wrote: the audit is durable, so it holds only this module's words.
fn failure_code(error: &OrreryError) -> &str {
    if error.is_orrery() {
        error.code().as_str()
    } else {
        "an unexpected error"
    }
}

/// The audit's fixed words for what a session answered, whatever reason it gave with it.
fn session_said(outcome: SteerOutcome) -> &'static str {
    match outcome {
        SteerOutcome::Steered => "the turn took it",
        SteerOutcome::NotSteered => "the session could not take it",
        SteerOutcome::NextPrompt => "the session held it for its next prompt",
        SteerOutcome::Unknown => "whether the turn took it is unknown",
    }
}

fn queued_peer(reason: impl Into<String>, message_ids: Vec<String>) -> LiveOutcome {
    LiveOutcome::QueuedForCheckpoint {
        reason: reason.into(),
        message_ids,
        held_here: false,
    }
}

fn refused(code: ErrorCode, reason: impl Into<String>) -> LiveOutcome {
    let reason = reason.into();
    LiveOutcome::Refused(LiveRefusal { code, reason })
}

/// The turn that runs now.
struct Live {
    session: Rc<dyn AgentSession>,
    turn_id: String,
    on_steered: Option<Rc<dyn Fn(&LiveAuditEntry)>>,
}

/// A share of the steering bounds, held from the check until it is spent or given back.
struct BudgetShare {
    at: i64,
    /// A person's guidance held for the next prompt rather than steered.
    held: Cell<bool>,
}

struct Inner {
    target: LiveTarget,
    options: LiveDeliveryOptions,
    live: RefCell<Option<Rc<Live>>>,
    /// Every share of the bounds taken this visit and not given back, by identity, peer and
    /// operator alike: reserved before anything asynchronous, so two attempts can never pass on one
    /// check.
    shares: RefCell<Vec<Rc<BudgetShare>>>,
    queued: RefCell<Vec<QueuedGuidance>>,
    /// The peer steer under way, reserved synchronously before its first await, so there is never
    /// more than one and a turn's end waits for it. Only its owner clears it.
    in_flight: RefCell<Option<Promise<()>>>,
    again: Cell<bool>,
    /// Messages a turn could not take: not tried again in the same turn (the checkpoint has them).
    tried: RefCell<HashSet<String>>,
    changes: RefCell<Option<Subscription>>,
}

/// The live delivery of one step visit.
#[derive(Clone)]
pub struct StepLiveDelivery(Rc<Inner>);

/// A live delivery for one step visit.
pub fn create_live_delivery(target: LiveTarget, options: LiveDeliveryOptions) -> StepLiveDelivery {
    StepLiveDelivery(Rc::new(Inner {
        target,
        options,
        live: RefCell::default(),
        shares: RefCell::default(),
        queued: RefCell::default(),
        in_flight: RefCell::default(),
        again: Cell::default(),
        tried: RefCell::default(),
        changes: RefCell::default(),
    }))
}

impl LiveDelivery for StepLiveDelivery {
    fn turn(
        &self,
        session: Rc<dyn AgentSession>,
        turn_id: &str,
        on_steered: Option<Rc<dyn Fn(&LiveAuditEntry)>>,
    ) -> EndLiveTurn {
        let inner = self.0.clone();
        let steers = session.steering().is_some();
        let mine = Rc::new(Live {
            session,
            turn_id: turn_id.to_owned(),
            on_steered,
        });
        *inner.live.borrow_mut() = Some(mine.clone());
        inner.tried.borrow_mut().clear();
        if let Some(peers) = &inner.target.peers
            && inner.target.steer
            && steers
        {
            let caller = (peers.caller)();
            inner.changes.take();
            *inner.changes.borrow_mut() = caller.map(|caller| {
                let (inner, mine) = (Rc::downgrade(&inner), Rc::downgrade(&mine));
                peers.service.on_change(Rc::new(move |change| {
                    let (Some(inner), Some(mine)) = (inner.upgrade(), mine.upgrade()) else {
                        return;
                    };
                    if change.scope_id == caller.scope_id && inner.is_live(&mine) {
                        inner.deliver_peer(None);
                    }
                }))
            });
            // What arrived between the prompt's checkpoint and now.
            inner.deliver_peer(None);
        }
        Box::new(move || {
            Box::pin(async move {
                if inner.is_live(&mine) {
                    inner.live.take();
                    inner.changes.take();
                }
                inner.again.set(false);
                loop {
                    let steer = inner.in_flight.borrow().clone();
                    let Some(done) = steer else { break };
                    done.await;
                }
            })
        })
    }

    fn deliver(&self, source: LiveSource, signal: Option<AbortSignal>) -> Promise<Result<LiveOutcome>> {
        match source {
            LiveSource::Peer => self.0.deliver_peer(signal),
            LiveSource::Operator(guidance) => self.0.deliver_operator(guidance, signal),
        }
    }

    fn take_queued(&self) -> Vec<QueuedGuidance> {
        self.0.queued.take()
    }

    fn requeue(&self, items: Vec<QueuedGuidance>) {
        self.0.queued.borrow_mut().splice(0..0, items);
    }

    fn steers(&self) -> usize {
        self.0.shares.borrow().iter().filter(|share| !share.held.get()).count()
    }
}

impl Inner {
    fn is_live(&self, turn: &Rc<Live>) -> bool {
        self.live.borrow().as_ref().is_some_and(|live| Rc::ptr_eq(live, turn))
    }

    fn audit(&self, entry: &LiveAuditEntry) {
        if let Some(audit) = &self.options.audit {
            audit(entry);
        }
    }

    /// Takes one share of the bounds now, synchronously, or says why none may go. A share is spent
    /// when words may have reached a turn, and given back when they surely did not.
    fn reserve(&self) -> Result<Rc<BudgetShare>, String> {
        let LiveDeliveryOptions {
            steers_per_step,
            steers_per_minute,
            ..
        } = self.options;
        if steers_per_step <= 0 || steers_per_minute <= 0 {
            return Err("steering is turned off".to_owned());
        }
        let mut shares = self.shares.borrow_mut();
        if shares.len() as i64 >= steers_per_step {
            return Err(format!(
                "this step visit took its {steers_per_step} steer(s) (steersPerStep)"
            ));
        }
        let now = self.options.clock.now();
        if shares.iter().filter(|share| share.at > now - MINUTE).count() as i64 >= steers_per_minute {
            return Err(format!(
                "this step took {steers_per_minute} steer(s) in the last minute (steersPerMinute)"
            ));
        }
        let share = Rc::new(BudgetShare {
            at: now,
            held: Cell::new(false),
        });
        shares.push(share.clone());
        Ok(share)
    }

    fn give_back(&self, share: &Rc<BudgetShare>) {
        self.shares.borrow_mut().retain(|held| !Rc::ptr_eq(held, share));
    }

    /// Everything up to the reservation is synchronous: no await between the checks and taking the
    /// slot and the share, so overlapping calls cannot pass on the same checks.
    fn deliver_peer(self: &Rc<Self>, signal: Option<AbortSignal>) -> Promise<Result<LiveOutcome>> {
        let answer = |outcome| Promise::resolved(Ok(outcome));
        let Some(peers) = self.target.peers.clone() else {
            return answer(refused(
                ErrorCode::PeerUnsupported,
                "the step is not in a collaboration group",
            ));
        };
        let Some(caller) = (peers.caller)() else {
            return answer(refused(ErrorCode::RunState, "the step let go of its participant"));
        };
        let queued = |reason: &str| answer(queued_peer(reason, Vec::new()));
        if !self.target.steer {
            return queued("the node did not opt in to steering (collaboration.steer)");
        }
        let Some(turn) = self.live.borrow().clone() else {
            return queued("no turn is running");
        };
        if turn.session.steering().is_none() {
            return queued("the agent's route has no native steer");
        }
        if self.in_flight.borrow().is_some() {
            self.again.set(true);
            return queued("a steer is already in flight; tried again when it settles");
        }
        let reserved = self.reserve();
        let (done, settle): (_, Resolver<()>) = Promise::with_resolver();
        *self.in_flight.borrow_mut() = Some(done);
        let inner = self.clone();
        Promise::start(async move {
            let attempt = PeerAttempt {
                inner: &inner,
                peers: &peers,
                caller: &caller,
                turn: &turn,
            };
            // The end of the turn waits for this attempt, however it ends.
            let outcome = caught(async { Ok(attempt.run(reserved, signal).await) }).await;
            inner.in_flight.take();
            settle.resolve(());
            if inner.again.replace(false) && inner.is_live(&turn) {
                inner.deliver_peer(None);
            }
            outcome
        })
    }

    fn deliver_operator(
        self: &Rc<Self>,
        source: OperatorGuidance,
        signal: Option<AbortSignal>,
    ) -> Promise<Result<LiveOutcome>> {
        let turn = self.live.borrow().clone();
        let entry = LiveAuditEntry {
            step_run_id: self.target.step_run_id.clone(),
            node_id: self.target.node_id.clone(),
            source: LiveSourceKind::Operator,
            principal_id: Some(source.principal_id.clone()),
            participant_id: None,
            turn_id: turn.as_ref().map(|turn| turn.turn_id.clone()),
            outcome: "refused",
            reason: None,
            message_ids: Vec::new(),
            redeliveries: None,
            bytes: 0,
        };
        let words = string::trim(&source.text).to_owned();
        if words.is_empty() {
            let reason = "there is nothing to send: the guidance is empty";
            return Promise::resolved(Ok(self.refuse(entry, ErrorCode::NotSupported, reason)));
        }
        if !self.target.steer {
            let reason = "the node did not opt in to steering";
            return Promise::resolved(Ok(self.refuse(entry, ErrorCode::NotSupported, reason)));
        }
        let share = match self.reserve() {
            Ok(share) => share,
            Err(bound) => return Promise::resolved(Ok(self.refuse(entry, ErrorCode::PeerLimit, &bound))),
        };
        let guidance = Guidance {
            inner: self.clone(),
            source,
            words,
            entry,
            share,
        };
        let Some(turn) = turn else {
            return Promise::resolved(Ok(guidance.hold("no turn is running", None)));
        };
        if turn.session.steering().is_none() {
            return Promise::resolved(Ok(guidance.hold("the agent's route has no native steer", None)));
        }
        Promise::start(async move { guidance.steer(&*turn.session, signal).await })
    }

    fn refuse(&self, mut entry: LiveAuditEntry, code: ErrorCode, reason: &str) -> LiveOutcome {
        entry.outcome = "refused";
        entry.reason = Some(reason.to_owned());
        self.audit(&entry);
        refused(code, reason)
    }
}

/// One try to hand the waiting steer requests to a turn.
struct PeerAttempt<'a> {
    inner: &'a Inner,
    peers: &'a StepPeerDelivery,
    caller: &'a PeerCaller,
    turn: &'a Rc<Live>,
}

/// How a claimed batch goes back.
struct Back<'a> {
    /// This module's own words, for the audit.
    reason: &'a str,
    may_have_reached: bool,
    /// UTF-8 bytes handed to the session.
    sent: usize,
    /// What the caller hears instead of `reason`.
    told: Option<String>,
}

impl<'a> Back<'a> {
    fn untouched(reason: &'a str) -> Self {
        Back {
            reason,
            may_have_reached: false,
            sent: 0,
            told: None,
        }
    }
}

impl PeerAttempt<'_> {
    async fn run(&self, reserved: Result<Rc<BudgetShare>, String>, signal: Option<AbortSignal>) -> LiveOutcome {
        let share = match reserved {
            Ok(share) => share,
            Err(bound) => {
                // Nothing claimed: the messages stay pending for the checkpoint, as inbox messages.
                if self.steer_waiting().await.unwrap_or(false) {
                    self.audit_queued(bound.clone());
                }
                return queued_peer(bound, Vec::new());
            }
        };
        let batch = match self.claim().await {
            Ok(Ok(batch)) => batch,
            Ok(Err(nothing)) => {
                self.inner.give_back(&share);
                return queued_peer(nothing, Vec::new());
            }
            Err(error) => {
                // The mailbox could not be read or claimed: nothing was handed off, so no steer was
                // taken and the share goes back. The messages stay where they were (a claim that
                // may have been written lapses back to pending), so the checkpoint delivers them.
                self.inner.give_back(&share);
                let code = failure_code(&error);
                let reason = format!("the mailbox could not be read ({code}); the checkpoint delivers it");
                self.audit_queued(reason.clone());
                return queued_peer(reason, Vec::new());
            }
        };
        let claim_id = match batch.claim_id.clone() {
            Some(id) if !id.is_empty() && !batch.messages.is_empty() => id,
            _ => {
                self.inner.give_back(&share);
                return queued_peer("no steer request is waiting", Vec::new());
            }
        };
        let back = async |back: Back<'_>| self.back(&batch, &claim_id, &share, back).await;
        // Only steer requests go into a running turn, and none this turn could not take already:
        // anything else in the batch sends the whole batch back untouched, to the checkpoint.
        if batch.messages.iter().any(|m| m.intent != PeerIntent::Steer) {
            return back(Back::untouched("the claim held messages that did not ask to steer")).await;
        }
        let tried = {
            let tried = self.inner.tried.borrow();
            batch.messages.iter().any(|m| tried.contains(&m.message_id))
        };
        if tried {
            return back(Back::untouched("this turn could not take these already")).await;
        }
        // The turn is checked again last thing before the words go: one that ended takes nothing.
        let steering = self.turn.session.steering().filter(|_| self.inner.is_live(self.turn));
        let Some(steering) = steering else {
            return back(Back::untouched("the turn ended")).await;
        };
        let now = (self.peers.now.as_ref()).map_or_else(orrery_js::date::now, |now| now());
        let block = peer_checkpoint_block(&batch.messages, now);
        let options = SteerOptions {
            signal,
            from: SteerFrom::Peer,
            hold_for_next: false,
        };
        let result = match steering.steer(&block, options).await {
            Ok(result) => result,
            Err(error) => {
                let may = prompt_may_have_reached(&error);
                return back(Back {
                    reason: &format!("the steer failed ({})", failure_code(&error)),
                    may_have_reached: may,
                    sent: if may { string::byte_len(&block) } else { 0 },
                    told: None,
                })
                .await;
            }
        };
        match result.outcome {
            SteerOutcome::Steered => {
                // The words reached the turn whatever the mailbox says now. A confirm that fails
                // leaves the claim to lapse, so the batch comes back marked as a possible repeat.
                let confirmed = self.peers.service.confirm(self.caller, &claim_id).await.is_ok();
                let uncertain = (!confirmed).then(|| "steered, but its receipt could not be recorded".to_owned());
                let done = self.entry(&batch, "steered", uncertain.clone(), string::byte_len(&block));
                self.inner.audit(&done);
                if let Some(on_steered) = &self.turn.on_steered {
                    on_steered(&done);
                }
                LiveOutcome::Steered {
                    message_ids: done.message_ids,
                    uncertain,
                }
            }
            SteerOutcome::NotSteered => {
                back(Back {
                    told: result.reason,
                    ..Back::untouched(session_said(result.outcome))
                })
                .await
            }
            // `unknown` (it may have reached the turn), or a session that held it for its next
            // prompt despite `hold_for_next: false`: back as a possible repeat.
            SteerOutcome::Unknown | SteerOutcome::NextPrompt => {
                back(Back {
                    reason: session_said(result.outcome),
                    may_have_reached: true,
                    sent: string::byte_len(&block),
                    told: result.reason,
                })
                .await
            }
        }
    }

    /// The batch, or why there is nothing to claim.
    async fn claim(&self) -> Result<Result<PeerClaimBatch, &'static str>> {
        // A cheap look first, so a change that brought no steer request claims nothing. Never the
        // gate: what the claim hands over is checked by the caller, and the service's `via: "steer"`
        // claim is what takes only steer requests.
        if !self.steer_waiting().await? {
            return Ok(Err("no steer request is waiting"));
        }
        if !self.inner.is_live(self.turn) {
            return Ok(Err("the turn ended"));
        }
        let options = PeerClaimOptions {
            via: PeerDeliveredVia::Steer,
            max_messages: Some(self.peers.max_batch_messages),
            max_bytes: Some(self.peers.max_batch_bytes),
        };
        Ok(Ok(self.peers.service.claim(self.caller, options).await?))
    }

    /// Is a steer request from another participant waiting for the caller, not tried this turn?
    async fn steer_waiting(&self) -> Result<bool> {
        let me = &self.caller.participant_id;
        let mut cursor = None;
        for _ in 0..PEEK_PAGES {
            let filter = PeerMessageFilter {
                participant_id: Some(me.clone()),
                state: Some(PeerDeliveryState::Pending),
                cursor,
                limit: Some(200),
            };
            let found = self.peers.service.messages(&self.caller.scope_id, filter).await?;
            let tried = self.inner.tried.borrow();
            let waiting = found.items.iter().any(|m| {
                m.envelope.intent == PeerIntent::Steer
                    && (m.deliveries.get(me)).is_some_and(|delivery| delivery.state == PeerDeliveryState::Pending)
                    && !tried.contains(&m.envelope.message_id)
            });
            if waiting {
                return Ok(true);
            }
            cursor = found.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(false)
    }

    async fn back(
        &self,
        batch: &PeerClaimBatch,
        claim_id: &str,
        share: &Rc<BudgetShare>,
        back: Back<'_>,
    ) -> LiveOutcome {
        let entry = self.entry(batch, "queued-for-checkpoint", Some(back.reason.to_owned()), back.sent);
        self.inner.tried.borrow_mut().extend(entry.message_ids.iter().cloned());
        if !back.may_have_reached {
            self.inner.give_back(share);
        }
        // A release that fails leaves the claim to lapse at its deadline, marked as a possible repeat.
        let options = PeerReleaseOptions {
            may_have_reached: back.may_have_reached,
            ..PeerReleaseOptions::default()
        };
        let _ = self.peers.service.release(self.caller, claim_id, options).await;
        self.inner.audit(&entry);
        queued_peer(back.told.unwrap_or_else(|| back.reason.to_owned()), entry.message_ids)
    }

    fn entry(
        &self,
        batch: &PeerClaimBatch,
        outcome: &'static str,
        reason: Option<String>,
        bytes: usize,
    ) -> LiveAuditEntry {
        LiveAuditEntry {
            outcome,
            message_ids: batch.messages.iter().map(|m| m.message_id.clone()).collect(),
            redeliveries: Some(batch.messages.iter().filter(|m| m.redelivery).count()),
            bytes,
            ..self.queued(reason)
        }
    }

    fn queued(&self, reason: Option<String>) -> LiveAuditEntry {
        LiveAuditEntry {
            step_run_id: self.inner.target.step_run_id.clone(),
            node_id: self.inner.target.node_id.clone(),
            source: LiveSourceKind::Peer,
            principal_id: None,
            participant_id: Some(self.caller.participant_id.clone()),
            turn_id: Some(self.turn.turn_id.clone()),
            outcome: "queued-for-checkpoint",
            reason,
            message_ids: Vec::new(),
            redeliveries: None,
            bytes: 0,
        }
    }

    fn audit_queued(&self, reason: String) {
        self.inner.audit(&self.queued(Some(reason)));
    }
}

/// A person's words with their share of the bounds.
struct Guidance {
    inner: Rc<Inner>,
    source: OperatorGuidance,
    words: String,
    entry: LiveAuditEntry,
    share: Rc<BudgetShare>,
}

impl Guidance {
    fn audit(&self, outcome: &'static str, reason: Option<&str>, bytes: usize) {
        self.inner.audit(&LiveAuditEntry {
            outcome,
            reason: reason.map(str::to_owned),
            bytes,
            ..self.entry.clone()
        });
    }

    /// Held for the next prompt, here or by the session: accepted, so it keeps its share (the
    /// bounds are one budget for every word a person sends this visit, whichever way it travels).
    fn hold(&self, reason: &str, told: Option<String>) -> LiveOutcome {
        self.share.held.set(true);
        self.inner.queued.borrow_mut().push(QueuedGuidance {
            text: person_guidance(&self.words),
            actor: self.source.actor.clone(),
            route: self.source.route,
        });
        self.audit("queued-for-checkpoint", Some(reason), 0);
        LiveOutcome::QueuedForCheckpoint {
            reason: told.unwrap_or_else(|| reason.to_owned()),
            message_ids: Vec::new(),
            held_here: true,
        }
    }

    async fn steer(self, session: &dyn AgentSession, signal: Option<AbortSignal>) -> Result<LiveOutcome> {
        let Some(steering) = session.steering() else {
            return Ok(self.hold("the agent's route has no native steer", None));
        };
        let options = SteerOptions {
            signal,
            ..SteerOptions::default()
        };
        let result = match steering.steer(&self.words, options).await {
            Ok(result) => result,
            Err(error) => {
                if !prompt_may_have_reached(&error) {
                    self.inner.give_back(&self.share);
                }
                if error.is(ErrorCode::RunState) {
                    let reason = "the session could not take it (RUN_STATE)";
                    return Ok(self.inner.refuse(self.entry, ErrorCode::RunState, reason));
                }
                return Err(error);
            }
        };
        let said = session_said(result.outcome);
        let steered = |uncertain| LiveOutcome::Steered {
            message_ids: Vec::new(),
            uncertain,
        };
        Ok(match result.outcome {
            SteerOutcome::Steered => {
                self.audit("steered", None, string::byte_len(&self.words));
                steered(None)
            }
            SteerOutcome::Unknown => {
                self.audit("steered", Some(said), string::byte_len(&self.words));
                steered(Some(result.reason.unwrap_or_else(|| said.to_owned())))
            }
            SteerOutcome::NextPrompt => {
                // The session holds it for its next prompt itself: accepted, so it keeps its share.
                self.share.held.set(true);
                self.audit("queued-for-checkpoint", Some(said), 0);
                queued_peer(result.reason.unwrap_or_else(|| said.to_owned()), Vec::new())
            }
            SteerOutcome::NotSteered => self.hold(said, result.reason),
        })
    }
}
