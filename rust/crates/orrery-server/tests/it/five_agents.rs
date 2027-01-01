//! The five-agent proof of peer collaboration (#1856, #377 C5; experimental flag `peer-collaboration`),
//! from packages/testing/src/five-agents.ts: five participants in one group, a question, two answers, a
//! report to all, and a seeded driver that injects faults while the conversation runs, over any
//! [`PeerService`]. The run returns evidence, which [`write_five_agent_evidence`] writes as the JSON that
//! tools/peer-evidence-report.js reads.
//!
//! - `planner-a` and `planner-b`: two visits of the same configured agent, so two distinct addresses for
//!   one agent id;
//! - `scribe`: a checkpoint-only agent (no tools), which receives at its next prompt. Its replacement case
//!   swaps in a session that reaches the inbox through the `orrery peers-mcp` shim;
//! - `ssh-worker`: an agent on an SSH host, the same mailbox reached through the tunnel;
//! - `delegate`: an agent in a run delegated to a second daemon, registered as a bridged participant.
//!
//! Faults are ordered by the seed, so a failing seed reproduces, and the generator draws exactly as the
//! TypeScript's does. Who each fault acts on is fixed where it matters, so no ordering can starve another
//! case: only `kill-sender-after-admission` closes `planner-a` and only `revoke-mid-delivery` closes
//! `ssh-worker`, which leaves `planner-b` (steer) and `scribe` (the shim) open for theirs.
//!
//! A fault that is skipped leaves the run `incomplete`, never passed. Of the TypeScript's options, the
//! restriction to some `faults` is not here, nor what `native` evidence alone records (its route).

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{LocalBoxFuture, OrreryError, Result};
use orrery_core::peers::*;
use orrery_js::json::stringify_indent;
use orrery_model::{
    PeerAction, PeerAttempt, PeerBinding, PeerBindingStep, PeerBridgedOrigin, PeerCloseReason, PeerDeliveredVia,
    PeerDelivery, PeerDeliveryMode, PeerDeliveryState, PeerIntent, PeerMessageKind, PeerParticipant, PeerPriority,
    PeerScope, PeerScopeRun, PeerUndeliverableReason,
};
use serde::Serialize;

orrery_schema::string_enum! {
    /// The five, in registration order.
    pub enum FiveAgentLabel {
        PlannerA = "planner-a",
        PlannerB = "planner-b",
        Scribe = "scribe",
        SshWorker = "ssh-worker",
        Delegate = "delegate",
    }
}

orrery_schema::string_enum! {
    /// Every fault the driver knows, in the plan's words.
    pub enum FiveAgentFault {
        ReplaySend = "replay-send",
        KillSenderAfterAdmission = "kill-sender-after-admission",
        KillRecipientAtClaim = "kill-recipient-at-claim",
        ReplaceSessionWithShim = "replace-session-with-shim",
        RevokeMidDelivery = "revoke-mid-delivery",
        Expire = "expire",
        CancelDuringDelivery = "cancel-during-delivery",
        FillMailbox = "fill-mailbox",
        Steer = "steer",
        RestartDaemon = "restart-daemon",
        DropTunnel = "drop-tunnel",
    }
}

orrery_schema::string_enum! {
    /// A required case's result: applied and every invariant it checked held, applied and one broke, or
    /// not run.
    pub enum FiveAgentFaultResult {
        Passed = "passed",
        Failed = "failed",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    /// `failed`: an invariant broke. `incomplete`: none broke, but a required case was skipped.
    pub enum FiveAgentsStatus {
        Passed = "passed",
        Failed = "failed",
        Incomplete = "incomplete",
    }
}

orrery_schema::string_enum! {
    /// What the evidence proves. `synthetic`: a driver against a `PeerService`, no agents, transport or
    /// tunnel. `durable`: the same driver against the journal service over a JSONL journal (rebuilt from
    /// the file for the restart case), with the delegate served across the delegation bridge from a
    /// second service, its tunnel dropped and restored.
    pub enum FiveAgentsLevel {
        Synthetic = "synthetic",
        Durable = "durable",
    }
}

use FiveAgentLabel::{Delegate, PlannerA, PlannerB, Scribe, SshWorker};
use PeerDeliveredVia::{Checkpoint, Steer, Tools};

pub struct FiveAgentsOptions {
    pub service: Rc<dyn PeerService>,
    /// Moves the service's clock forward: expiry, rate windows.
    pub advance: Box<dyn Fn(i64)>,
    pub seed: u32,
    /// The root run the scope belongs to.
    pub root_run_id: String,
    /// The limits the service was built with.
    pub limits: PeerLimits,
    /// Rebuild the service over the same durable journal, as a daemon restart would.
    pub restart: Option<Box<dyn Fn() -> Rc<dyn PeerService>>>,
    /// Drop the delegation tunnel to the second daemon, so the driver can prove that the drop loses and
    /// doubles nothing.
    pub drop_tunnel: Option<Box<dyn Fn() -> Rc<dyn FiveAgentsTunnel>>>,
    /// The delegate's origin: the real participant on the second daemon that it mirrors, so the bridge
    /// recognises it. `None`: a synthetic origin that no bridge serves.
    pub delegate_origin: Option<PeerBridgedOrigin>,
    /// What the run proves.
    pub level: FiveAgentsLevel,
    /// The daemon's sweeper pass over the scope, as it runs on time (expiry is written by it). Called
    /// after the driver moves the clock for expiry.
    pub sweep: Box<dyn Fn(String) -> LocalBoxFuture<'static, Result<usize>>>,
}

/// The delegation tunnel, dropped: what the `drop-tunnel` case drives once it is down.
#[async_trait(?Send)]
pub trait FiveAgentsTunnel {
    /// One bridge pass: forward what waits for mirrors on each side. Never fails for a dropped tunnel.
    async fn forward(&self);
    /// Bring the tunnel back.
    fn restore(&self);
    /// How many copies of the home message `message_id` reached the delegate's real participant.
    async fn copies(&self, message_id: &str) -> Result<usize>;
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FiveAgentFaultRecord {
    pub fault: FiveAgentFault,
    /// Every fault is part of the proof; a skipped one leaves the run incomplete.
    pub required: bool,
    pub result: FiveAgentFaultResult,
    pub applied: bool,
    /// What happened, or why it was skipped.
    pub outcome: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FiveAgentInvariant {
    pub name: String,
    pub held: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The test's size. Not a latency promise.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FiveAgentsSize {
    pub agents: usize,
    pub messages: usize,
    pub deliveries: usize,
    pub faults: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiveAgentsParticipant {
    pub label: String,
    pub generation: i64,
    pub state: String,
    pub delivery_mode: String,
    pub bridged: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FiveAgentsEvidence {
    pub kind: &'static str,
    pub version: i64,
    pub level: FiveAgentsLevel,
    pub seed: u32,
    pub scope_id: String,
    pub size: FiveAgentsSize,
    pub participants: Vec<FiveAgentsParticipant>,
    pub faults: Vec<FiveAgentFaultRecord>,
    /// How many deliveries ended in each state.
    pub states: IndexMap<PeerDeliveryState, usize>,
    pub invariants: Vec<FiveAgentInvariant>,
    pub status: FiveAgentsStatus,
    /// The required cases that were skipped, by name.
    pub missing: Vec<FiveAgentFault>,
}

/// mulberry32: small, fast and the same everywhere, which is all a fault order needs.
struct SeededRandom(u32);

impl SeededRandom {
    /// `Math.floor(random() * count)`. The draw is a 32-bit integer over 2^32, so the product is exact.
    fn below(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        let drawn = u64::from(t ^ (t >> 14)) * u64::try_from(count).unwrap();
        usize::try_from(drawn >> 32).unwrap()
    }

    fn shuffled<T: Copy>(&mut self, items: &[T]) -> Vec<T> {
        let mut out = items.to_vec();
        for i in (1..out.len()).rev() {
            let j = self.below(i + 1);
            out.swap(i, j);
        }
        out
    }
}

/// The code of a refusal; `None` for any other error.
fn code_of(error: &OrreryError) -> Option<String> {
    error.is_orrery().then(|| error.code().as_str().to_owned())
}

/// The code that `outcome` was refused with, if it was.
fn refusal<T>(outcome: Result<T>) -> Option<String> {
    outcome.err().as_ref().and_then(code_of)
}

fn thrown(error: &OrreryError) -> String {
    format!("{}: {error}", code_of(error).unwrap_or_else(|| "error".to_owned()))
}

struct Driver {
    options: FiveAgentsOptions,
    service: Rc<dyn PeerService>,
    random: SeededRandom,
    scope: PeerScopeRun,
    calls: u32,
    callers: BTreeMap<FiveAgentLabel, PeerCaller>,
    records: BTreeMap<FiveAgentLabel, PeerParticipant>,
    closed: BTreeSet<FiveAgentLabel>,
    invariants: Vec<FiveAgentInvariant>,
    faults: Vec<FiveAgentFaultRecord>,
    /// Where this fault's own invariants start: its result is theirs.
    mark: usize,
}

/// Run the conversation and the faults. A fault that is refused where it must not be, and an invariant
/// that broke, say so in the evidence. The conversation before the faults has to work.
pub async fn run_five_agents(options: FiveAgentsOptions) -> Result<FiveAgentsEvidence> {
    let mut driver = Driver {
        service: options.service.clone(),
        random: SeededRandom(options.seed),
        scope: PeerScopeRun {
            scope_id: peer_run_scope_id(&options.root_run_id),
            root_run_id: options.root_run_id.clone(),
        },
        options,
        calls: 0,
        callers: BTreeMap::new(),
        records: BTreeMap::new(),
        closed: BTreeSet::new(),
        invariants: Vec::new(),
        faults: Vec::new(),
        mark: 0,
    };
    driver.register().await?;
    driver.converse().await?;
    for fault in driver.random.shuffled(FiveAgentFault::ALL) {
        driver.mark = driver.invariants.len();
        if let Err(error) = driver.inject(fault).await {
            // A fault the driver staged must not be refused by anything it did not expect.
            let name = format!("{fault} ran without an unexpected refusal");
            driver.check_with(&name, false, thrown(&error));
            let why = code_of(&error).unwrap_or_else(|| error.to_string());
            driver.record(fault, FiveAgentFaultResult::Failed, false, format!("refused: {why}"));
        }
    }
    driver.evidence().await
}

impl Driver {
    fn check(&mut self, name: &str, held: bool) {
        self.invariants.push(FiveAgentInvariant {
            name: name.to_owned(),
            held,
            detail: None,
        });
    }

    fn check_with(&mut self, name: &str, held: bool, detail: impl Into<Option<String>>) {
        self.check(name, held);
        self.invariants.last_mut().unwrap().detail = detail.into();
    }

    /* ---------- the five ---------- */

    fn registration(&self, label: FiveAgentLabel) -> PeerRegistration {
        let node_id = match label {
            PlannerA | PlannerB => "planner",
            Scribe | SshWorker | Delegate => label.as_str(),
        };
        let origin = || PeerBridgedOrigin {
            workspace_id: "second-daemon".to_owned(),
            remote_participant_id: "ppt_0000000000000000000000DGTE".to_owned(),
        };
        let bridged = || self.options.delegate_origin.clone().unwrap_or_else(origin);
        PeerRegistration {
            scope: PeerScope::Run(self.scope.clone()),
            binding: PeerBinding::Step(PeerBindingStep::new(
                self.scope.root_run_id.clone(),
                format!("del-{label}"),
                node_id.to_owned(),
            )),
            groups: vec!["five".to_owned()],
            role: None,
            label: label.to_string(),
            owner_principal_id: "operator".to_owned(),
            attempt: PeerAttempt {
                agent_id: Some(node_id.to_owned()),
                ..PeerAttempt::new(format!("step-{label}-1"))
            },
            can: vec![PeerAction::Discover, PeerAction::Send, PeerAction::Receive],
            delivery_mode: match label {
                Scribe => PeerDeliveryMode::Checkpoint,
                PlannerA | PlannerB | SshWorker | Delegate => PeerDeliveryMode::Tools,
            },
            steer: label == PlannerB,
            inbox_turns: 1,
            bridged: (label == Delegate).then(bridged),
            limits: None,
            max_participants: None,
        }
    }

    async fn register(&mut self) -> Result<()> {
        for &label in FiveAgentLabel::ALL {
            let participant = self.service.register(self.registration(label)).await?;
            let caller = PeerCaller {
                scope_id: self.scope.scope_id.clone(),
                participant_id: participant.participant_id.clone(),
                generation: 1,
            };
            self.callers.insert(label, caller);
            self.records.insert(label, participant);
        }
        let distinct = self.id(PlannerA) != self.id(PlannerB)
            && self.records[&PlannerA].attempt.agent_id == self.records[&PlannerB].attempt.agent_id;
        self.check("two visits of one agent have distinct addresses", distinct);
        Ok(())
    }

    fn id(&self, label: FiveAgentLabel) -> String {
        self.callers[&label].participant_id.clone()
    }

    /// The key of a new tool call of `from`.
    fn key(&mut self, from: FiveAgentLabel) -> String {
        self.calls += 1;
        let from = &self.callers[&from];
        derived_peer_idempotency_key(&from.participant_id, from.generation, &format!("t{}", self.calls), None)
    }

    fn message(&mut self, from: FiveAgentLabel, to: &[FiveAgentLabel], body: &str) -> PeerSendInput {
        PeerSendInput {
            to: to.iter().map(|&label| self.id(label)).collect(),
            body: body.to_owned(),
            idempotency_key: self.key(from),
            ..PeerSendInput::default()
        }
    }

    async fn send(&mut self, from: FiveAgentLabel, to: &[FiveAgentLabel], body: &str) -> Result<PeerSendResult> {
        let input = self.message(from, to, body);
        self.service.send(&self.callers[&from], input).await
    }

    /// Take one batch waiting for `label` and confirm it reached the agent.
    async fn receive(&self, label: FiveAgentLabel, via: PeerDeliveredVia) -> Result<Vec<PeerHandedMessage>> {
        let caller = &self.callers[&label];
        let batch = self.service.claim(caller, PeerClaimOptions::via(via)).await?;
        if let Some(claim) = &batch.claim_id {
            self.service.confirm(caller, claim).await?;
        }
        Ok(batch.messages)
    }

    /// Take everything waiting for `label`, the way its own delivery mode would.
    async fn drain(&self, label: FiveAgentLabel) -> Result<()> {
        let caller = &self.callers[&label];
        let at_prompts = self.records[&label].delivery_mode == PeerDeliveryMode::Checkpoint;
        let via = if at_prompts { Checkpoint } else { Tools };
        for _ in 0..128 {
            let batch = self.service.claim(caller, PeerClaimOptions::via(via)).await?;
            let Some(claim) = &batch.claim_id else { return Ok(()) };
            self.service.confirm(caller, claim).await?;
        }
        Ok(())
    }

    /// The delivery of a message to `label`, as it stands.
    async fn delivery(&self, message_id: &str, label: FiveAgentLabel) -> Result<Option<PeerDelivery>> {
        let message = self.service.message(&self.scope.scope_id, message_id).await?;
        Ok(message.and_then(|message| message.deliveries.get(&self.id(label)).cloned()))
    }

    async fn state(&self, message_id: &str, label: FiveAgentLabel) -> Result<Option<PeerDeliveryState>> {
        Ok(self.delivery(message_id, label).await?.map(|delivery| delivery.state))
    }

    async fn page(&self, cursor: Option<String>) -> Result<PeerPage<PeerMessageRecord>> {
        let filter = PeerMessageFilter {
            limit: Some(200),
            cursor,
            ..PeerMessageFilter::default()
        };
        self.service.messages(&self.scope.scope_id, filter).await
    }

    /* ---------- the conversation ---------- */

    async fn converse(&mut self) -> Result<()> {
        let question = PeerSendInput {
            kind: Some(PeerMessageKind::Question),
            ..self.message(PlannerA, &[PlannerB, SshWorker], "Which port does the API listen on?")
        };
        let question = self.service.send(&self.callers[&PlannerA], question).await?.message_id;
        let to_b = self.receive(PlannerB, Tools).await?;
        let to_ssh = self.receive(SshWorker, Tools).await?;
        let both = holds(&to_b, &question) && holds(&to_ssh, &question);
        self.check("both asked receive the question", both);
        for (from, body) in [(PlannerB, "8080"), (SshWorker, "8080 on the host as well")] {
            let answer = PeerSendInput {
                kind: Some(PeerMessageKind::Answer),
                in_reply_to: Some(question.clone()),
                ..self.message(from, &[PlannerA], body)
            };
            self.service.send(&self.callers[&from], answer).await?;
        }
        let answers = self.receive(PlannerA, Tools).await?;
        let threaded = answers.iter().filter(|m| m.in_reply_to.as_ref() == Some(&question));
        self.check("the asker receives both answers", threaded.count() == 2);
        let ids: Vec<_> = answers.into_iter().map(|answer| answer.message_id).collect();
        self.service.acknowledge(&self.callers[&PlannerA], &ids).await?;
        let everyone = [PlannerB, Scribe, SshWorker, Delegate];
        let report = PeerSendInput {
            kind: Some(PeerMessageKind::Status),
            ..self.message(PlannerA, &everyone, "Result: the API listens on 8080 everywhere.")
        };
        let report = self.service.send(&self.callers[&PlannerA], report).await?.message_id;
        let at_prompt = self.receive(Scribe, Checkpoint).await?;
        self.check(
            "the checkpoint-only agent takes the report with its next prompt",
            holds(&at_prompt, &report),
        );
        Ok(())
    }

    /* ---------- the faults ---------- */

    fn record(&mut self, fault: FiveAgentFault, result: FiveAgentFaultResult, applied: bool, outcome: String) {
        self.faults.push(FiveAgentFaultRecord {
            fault,
            required: true,
            result,
            applied,
            outcome,
        });
    }

    fn applied(&mut self, fault: FiveAgentFault, outcome: impl Into<String>) -> Result<()> {
        let held = self.invariants[self.mark..].iter().all(|invariant| invariant.held);
        let result = match held {
            true => FiveAgentFaultResult::Passed,
            false => FiveAgentFaultResult::Failed,
        };
        self.record(fault, result, true, outcome.into());
        Ok(())
    }

    fn skipped(&mut self, fault: FiveAgentFault, why: &str) -> Result<()> {
        self.record(fault, FiveAgentFaultResult::Skipped, false, why.to_owned());
        Ok(())
    }

    fn open(&self, label: FiveAgentLabel) -> bool {
        !self.closed.contains(&label)
    }

    fn tools(&self, label: FiveAgentLabel) -> bool {
        self.records[&label].delivery_mode == PeerDeliveryMode::Tools
    }

    /// An open one of `candidates` other than `not`, picked by the seed.
    fn pick_of(&mut self, not: &[FiveAgentLabel], candidates: &[FiveAgentLabel]) -> Option<FiveAgentLabel> {
        let pool = candidates
            .iter()
            .filter(|label| self.open(**label) && !not.contains(label));
        let pool: Vec<_> = pool.copied().collect();
        (!pool.is_empty()).then(|| pool[self.random.below(pool.len())])
    }

    fn pick(&mut self, not: &[FiveAgentLabel]) -> Option<FiveAgentLabel> {
        self.pick_of(not, FiveAgentLabel::ALL)
    }

    /// An open sender of `candidates` other than `not`, picked by the seed: never the delegate, and never
    /// a checkpoint-only participant, which has no tools to send with.
    fn pick_local_sender(&mut self, not: &[FiveAgentLabel], candidates: &[FiveAgentLabel]) -> Option<FiveAgentLabel> {
        let sends = |label: &&FiveAgentLabel| self.records[*label].delivery_mode != PeerDeliveryMode::Checkpoint;
        let candidates: Vec<_> = candidates.iter().filter(sends).copied().collect();
        self.pick_of(&[not, &[Delegate]].concat(), &candidates)
    }

    /// An open sender other than `not`. When no local one is left, the delegate: its mirror sends here
    /// what the remote agent sends, as the bridge does.
    fn pick_sender(&mut self, not: &[FiveAgentLabel]) -> Option<FiveAgentLabel> {
        let local = self.pick_local_sender(not, FiveAgentLabel::ALL);
        local.or_else(|| (self.open(Delegate) && !not.contains(&Delegate)).then_some(Delegate))
    }

    async fn close(&mut self, label: FiveAgentLabel, reason: PeerCloseReason) -> Result<()> {
        let id = self.id(label);
        self.service.close(&self.scope.scope_id, &id, reason).await?;
        self.closed.insert(label);
        Ok(())
    }

    /// The step's next generation takes the participant, with tools.
    async fn replace(&mut self, label: FiveAgentLabel, session_id: Option<&str>) -> Result<i64> {
        let next = self.records[&label].generation + 1;
        let advance = PeerAdvance {
            scope_id: self.scope.scope_id.clone(),
            participant_id: self.id(label),
            attempt: PeerAttempt {
                session_id: session_id.map(str::to_owned),
                ..PeerAttempt::new(format!("step-{label}-{next}"))
            },
            delivery_mode: PeerDeliveryMode::Tools,
        };
        let next = self.service.advance_generation(advance).await?;
        let generation = next.generation;
        self.records.insert(label, next);
        self.callers.get_mut(&label).unwrap().generation = generation;
        Ok(generation)
    }

    async fn inject(&mut self, fault: FiveAgentFault) -> Result<()> {
        match fault {
            FiveAgentFault::ReplaySend => self.replay_send(fault).await,
            FiveAgentFault::KillSenderAfterAdmission => self.kill_sender(fault).await,
            FiveAgentFault::KillRecipientAtClaim => self.kill_recipient(fault).await,
            FiveAgentFault::ReplaceSessionWithShim => self.replace_session(fault).await,
            FiveAgentFault::RevokeMidDelivery => self.revoke(fault).await,
            FiveAgentFault::Expire => self.expire(fault).await,
            FiveAgentFault::CancelDuringDelivery => self.cancel(fault).await,
            FiveAgentFault::FillMailbox => self.fill_mailbox(fault).await,
            FiveAgentFault::Steer => self.steer(fault).await,
            FiveAgentFault::RestartDaemon => self.restart_daemon(fault).await,
            FiveAgentFault::DropTunnel => self.drop_tunnel(fault).await,
        }
    }

    async fn replay_send(&mut self, fault: FiveAgentFault) -> Result<()> {
        let sender = self.pick_sender(&[]);
        let to = sender.and_then(|sender| self.pick(&[sender, Delegate]));
        let (Some(sender), Some(to)) = (sender, to) else {
            return self.skipped(fault, "no open sender and recipient pair left");
        };
        // The same tool call twice, as a retried turn would: the same key, the same content.
        let input = self.message(sender, &[to], "status: still working");
        let caller = &self.callers[&sender];
        let first = self.service.send(caller, input.clone()).await?;
        let replay = self.service.send(caller, input.clone()).await?;
        let page = self.page(None).await?.items;
        let copies = page
            .iter()
            .filter(|m| m.envelope.idempotency_key == input.idempotency_key);
        let copies = copies.count();
        let other = PeerSendInput {
            body: "different words, same key".to_owned(),
            ..input
        };
        let conflict = refusal(self.service.send(caller, other).await);
        let same = replay.replayed && replay.message_id == first.message_id;
        self.check("a replayed send admits nothing new", same);
        self.check_with(
            "one message per idempotency key",
            copies == 1,
            format!("{copies} copies"),
        );
        let refused = conflict.as_deref() == Some("PEER_IDEMPOTENCY_CONFLICT");
        self.check_with("a reused key with other content is refused", refused, conflict);
        self.applied(fault, format!("replayed={}", replay.replayed))
    }

    async fn kill_sender(&mut self, fault: FiveAgentFault) -> Result<()> {
        // planner-a only: the agents later cases need (planner-b, scribe) stay open.
        let sender = self.pick_of(&[], &[PlannerA]);
        let to = sender.and_then(|sender| self.pick(&[sender, Delegate]));
        let (Some(sender), Some(to)) = (sender, to) else {
            return self.skipped(fault, "planner-a is closed, or no recipient is left");
        };
        let sent = self.send(sender, &[to], &format!("last words from {sender}")).await?;
        self.close(sender, PeerCloseReason::StepFailed).await?;
        let waits = self.state(&sent.message_id, to).await? == Some(PeerDeliveryState::Pending);
        self.check(
            "a message admitted before its sender died still waits for its recipient",
            waits,
        );
        let refused = refusal(self.send(sender, &[to], "from beyond").await);
        let closed = matches!(refused.as_deref(), Some("PEER_CLOSED" | "PEER_NOT_FOUND"));
        self.check_with("a closed sender cannot send", closed, refused);
        self.applied(fault, format!("{sender} closed after admission"))
    }

    async fn kill_recipient(&mut self, fault: FiveAgentFault) -> Result<()> {
        let recipient = self.pick(&[Scribe, Delegate]);
        let sender = recipient.and_then(|recipient| self.pick_sender(&[recipient]));
        let (Some(recipient), Some(sender)) = (recipient.filter(|label| self.tools(*label)), sender) else {
            return self.skipped(fault, "no open tools recipient with a sender left");
        };
        let sent = self.send(sender, &[recipient], "are you there?").await?;
        let dead = self.callers[&recipient].clone();
        let batch = self.service.claim(&dead, PeerClaimOptions::via(Tools)).await?;
        // The session dies holding the claim; the step's retry is the next generation.
        let generation = self.replace(recipient, None).await?;
        let stale = match &batch.claim_id {
            Some(claim) => refusal(self.service.confirm(&dead, claim).await),
            None => None,
        };
        self.check_with("the dead generation cannot confirm its claim", stale.is_some(), stale);
        let again = self.receive(recipient, Tools).await?;
        let redelivered = again.iter().find(|m| m.message_id == sent.message_id);
        let marked = redelivered.is_some_and(|m| m.redelivery);
        self.check("the new generation receives it, marked as a possible duplicate", marked);
        self.applied(fault, format!("{recipient} replaced at generation {generation}"))
    }

    async fn replace_session(&mut self, fault: FiveAgentFault) -> Result<()> {
        if !self.open(Scribe) {
            return self.skipped(fault, "the scribe is closed");
        }
        let generation = self.replace(Scribe, Some("acp-with-peers-mcp")).await?;
        let Some(sender) = self.pick_sender(&[Scribe]) else {
            return self.skipped(fault, "no open sender for the replaced scribe");
        };
        let sent = self.send(sender, &[Scribe], "the shim reaches your inbox now").await?;
        let got = self.receive(Scribe, Tools).await?;
        let reads = self.tools(Scribe) && holds(&got, &sent.message_id);
        self.check(
            "a checkpoint-only agent replaced by a shim session reads with tools",
            reads,
        );
        self.applied(fault, format!("scribe generation {generation} reads through the shim"))
    }

    async fn revoke(&mut self, fault: FiveAgentFault) -> Result<()> {
        // ssh-worker only, for the same reason as kill-sender's planner-a.
        let recipient = self.pick_of(&[], &[SshWorker]);
        let sender = recipient.and_then(|recipient| self.pick_sender(&[recipient]));
        let (Some(recipient), Some(sender)) = (recipient, sender) else {
            return self.skipped(fault, "ssh-worker is closed, or no sender is left");
        };
        let sent = self.send(sender, &[recipient], "this one will not arrive").await?;
        if self.tools(recipient) {
            let caller = &self.callers[&recipient];
            self.service.claim(caller, PeerClaimOptions::via(Tools)).await?;
        }
        self.close(recipient, PeerCloseReason::Revoked).await?;
        let delivery = self.delivery(&sent.message_id, recipient).await?;
        let revoked = delivery.as_ref().is_some_and(|delivery| {
            delivery.state == PeerDeliveryState::Undeliverable
                && delivery.undeliverable_reason == Some(PeerUndeliverableReason::Revoked)
        });
        self.check_with(
            "revoking peers.use mid-delivery makes it undeliverable, by revocation",
            revoked,
            delivery.map(|delivery| delivery.state.to_string()),
        );
        self.applied(fault, format!("{recipient} revoked"))
    }

    async fn expire(&mut self, fault: FiveAgentFault) -> Result<()> {
        let sender = self.pick_local_sender(&[Delegate], FiveAgentLabel::ALL);
        let Some(sender) = sender.filter(|_| self.open(Delegate)) else {
            return self.skipped(fault, "no open sender, or the delegate is closed");
        };
        let sent = self.send(sender, &[Delegate], "read this within the hour").await?;
        let past = self.options.limits.ttl_ms + 1_000;
        (self.options.advance)(past);
        (self.options.sweep)(self.scope.scope_id.clone()).await?;
        let expired = self.state(&sent.message_id, Delegate).await? == Some(PeerDeliveryState::Expired);
        self.check("an unread message expires at its time to live", expired);
        self.applied(fault, format!("advanced {past} ms"))
    }

    async fn cancel(&mut self, fault: FiveAgentFault) -> Result<()> {
        // The first recipient takes it with tools before the cancel, so it is picked from those.
        let with_tools: Vec<_> = FiveAgentLabel::ALL
            .iter()
            .copied()
            .filter(|label| self.tools(*label))
            .collect();
        let first = self.pick_of(&[Delegate], &with_tools);
        let sender = first.and_then(|first| self.pick_sender(&[first]));
        let second = first
            .zip(sender)
            .and_then(|(first, sender)| self.pick(&[sender, first]));
        let (Some(sender), Some(first), Some(second)) = (sender, first, second) else {
            return self.skipped(fault, "not enough open participants");
        };
        let sent = self.send(sender, &[first, second], "never mind").await?.message_id;
        self.receive(first, Tools).await?;
        let operator = || PeerCancelActor::Operator {
            principal_id: "operator".to_owned(),
        };
        self.service.cancel(&self.scope.scope_id, &sent, operator()).await?;
        let had = self.state(&sent, first).await? == Some(PeerDeliveryState::Received);
        let gone = self.state(&sent, second).await? == Some(PeerDeliveryState::Cancelled);
        self.check(
            "cancel during delivery leaves the received one received and cancels the rest",
            had && gone,
        );
        let again = refusal(self.service.cancel(&self.scope.scope_id, &sent, operator()).await);
        let refused = again.as_deref() == Some("PEER_STATE");
        self.check_with(
            "cancelling what is past receipt is refused with PEER_STATE",
            refused,
            again,
        );
        self.applied(fault, format!("{first} had it; {second} cancelled"))
    }

    async fn fill_mailbox(&mut self, fault: FiveAgentFault) -> Result<()> {
        let recipient = self.pick(&[PlannerA, PlannerB, Delegate]);
        let sender = recipient.and_then(|recipient| self.pick_sender(&[recipient]));
        let (Some(recipient), Some(sender)) = (recipient, sender) else {
            return self.skipped(fault, "no open pair left");
        };
        let limits = self.options.limits;
        let mut sent = 0;
        let mut refused = None;
        for i in 0..=limits.mailbox_depth + 1 {
            if i > 0 && i % (limits.sends_per_minute - 1).max(1) == 0 {
                (self.options.advance)(61_000);
            }
            match self.send(sender, &[recipient], &format!("filler {i}")).await {
                Ok(_) => sent += 1,
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            }
        }
        let code = refused.as_ref().and_then(code_of);
        let details = refused.as_ref().and_then(OrreryError::details);
        let limit = details.and_then(|details| details.get("limit")?.as_str());
        let limit = limit.map(str::to_owned);
        self.check_with(
            "a full mailbox refuses with the limit named",
            code.as_deref() == Some("PEER_LIMIT") && limit.as_deref() == Some("mailboxDepth"),
            format!("{} {}", or_undefined(code), or_undefined(limit.clone())),
        );
        // Empty it again, and let the sender's rate window pass, so the faults after this one run.
        self.drain(recipient).await?;
        (self.options.advance)(61_000);
        let limit = limit.unwrap_or_else(|| "no".to_owned());
        self.applied(fault, format!("{sent} sent before {limit} limit"))
    }

    async fn steer(&mut self, fault: FiveAgentFault) -> Result<()> {
        let sender = self.pick_sender(&[PlannerB]);
        let Some(sender) = sender.filter(|_| self.open(PlannerB)) else {
            return self.skipped(fault, "planner-b, which accepts steering, is closed");
        };
        let input = PeerSendInput {
            intent: Some(PeerIntent::Steer),
            priority: Some(PeerPriority::High),
            ..self.message(sender, &[PlannerB], "stop and use port 9090")
        };
        let sent = self.service.send(&self.callers[&sender], input).await?.message_id;
        let got = self.receive(PlannerB, Steer).await?;
        let delivery = self.delivery(&sent, PlannerB).await?;
        let steered = (got.iter()).any(|m| m.message_id == sent && m.intent == PeerIntent::Steer)
            && delivery.is_some_and(|delivery| delivery.received_via == Some(Steer));
        self.check(
            "a steer message to an opted-in node is received into the running turn",
            steered,
        );
        self.applied(fault, format!("steer from {sender}"))
    }

    async fn restart_daemon(&mut self, fault: FiveAgentFault) -> Result<()> {
        if self.options.restart.is_none() {
            let why = "this service is not durable: pass `restart` over a journal (A4) to kill the daemon";
            return self.skipped(fault, why);
        }
        let before = self.page(None).await?.items.len();
        self.service = self.options.restart.as_ref().unwrap()();
        let after = self.page(None).await?.items.len();
        self.check_with(
            "a restart keeps every admitted message",
            before == after,
            format!("{before} then {after}"),
        );
        self.applied(fault, "the service was rebuilt over its journal")
    }

    async fn drop_tunnel(&mut self, fault: FiveAgentFault) -> Result<()> {
        if self.options.drop_tunnel.is_none() {
            return self.skipped(fault, "needs the delegation bridge (B6)");
        }
        let sender = match self.open(Delegate) {
            true => self.pick_local_sender(&[Delegate], &[PlannerB, Scribe, PlannerA]),
            false => None,
        };
        let sent = match sender {
            Some(sender) => {
                let sent = self.send(sender, &[Delegate], "Across the bridge: the API is on 8080.");
                Some((sender, sent.await?.message_id))
            }
            None => None,
        };
        let tunnel = self.options.drop_tunnel.as_ref().unwrap()();
        let Some((sender, sent)) = sent else {
            return self.applied(fault, "the tunnel to the second daemon was dropped");
        };
        tunnel.forward().await;
        let down = self.state(&sent, Delegate).await?;
        let held = down == Some(PeerDeliveryState::Pending) && tunnel.copies(&sent).await? == 0;
        self.check_with(
            "a dropped tunnel holds a delivery to the delegate pending, and nothing crosses",
            held,
            or_undefined(down),
        );
        tunnel.restore();
        tunnel.forward().await;
        tunnel.forward().await;
        let up = self.state(&sent, Delegate).await?;
        let copies = tunnel.copies(&sent).await?;
        let arrived = matches!(up, Some(PeerDeliveryState::Received | PeerDeliveryState::Acknowledged));
        self.check_with(
            "once the tunnel is back the message crosses exactly once",
            arrived && copies == 1,
            format!("{}, {copies} copies", or_undefined(up)),
        );
        self.applied(
            fault,
            format!("dropped and restored; {sender} to delegate crossed {copies} time(s)"),
        )
    }

    /* ---------- drain, then what the run left ---------- */

    async fn evidence(mut self) -> Result<FiveAgentsEvidence> {
        for &label in FiveAgentLabel::ALL {
            if self.open(label)
                && let Err(error) = self.drain(label).await
            {
                // A service that lost a participant (a restart that kept nothing) cannot be drained.
                let name = format!("{label} can be drained after the faults");
                self.check_with(&name, false, thrown(&error));
            }
        }
        let mut messages = 0;
        let mut deliveries = 0;
        let mut states = IndexMap::<PeerDeliveryState, usize>::new();
        let mut cursor = None;
        loop {
            let page = self.page(cursor).await?;
            messages += page.items.len();
            for delivery in page.items.iter().flat_map(|message| message.deliveries.values()) {
                deliveries += 1;
                *states.entry(delivery.state).or_default() += 1;
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        let live = [PeerDeliveryState::Pending, PeerDeliveryState::Claimed];
        let unsettled: usize = live.iter().filter_map(|state| states.get(state)).sum();
        self.check_with(
            "after the drain nothing is left pending or claimed",
            unsettled == 0,
            format!("{unsettled} unsettled"),
        );
        let snapshots = self.service.participants(&self.scope.scope_id).await?;
        let count = snapshots.len();
        self.check_with("five participants, one scope", count == 5, count.to_string());

        let broken = self.invariants.iter().any(|invariant| !invariant.held)
            || (self.faults.iter()).any(|fault| fault.result == FiveAgentFaultResult::Failed);
        let skipped = (self.faults.iter()).filter(|fault| fault.result == FiveAgentFaultResult::Skipped);
        let missing: Vec<_> = skipped.map(|fault| fault.fault).collect();
        let participants = FiveAgentLabel::ALL.iter().map(|&label| {
            let id = self.id(label);
            let snapshot = snapshots.iter().find(|one| one.participant.participant_id == id);
            snapshot.map_or_else(
                || FiveAgentsParticipant {
                    label: label.to_string(),
                    generation: 0,
                    state: "missing".to_owned(),
                    delivery_mode: "unknown".to_owned(),
                    bridged: false,
                },
                |snapshot| FiveAgentsParticipant {
                    label: label.to_string(),
                    generation: snapshot.participant.generation,
                    state: snapshot.participant.state.to_string(),
                    delivery_mode: snapshot.participant.delivery_mode.to_string(),
                    bridged: snapshot.participant.bridged.is_some(),
                },
            )
        });
        Ok(FiveAgentsEvidence {
            kind: "orrery.peer-five-agents.evidence",
            version: 2,
            level: self.options.level,
            seed: self.options.seed,
            scope_id: self.scope.scope_id.clone(),
            size: FiveAgentsSize {
                agents: 5,
                messages,
                deliveries,
                faults: self.faults.iter().filter(|fault| fault.applied).count(),
            },
            participants: participants.collect(),
            states,
            status: match (broken, missing.is_empty()) {
                (true, _) => FiveAgentsStatus::Failed,
                (false, false) => FiveAgentsStatus::Incomplete,
                (false, true) => FiveAgentsStatus::Passed,
            },
            missing,
            faults: self.faults,
            invariants: self.invariants,
        })
    }
}

fn holds(messages: &[PeerHandedMessage], message_id: &str) -> bool {
    messages.iter().any(|message| message.message_id == message_id)
}

/// As a template string writes a value that is not there.
fn or_undefined(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "undefined".to_owned(), |value| value.to_string())
}

/// Write evidence as the JSON file the report reads (version 2: runs carry `level`, `status` and
/// per-case results).
pub fn write_five_agent_evidence(path: &std::path::Path, runs: &[FiveAgentsEvidence]) {
    #[derive(Serialize)]
    struct ReportInput<'a> {
        kind: &'static str,
        version: i64,
        note: String,
        runs: &'a [FiveAgentsEvidence],
    }
    let durable = !runs.is_empty() && runs.iter().all(|run| run.level == FiveAgentsLevel::Durable);
    let proof = match durable {
        true => "Durable proof against a journal-backed PeerService and the delegation bridge",
        false => "Synthetic proof against a PeerService",
    };
    let document = ReportInput {
        kind: "orrery.peer-five-agents.report-input",
        version: 2,
        note: format!(
            "{proof}, not a native five-agent qualification. Test size only; these figures make no latency promise."
        ),
        runs,
    };
    std::fs::write(path, format!("{}\n", stringify_indent(&document, 2))).unwrap();
}
