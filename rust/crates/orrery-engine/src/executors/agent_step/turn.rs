//! One agent step's conversation: its prompt, the turns that follow it, and what they leave.

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::revision::delivery::{RevisionHandoff, RevisionSlot};
use orrery_admission::revision::seam::RevisionInput;
use orrery_base::{
    AbortSignal, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Promise, Result, Subscription, caught,
    describe_error, json,
};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, FileEditPhase, PromptOptions, TurnContext, TurnDeliverable, TurnResult};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::memory::MemoryBrief;
use orrery_core::template::{BlockItem as _, compose_agent_prompt, render_deliverables_block};
use orrery_core::util::hash::sha256;
use orrery_hooks::lifecycle::completion_gates::{StepCompletingArtifact, StepCompletingInput, StepCompletingOutcome};
use orrery_hooks::lifecycle::gate_outcomes::PromptHookBlock;
use orrery_js::{json as js, string};
use orrery_model::artifact::{StepAnswer, check_step_output};
use orrery_model::{
    AgentFileObserved, AgentFileObservedPhase, AgentPeerDeliveredMode, AgentTurnCompleted, AgentTurnStarted,
    AgentTurnStartedHookContext, AgentTurnStartedMemory, AgentTurnStartedMemoryEntries, Artifact, ArtifactSpec,
    CompletionPolicyMode, FileCheckpoint, StepOutput, StepWaiting,
};
use orrery_peers::checkpoint::{
    CheckpointClaim, CheckpointSettled, StepPeerDelivery, claim_checkpoint, inbox_turn_prompt, peer_block_placeholder,
    send_with_checkpoint,
};
use orrery_run::binary_artifact::binary_deliverable_type;
use orrery_run::live_delivery::QueuedGuidance;
use orrery_run::step::{RecordArtifact, ResolvedArtifact, StepContext, StepError, StepSession, StepSessionOptions};
use orrery_sys::crypto::{random_bytes, random_uuid};

use super::deliverables::{ArtifactWatcher, PlannedDeliverable, collect, plan_deliverables, watch_for_artifacts};
use super::live::{LiveTurn, open_live_turn, record_peer_delivery, send_guided};
use super::recorder::UpdateRecorder;
use super::{AgentTurnOutcome, AgentTurnSpec, first_attempt_of};
use crate::executors::seams::{PromptGated, StepSeams};
use crate::executors::usage_hold::hold_for_usage;

/// A prompt or a result that must not be shown is recorded as this.
const REDACTED: &str = "[REDACTED]";

/// How much of a prompt the log shows, in UTF-16 units.
const PREVIEW_CHARS: isize = 400;

pub(super) fn cancelled() -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, "cancelled")
}

pub(super) fn check(signal: &AbortSignal) -> Result<()> {
    if signal.aborted() { Err(cancelled()) } else { Ok(()) }
}

pub(super) fn preview(text: &str) -> String {
    string::slice(text, 0, Some(PREVIEW_CHARS))
}

/// The step fails because what the agent said could not be recorded (#268).
pub(super) fn append_failed(ctx: &dyn StepContext, session: &dyn AgentSession, failure: &OrreryError) -> StepError {
    let (step_id, node_id) = (ctx.step_id(), ctx.node_id());
    let cause = describe_error(failure);
    let message = &cause.message;
    StepError::new(
        ErrorCode::StoreWrite,
        format!("could not record agent output for step {step_id} ({node_id}): {message}"),
        json!({ "stepRunId": step_id, "nodeId": node_id, "sessionId": session.id(), "cause": cause }),
    )
}

/// A peer part of a prompt: what is sent, and what a `prompt.pre` gate sees in its place.
struct PeerPromptPart {
    send: String,
    view: String,
}

impl PeerPromptPart {
    /// A claimed checkpoint block (#376): the block, and a count in its place for a gate.
    fn of(claim: &CheckpointClaim) -> Self {
        PeerPromptPart {
            send: claim.block.clone(),
            view: peer_block_placeholder(claim),
        }
    }
}

enum TurnPrompt {
    Blocked(StepError),
    Send {
        text: String,
        hook_context: Vec<PromptHookBlock>,
    },
}

/// The text one turn sends (#1940, #376, #1854): `head` (an operator's queued guidance, then the
/// prompt, when there is one), then the peer part, joined by blank lines, then any context the
/// `prompt.pre` gate added. The gate is asked once, on exactly that composition, except that the
/// peer part is its `view`: a count of the messages, never their text, so no hook payload carries
/// a peer message body. Unset, nothing is asked and nothing is added. The gate only appends: a
/// prompt it gave back that does not start with what it was asked about is refused (fails closed).
async fn gate_turn_prompt(
    seams: &StepSeams,
    follow_up: i64,
    head: &[&str],
    peer: Option<&PeerPromptPart>,
) -> Result<TurnPrompt> {
    let joined = |part: Option<&str>| head.iter().copied().chain(part).collect::<Vec<_>>().join("\n\n");
    let mut text = joined(peer.map(|peer| peer.send.as_str()));
    let Some(gate) = &seams.prompt_gate else {
        return Ok(TurnPrompt::Send {
            text,
            hook_context: Vec::new(),
        });
    };
    let view = joined(peer.map(|peer| peer.view.as_str()));
    let gated = match gate.ask(follow_up, &view).await? {
        PromptGated::Blocked(error) => return Ok(TurnPrompt::Blocked(error)),
        PromptGated::Send(gated) => gated,
    };
    let Some(added) = gated.prompt.strip_prefix(&view) else {
        let message = "the prompt.pre gate changed the prompt instead of appending to it";
        let error = OrreryError::new(ErrorCode::Internal, message);
        return Err(error.with_details(json!({ "followUp": follow_up })));
    };
    text.push_str(added);
    Ok(TurnPrompt::Send {
        text,
        hook_context: gated.blocks,
    })
}

fn hook_context(blocks: Vec<PromptHookBlock>) -> Option<Vec<AgentTurnStartedHookContext>> {
    let context = |block: PromptHookBlock| AgentTurnStartedHookContext {
        gate: block.gate,
        bytes: i64::try_from(block.bytes).unwrap_or(i64::MAX),
    };
    (!blocks.is_empty()).then(|| blocks.into_iter().map(context).collect())
}

/// The step's task and prompt, with the project memory brief in its place (#1396).
struct PromptText<'a> {
    ctx: &'a dyn StepContext,
    body: String,
    extra: JsObject,
    deliverables: &'a [PlannedDeliverable],
    brief: Option<MemoryBrief>,
    /// Stands for the brief in a template.
    mark: String,
}

impl PromptText<'_> {
    async fn rendered(&self, revision: Option<&RevisionSlot>) -> Result<String> {
        let mut extra = self.extra.clone();
        if let Some(slot) = revision {
            let slot = json!({
                "revisionId": slot.revision_id,
                "payload": slot.payload,
                "provenance": slot.provenance,
            });
            extra.insert("revision".into(), JsValue::from(&slot));
        }
        let text = self.ctx.render(&self.body, Some(extra)).await?;
        Ok(string::trim(&text).to_owned())
    }

    /// The first mark becomes the brief and any other copy of it is dropped. `None`: no mark.
    fn placed(&self, raw: &str) -> Option<String> {
        let brief = self.brief.as_ref()?;
        let (before, after) = raw.split_once(&self.mark)?;
        Some([before, &brief.text, &after.replace(&self.mark, "")].concat())
    }

    async fn task(&self) -> Result<String> {
        let raw = self.rendered(None).await?;
        Ok(self.placed(&raw).unwrap_or(raw))
    }

    async fn prompt(&self, revision: Option<&RevisionSlot>) -> Result<String> {
        let raw = self.rendered(revision).await?;
        let task = match (self.placed(&raw), &self.brief) {
            (Some(task), _) => task,
            (None, Some(brief)) => format!("{raw}\n\n{}", brief.text),
            (None, None) => raw,
        };
        Ok(compose_agent_prompt(&task, self.deliverables))
    }
}

/// Run one agent step (prompt -> artifacts) inside an existing [`StepContext`]. Shared by agent and
/// decision nodes.
pub async fn run_agent_turn(ctx: &Rc<dyn StepContext>, spec: &AgentTurnSpec) -> Result<AgentTurnOutcome> {
    let seams = StepSeams::of(&**ctx);
    // A run at its turn limit asks before the step claims or renders anything (#2443).
    if let Some(turns) = &seams.turn_limit {
        turns.hold().await?;
    }
    // A workflow's usage hold comes first (#1179): a held step has claimed and rendered nothing.
    if let Some(error) = hold_for_usage(&**ctx, &spec.agent).await? {
        return Ok(AgentTurnOutcome::refused(error));
    }
    // resolved[i] belongs to spec.inputs[i] (`None` when an optional ref did not resolve),
    // so a missing optional input never shifts an `as` alias onto the next artifact.
    let resolved = ctx.resolve_inputs(&spec.inputs).await?;
    let mut inputs: Vec<ResolvedArtifact> = Vec::new();
    let mut views = JsObject::new();
    for (reference, artifact) in spec.inputs.iter().zip(resolved) {
        let Some(artifact) = artifact else { continue };
        let name = reference.r#as.as_deref().unwrap_or(&artifact.artifact.name);
        views.insert(name.into(), JsValue::from(&artifact.to_json()?));
        inputs.push(artifact);
    }
    let pack = {
        let state = ctx.run().state.borrow();
        state.run.overrides.as_ref().and_then(|set| set.template_pack.clone())
    };
    let vars = {
        let state = ctx.run().state.borrow();
        let own = state.run.vars.iter();
        let set = own.map(|(name, value)| (Rc::from(name.as_str()), JsValue::from(value)));
        let mut vars: JsObject = set.collect();
        vars.extend(spec.vars.clone());
        vars
    };
    let mut extra = JsObject::from_iter([
        ("inputs".into(), JsValue::Object(Rc::new(views))),
        ("vars".into(), JsValue::Object(Rc::new(vars))),
    ]);
    // A fork's deliverables are planned and read in its own checkout (#1140).
    let workspace = spec.fork.as_ref().map_or(ctx.workspace(), |fork| &fork.workspace);
    let cwd = workspace.cwd.clone();
    let deliverables = plan_deliverables(&**ctx, &cwd, &spec.agent, &spec.produces, &extra).await?;
    // The run's template pack (#191), when it chose one: `<pack>/<id>` wins over `<id>`.
    let body = match spec.template.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => ctx.templates().get_in_pack(id, pack.as_deref())?.body.clone(),
        None => spec.prompt.clone().unwrap_or_default(),
    };
    // Project memory (#1396): composed once for the step. A delegated worker (`orrery-daemon`) is
    // told nothing: delegation is #1410's. The brief never passes through the template engine: a
    // template that places `{{ memory }}` places a one-off mark, and the brief replaces the first
    // mark after rendering (any other copy of it is dropped), so a filter or a repeat cannot
    // transform or duplicate it. A template that places none gets it after its task. Never part
    // of the context conditions, routing or inputs read. Without the flag `memory` is not set.
    let agent = ctx.agents().resolve(&spec.agent)?.agent;
    let delegated = agent.r#type == "orrery-daemon";
    let brief = match &seams.memory_brief {
        Some(compose) if !delegated => compose().await,
        _ => None,
    };
    let mark = format!("[[orrery-memory-{}]]", hex(&random_bytes::<12>()));
    extra.insert(
        "deliverables".into(),
        JsValue::array(deliverables.iter().map(|item| item.view())),
    );
    if seams.memory_brief.is_some() {
        let placed = if brief.is_some() { mark.as_str() } else { "" };
        extra.insert("memory".into(), JsValue::string(placed));
    }
    let text = PromptText {
        ctx: &**ctx,
        body,
        extra,
        deliverables: &deliverables,
        brief,
        mark,
    };
    let handoff = match &seams.revision_input {
        Some(revision) => {
            let text = &text;
            let render = move |slot: RevisionSlot| -> LocalBoxFuture<'_, Result<String>> {
                Box::pin(async move { text.prompt(Some(&slot)).await })
            };
            Some(revision.claim(Box::new(render)).await?)
        }
        None => None,
    };
    let prompt = match &handoff {
        Some(handoff) => handoff.prompt.clone(),
        None => text.prompt(None).await?,
    };

    ctx.emit(StepWaiting::new(ctx.step_id().to_owned(), "agent-turn".to_owned()).into())
        .await?;
    let options = StepSessionOptions {
        fork: spec.fork.clone(),
        subagents: (!spec.subagents.is_empty()).then(|| spec.subagents.clone()),
        ..StepSessionOptions::default()
    };
    let StepSession { session, release } = ctx.open_session(&spec.agent, options).await?;
    let recorder = UpdateRecorder::new(ctx.clone(), session.id(), session.agent_id());
    let updates = {
        let recorder = recorder.clone();
        session.on_update(Box::new(move |event| recorder.handle(event)))
    };
    let observed = observe_files(ctx, &session);
    // The session closes even after a bug, or its agent and its place would be kept for good.
    let conversation = Conversation {
        ctx,
        spec,
        seams: &seams,
        session: &session,
        recorder: &recorder,
        timeout_ms: spec.completion.timeout_ms.unwrap_or(agent.turn_timeout_ms),
        agent_id: &agent.id,
        inputs: &inputs,
        deliverables: &deliverables,
        text: &text,
        handoff: handoff.as_ref(),
        // The step's peer participant for checkpoint delivery (#376). Not for a delegated step: its
        // session sends the step's task to the other daemon, never the prompt a block is appended to.
        peers: seams.peers.as_ref().filter(|_| !delegated),
        prompt,
        hook_retry: false,
        inbox_turns: 0,
        last_turn: None,
    };
    let outcome = caught(conversation.run()).await;
    drop((updates, observed));
    release().await?;
    outcome
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What each file Claude's edit tools change held before and after (#1139), recorded before
/// the edit runs and before Claude sees its result: what a file restore checks against.
fn observe_files(ctx: &Rc<dyn StepContext>, session: &Rc<dyn AgentSession>) -> Option<Subscription> {
    let checkpoints = session.file_checkpoints()?;
    let (ctx, session_id) = (ctx.clone(), session.id().to_owned());
    Some(checkpoints.observe(Rc::new(move |observed| {
        let event = AgentFileObserved {
            step_run_id: ctx.step_id().to_owned(),
            session_id: session_id.clone(),
            tool_call_id: observed.tool_use_id,
            phase: match observed.phase {
                FileEditPhase::Before => AgentFileObservedPhase::Before,
                FileEditPhase::After => AgentFileObservedPhase::After,
            },
            path: observed.path,
            digest: observed.digest,
        };
        let ctx = ctx.clone();
        Promise::spawn(async move {
            // The edit goes on whether or not this could be written: the file is then unrecorded, which
            // a restore reads as unknown.
            if let Err(error) = ctx.emit(event.into()).await {
                let fields = json!({ "error": error.name().unwrap_or("unknown") });
                ctx.logger().warn("a file edit observer failed", fields);
            }
        })
    })))
}

/// What a turn ended with.
struct TurnEnd {
    stop_reason: StopReason,
    timed_out: bool,
    final_answer: Option<String>,
}

/// One session's turns for one step.
struct Conversation<'a> {
    ctx: &'a Rc<dyn StepContext>,
    spec: &'a AgentTurnSpec,
    seams: &'a StepSeams,
    session: &'a Rc<dyn AgentSession>,
    recorder: &'a UpdateRecorder,
    timeout_ms: i64,
    agent_id: &'a str,
    inputs: &'a [ResolvedArtifact],
    deliverables: &'a [PlannedDeliverable],
    text: &'a PromptText<'a>,
    handoff: Option<&'a RevisionHandoff>,
    peers: Option<&'a StepPeerDelivery>,
    /// What the next turn sends.
    prompt: String,
    /// Whether `prompt` is a `step.completing` gate's retry (#1941): its text is the gate's, so it
    /// is never previewed in the turn's record.
    hook_retry: bool,
    /// Inbox turns this attempt has taken (#376), across its follow-ups.
    inbox_turns: i64,
    /// The last main turn's context, which an inbox turn carries too (#376).
    last_turn: Option<Rc<TurnContext>>,
}

impl Conversation<'_> {
    async fn run(mut self) -> Result<AgentTurnOutcome> {
        let (ctx, spec) = (self.ctx, self.spec);
        let node_id = ctx.node_id();
        // A typed result needs a session that can ask the agent for one (#1172): refused before any
        // turn.
        if spec.output.is_some() && !self.session.structured_output() {
            let agent_id = self.agent_id;
            return Ok(AgentTurnOutcome::failed(StepError::new(
                ErrorCode::NotSupported,
                format!(
                    "step {node_id} asks for a typed result (output), but agent {agent_id}'s session cannot ask for \
                     one; only the claude-agent-sdk and codex-app-server drivers can"
                ),
                json!({ "nodeId": node_id, "agentId": agent_id }),
            )));
        }
        let max_follow_ups = spec.completion.max_follow_ups;
        for follow_up in 0..=max_follow_ups {
            check(ctx.signal())?;
            let mut end = match self.main_turn(follow_up).await? {
                Ok(end) => end,
                Err(blocked) => return Ok(AgentTurnOutcome::refused(blocked)),
            };
            // The streamed appends run off an ACP callback, so a store that refused one says so
            // here (#268). The turn's own output is part of the run's record: if it did not land,
            // the step failed, retryably.
            if let Some(failure) = self.recorder.drain().await {
                let error = append_failed(&**ctx, &**self.session, &failure);
                return Ok(AgentTurnOutcome::failed(error));
            }
            check(ctx.signal())?;
            if let Some(blocked) = self.take_inbox_turns(follow_up, &mut end).await? {
                return Ok(AgentTurnOutcome::refused(blocked));
            }
            let stop_reason = end.stop_reason.as_str();

            // A turn cut off at its time limit did not finish its work (#2671), and its answer is no typed
            // result. Any other step with required deliverables is judged by them, below: all there and
            // valid, it completes; else it gets its follow-ups, then fails ARTIFACT_MISSING.
            let judged = spec.output.is_none() && self.deliverables.iter().any(|item| item.deliverable.required);
            if end.timed_out && !judged {
                let timeout_ms = self.timeout_ms;
                return Ok(AgentTurnOutcome::failed(StepError::new(
                    ErrorCode::StepTimeout,
                    format!(
                        "step {node_id}: the agent's turn went over its time limit of {timeout_ms} ms and was stopped \
                         before it finished"
                    ),
                    json!({ "nodeId": node_id, "stopReason": stop_reason, "timeoutMs": timeout_ms }),
                )));
            }

            // Only a turn that ended normally hands in a typed result (#1137). Any other stop fails
            // the step before anything is collected or asked again, whatever answer came with it; a
            // refusal is the model's answer about the content, so the step is not tried again either.
            if spec.output.is_some() && end.stop_reason != StopReason::EndTurn {
                let error = self.unusable_answer(
                    format!(
                        "step {node_id}: the agent's turn ended with {stop_reason}, so its answer is not taken as the \
                         step's typed result"
                    ),
                    stop_reason,
                );
                return Ok(AgentTurnOutcome::Failed {
                    error,
                    retryable: end.stop_reason != StopReason::Refusal,
                });
            }

            let collected = collect(&**ctx, self.deliverables, self.inputs, &**self.session).await?;
            let (mut artifacts, problems) = (collected.artifacts, collected.problems);
            if problems.is_empty() {
                if let Some(output) = &spec.output {
                    match self
                        .typed_result(output, end.final_answer.as_deref(), stop_reason)
                        .await?
                    {
                        Ok(recorded) => artifacts.push(recorded),
                        Err(error) => return Ok(AgentTurnOutcome::failed(error)),
                    }
                }
                if let Some(settled) = self.completing(follow_up, artifacts, stop_reason).await? {
                    return Ok(settled);
                }
                continue;
            }
            if follow_up == max_follow_ups {
                return Ok(AgentTurnOutcome::failed(StepError::new(
                    ErrorCode::ArtifactMissing,
                    format!("agent did not deliver required artifacts: {}", problems.join("; ")),
                    json!({ "problems": problems, "stopReason": stop_reason }),
                )));
            }
            self.hook_retry = false;
            let listed: Vec<String> = problems.iter().map(|problem| format!("- {problem}")).collect();
            self.prompt = format!(
                "Your previous turn ended ({stop_reason}) but the following deliverables are missing or invalid:\n\n{}\
                 \n\nPlease fix them now. Do not start unrelated work.\n\n{}",
                listed.join("\n"),
                render_deliverables_block(self.deliverables),
            );
        }
        Err(OrreryError::new(ErrorCode::Internal, "unreachable"))
    }

    /// The revision this turn delivers: only the first turn has one.
    fn revision(&self, follow_up: i64) -> Option<(&dyn RevisionInput, &RevisionHandoff)> {
        let handoff = self.handoff.filter(|_| follow_up == 0)?;
        Some((&**self.seams.revision_input.as_ref()?, handoff))
    }

    fn take_guidance(&self) -> Vec<QueuedGuidance> {
        self.seams
            .live
            .as_ref()
            .map_or_else(Vec::new, |live| live.take_queued())
    }

    /// Gives back what a prompt took and never sent: the claim untouched (not sent), and a person's
    /// guidance, so the step's let-go logs it dropped instead of it vanishing (#1888).
    async fn give_back(&self, claim: Option<&CheckpointClaim>, guidance: &[QueuedGuidance]) {
        if let Some(claim) = claim {
            let _ = claim.release(false).await;
        }
        if let Some(live) = &self.seams.live {
            live.requeue(guidance.to_vec());
        }
    }

    /// The step's own prompt or a follow-up. `Ok(Err(…))`: a gate refused it.
    async fn main_turn(&mut self, follow_up: i64) -> Result<Result<TurnEnd, StepError>> {
        // Peer messages waiting for this participant go with the prompt (#376), claimed first and
        // confirmed once that prompt's turn completed. Never into a running turn. An operator's
        // guidance no turn could take goes first (#1854). Both are taken before the `prompt.pre`
        // gate is asked, so the gate is asked about the prompt as composed (`gate_turn_prompt`).
        let claim = match self.peers {
            Some(peers) => claim_checkpoint(peers).await?,
            None => None,
        };
        let guidance = self.take_guidance();
        // Whether this turn's prompt went to the session: until it did, a failure gives the claim
        // back untouched (`release(false)`: not sent); from then on `send_with_checkpoint` settles
        // it.
        let handed_over = Cell::new(false);
        let turn = self.guided_turn(follow_up, claim.as_ref(), &guidance, &handed_over);
        let ended = turn.await;
        let unsent = !handed_over.get() && !matches!(ended, Ok(Ok(_)));
        if unsent {
            self.give_back(claim.as_ref(), &guidance).await;
        }
        ended.map(|ended| {
            ended.map(|(end, context)| {
                self.last_turn = Some(context);
                end
            })
        })
    }

    async fn guided_turn(
        &self,
        follow_up: i64,
        claim: Option<&CheckpointClaim>,
        guidance: &[QueuedGuidance],
        handed_over: &Cell<bool>,
    ) -> Result<Result<(TurnEnd, Rc<TurnContext>), StepError>> {
        let (ctx, session) = (self.ctx, self.session);
        // The `prompt.pre` gate (#1940): a block fails the step, not retried, and sends nothing;
        // added context is appended in labelled blocks to what this turn sends, never written back
        // into `prompt`.
        let mut head: Vec<&str> = guidance.iter().map(|item| item.text.as_str()).collect();
        head.push(&self.prompt);
        let peer = claim.map(PeerPromptPart::of);
        let (sent, blocks) = match gate_turn_prompt(self.seams, follow_up, &head, peer.as_ref()).await? {
            TurnPrompt::Blocked(error) => return Ok(Err(error)),
            TurnPrompt::Send { text, hook_context } => (text, hook_context),
        };
        // Claude Code's file checkpoint for this turn (#1139): its message's id, recorded before
        // the prompt is sent, so a review can wind the step's edits back even after a crash.
        let file_checkpoint = session.file_checkpoints().map(|checkpoints| FileCheckpoint {
            id: random_uuid(),
            session: checkpoints.session_id().to_owned(),
        });
        let brief = self.text.brief.as_ref();
        // A prompt rendered with a brief is withheld whole: the brief's text, or any part of it a
        // template transformed, stays out of every public projection.
        // The preview is of the prompt before any `prompt.pre` context: hook text never reaches the
        // journal or a public projection, only its gate id and size below (#1940).
        // A gate's retry prompt (#1941) is withheld whole, like a brief: hook text never reaches
        // the journal or a public projection. Only its hash is recorded.
        let withheld = self.handoff.is_some() || brief.is_some() || self.hook_retry;
        let shown = if withheld {
            REDACTED.to_owned()
        } else {
            preview(&self.prompt)
        };
        let started = AgentTurnStarted {
            fork_point: self.fork_point(),
            file_checkpoint: file_checkpoint.clone(),
            // What this turn was actually sent: a receipt only when these bytes hold the brief
            // (a follow-up prompt does not), never the text; its size in UTF-8 bytes is a count.
            memory: brief.filter(|brief| self.prompt.contains(&brief.text)).map(receipt),
            // Context `prompt.pre` gates added, by gate id and size: hook-provided, never its text.
            hook_context: hook_context(blocks),
            // The exact text this turn sends: an operator's queued guidance (#1854), the prompt, a
            // peer checkpoint block (#376) and any `prompt.pre` context (#1940).
            // `agent.peer.delivered` names the messages the block carried.
            ..AgentTurnStarted::new(
                ctx.step_id().to_owned(),
                session.id().to_owned(),
                sha256(&sent),
                shown,
                follow_up,
            )
        };
        // Counted just before it is recorded and sent (#2443). At the limit this asks, and nothing is sent.
        self.take_counted_turn().await?;
        ctx.emit(started.into()).await?;

        let watcher = self.watch_artifacts()?;
        let ended = self
            .send_main_turn(follow_up, sent, file_checkpoint, claim, guidance, handed_over)
            .await;
        // TypeScript gives an unsent prompt back before it stops watching and writes what the agent
        // said; none of the three waits for another.
        drop(watcher);
        self.recorder.flush().await;
        ended.map(Ok)
    }

    async fn take_counted_turn(&self) -> Result<()> {
        match &self.seams.turn_limit {
            Some(turns) => turns.take().await,
            None => Ok(()),
        }
    }

    /// `Some(None)` before the transcript's first entry; `None` for a session that cannot be forked
    /// (#1140).
    fn fork_point(&self) -> Option<Option<String>> {
        self.session.forkable().then(|| self.session.fork_point())
    }

    /// artifact-present mode: watch the host while the turn runs and cancel once every *required*
    /// deliverable exists. With nothing required there is nothing to wait for (every item of no
    /// items is there, which would cancel on the first tick), so the step behaves like turn-end.
    fn watch_artifacts(&self) -> Result<Option<ArtifactWatcher>> {
        if self.spec.completion.mode != CompletionPolicyMode::ArtifactPresent {
            return Ok(None);
        }
        let required = self.deliverables.iter().map(|item| &item.deliverable);
        let paths: Vec<String> = required
            .filter(|item| item.required)
            .map(|item| item.path.clone())
            .collect();
        if paths.is_empty() {
            return Ok(None);
        }
        let fs = self.ctx.agents().resolve(&self.spec.agent)?.host.fs();
        let session = self.session.clone();
        let cancel = move || {
            orrery_base::spawn(async move { session.cancel().await });
        };
        let poll_ms = self.ctx.artifact_watch_poll_ms();
        Ok(Some(watch_for_artifacts(fs, paths, cancel, poll_ms)))
    }

    async fn send_main_turn(
        &self,
        follow_up: i64,
        sent: String,
        file_checkpoint: Option<FileCheckpoint>,
        claim: Option<&CheckpointClaim>,
        guidance: &[QueuedGuidance],
        handed_over: &Cell<bool>,
    ) -> Result<(TurnEnd, Rc<TurnContext>)> {
        let ctx = self.ctx;
        let revision = self.revision(follow_up);
        if let Some((revision, handoff)) = revision {
            revision.before_send(handoff).await?;
        }
        // A revision handoff's prompt is its own (and may be redacted): a delegating session
        // gets the whole prompt then, never a task rendered without the revision.
        let task = match self.handoff {
            Some(_) => self.prompt.clone(),
            None => self.text.task().await?,
        };
        let protected = ctx.run().protected_values_in(&task);
        let deliverables = self.deliverables.iter().map(|item| TurnDeliverable {
            kind: item.deliverable.kind.clone(),
            name: item.deliverable.name.clone(),
            path: item.deliverable.path.clone(),
            required: item.deliverable.required,
            media_type: binary_deliverable_type(&item.spec, &item.deliverable.path).map(str::to_owned),
        });
        let context = Rc::new(TurnContext {
            sensitive: !protected.is_empty() || ctx.run().holds_protected_value(&sent),
            protected_values: (!protected.is_empty()).then_some(protected),
            deliverables: deliverables.collect(),
            collaboration: self.seams.peer_bridge.clone(),
            ..turn_context(&**ctx, follow_up, task)
        });
        let options = PromptOptions {
            signal: Some(ctx.signal().clone()),
            timeout_ms: Some(self.timeout_ms),
            turn: Some(context.clone()),
            file_checkpoint: file_checkpoint.map(|checkpoint| checkpoint.id),
            output_schema: self
                .spec
                .output
                .as_ref()
                .map(|output| output.schema.clone().into_iter().collect()),
            ..PromptOptions::default()
        };
        handed_over.set(true);
        let mut turn = self.send(sent, options, claim, guidance.to_vec()).await;
        if let (Err(_), Some((revision, handoff))) = (&turn.result, revision)
            && let Err(error) = revision.uncertain(handoff).await
        {
            turn.result = Err(error);
        }
        let turn = self.settle(turn).await?;
        self.record_delivery(claim, AgentPeerDeliveredMode::Prompt).await?;
        if let Some((revision, handoff)) = revision {
            revision.confirm(handoff).await?;
        }
        self.record_completed(&turn).await?;
        let end = TurnEnd {
            stop_reason: turn.stop_reason,
            timed_out: turn.timed_out,
            final_answer: turn.final_answer,
        };
        Ok((end, context))
    }

    /// Sends one prompt with what it carries. [`settle`](Self::settle) ends the turn.
    async fn send(
        &self,
        text: String,
        options: PromptOptions,
        claim: Option<&CheckpointClaim>,
        guidance: Vec<QueuedGuidance>,
    ) -> SentTurn {
        let live = self.seams.live.as_ref();
        let live_turn = open_live_turn(self.ctx, live, self.session);
        let prompt = self.session.prompt(text.into(), options);
        let guided = send_guided(&**self.ctx, live, self.session.id(), guidance, prompt);
        let taken = |turn: &TurnResult| turn.stop_reason != StopReason::Cancelled;
        SentTurn {
            result: send_with_checkpoint(claim, guided, taken).await,
            live_turn,
        }
    }

    /// The live turn's end (a steer in flight settles first), then what the peer tools handed
    /// out in the turn and the agent never acknowledged (#376, #1854).
    async fn settle(&self, turn: SentTurn) -> Result<TurnResult> {
        turn.live_turn.end().await;
        if let Some(settle) = self.peers.and_then(|peers| peers.settle_receipts.as_ref()) {
            settle().await;
        }
        turn.result
    }

    async fn record_delivery(&self, claim: Option<&CheckpointClaim>, mode: AgentPeerDeliveredMode) -> Result<()> {
        match claim.filter(|claim| claim.settled() == Some(CheckpointSettled::Confirmed)) {
            Some(claim) => record_peer_delivery(&**self.ctx, self.session.id(), claim, mode).await,
            None => Ok(()),
        }
    }

    async fn record_completed(&self, turn: &TurnResult) -> Result<()> {
        self.recorder.flush().await;
        if turn.stop_reason == StopReason::default() {
            // The agent gave no reason: the event would lack a field, and no store takes one that readers
            // cannot parse.
            let message = "sensitive event projection could not be represented safely";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        let completed = AgentTurnCompleted {
            fork_point: turn.fork_point.clone().filter(|_| self.session.forkable()),
            ..AgentTurnCompleted::new(
                self.ctx.step_id().to_owned(),
                self.session.id().to_owned(),
                turn.stop_reason.as_str().to_owned(),
                turn.duration_ms as f64,
            )
        };
        self.ctx.emit(completed.into()).await?;
        Ok(())
    }

    /// Messages that arrived while the turn ran get one more turn each, up to the node's bound
    /// (#376), before the deliverables are collected. Not for a typed result, whose session's
    /// every turn must answer in its shape, and not after a stop other than the turn's own end.
    async fn take_inbox_turns(&mut self, follow_up: i64, end: &mut TurnEnd) -> Result<Option<StepError>> {
        let Some(peers) = self.peers.filter(|_| self.spec.output.is_none()) else {
            return Ok(None);
        };
        while end.stop_reason == StopReason::EndTurn && self.inbox_turns < peers.inbox_turns {
            // An inbox turn is extra: with no turn left (#2443) the messages wait for the next prompt.
            if let Some(turns) = &self.seams.turn_limit
                && !turns.has_room().await?
            {
                break;
            }
            let Some(claim) = claim_checkpoint(peers).await? else {
                break;
            };
            self.inbox_turns += 1;
            let guidance = self.take_guidance();
            // Until the prompt is handed over, any failure gives the claim back untouched.
            let text = match self.inbox_prompt(follow_up, &claim, &guidance).await {
                Ok(Ok(text)) => text,
                refused => {
                    self.give_back(Some(&claim), &guidance).await;
                    return refused.map(Result::err);
                }
            };
            // The step's turn context too: a route that reports deliverables by it (Codex) needs it.
            let options = PromptOptions {
                signal: Some(self.ctx.signal().clone()),
                timeout_ms: Some(self.timeout_ms),
                turn: self.last_turn.clone(),
                ..PromptOptions::default()
            };
            let turn = self.send(text, options, Some(&claim), guidance).await;
            let turn = self.settle(turn).await?;
            self.record_delivery(Some(&claim), AgentPeerDeliveredMode::InboxTurn)
                .await?;
            self.record_completed(&turn).await?;
            end.stop_reason = turn.stop_reason;
            end.timed_out = turn.timed_out;
            check(self.ctx.signal())?;
        }
        Ok(None)
    }

    /// The same `prompt.pre` gate as every prompt (#1940), asked with this follow-up's index, on
    /// the prompt as composed; a block sends nothing, gives the claim back untouched and fails
    /// the step, not retried.
    async fn inbox_prompt(
        &self,
        follow_up: i64,
        claim: &CheckpointClaim,
        guidance: &[QueuedGuidance],
    ) -> Result<Result<String, StepError>> {
        let head: Vec<&str> = guidance.iter().map(|item| item.text.as_str()).collect();
        let part = PeerPromptPart {
            send: inbox_turn_prompt(&claim.block),
            view: inbox_turn_prompt(&peer_block_placeholder(claim)),
        };
        let (sent, blocks) = match gate_turn_prompt(self.seams, follow_up, &head, Some(&part)).await? {
            TurnPrompt::Blocked(error) => return Ok(Err(error)),
            TurnPrompt::Send { text, hook_context } => (text, hook_context),
        };
        let started = AgentTurnStarted {
            // Where it starts, so a fork of the step "at end" still finds where its last turn ended.
            fork_point: self.fork_point(),
            hook_context: hook_context(blocks),
            // The exact text this turn sends, as for a main turn.
            ..AgentTurnStarted::new(
                self.ctx.step_id().to_owned(),
                self.session.id().to_owned(),
                sha256(&sent),
                "[peer messages]".to_owned(),
                follow_up,
            )
        };
        self.take_counted_turn().await?;
        self.ctx.emit(started.into()).await?;
        Ok(Ok(sent))
    }

    fn unusable_answer(&self, message: String, stop_reason: &str) -> StepError {
        let details = json!({ "nodeId": self.ctx.node_id(), "stopReason": stop_reason });
        StepError::new(ErrorCode::ArtifactInvalid, message, details)
    }

    /// The typed result (#1172). The driver asked for the shape; this checks what came back,
    /// and an answer of another shape fails the step rather than being asked for again.
    async fn typed_result(
        &self,
        output: &StepOutput,
        answer: Option<&str>,
        stop_reason: &str,
    ) -> Result<Result<Artifact, StepError>> {
        let node_id = self.ctx.node_id();
        let value = match check_step_output(&output.schema, answer)? {
            StepAnswer::Value(value) => value,
            StepAnswer::Problem(problem) => {
                return Ok(Err(
                    self.unusable_answer(format!("step {node_id}: {problem}"), stop_reason)
                ));
            }
        };
        // What is stored is the run's redacted form (#336): a secret value the agent read is
        // replaced in the parsed answer, keys included, before it is serialized (`json`, #1137).
        // The check runs there, on exactly the bytes stored, so an answer that no longer matches
        // once redacted fails the step unrecorded.
        let spec = ArtifactSpec {
            kind: output.kind.clone(),
            name: Some(output.name.clone().unwrap_or_else(|| node_id.to_owned())),
            path: String::new(),
            media_type: Some("application/json".to_owned()),
            required: true,
            validate: None,
        };
        let (schema, step) = (output.schema.clone(), node_id.to_owned());
        let still_matches = move |stored: &str| {
            let matches = matches!(check_step_output(&schema, Some(stored)), Ok(StepAnswer::Value(_)));
            (!matches).then(|| {
                format!(
                    "step {step}: the agent's final answer holds a secret value of this run, and once Orrery redacts it \
                     the answer no longer matches the output schema, so it is not recorded"
                )
            })
        };
        let content = js::stringify_indent(&value, 2);
        let extra = RecordArtifact {
            parents: Some(self.inputs.iter().map(|input| input.artifact.id.clone()).collect()),
            agent_session_id: Some(self.session.id().to_owned()),
            agent_id: Some(self.session.agent_id().to_owned()),
            check: Some(Box::new(still_matches)),
            json: Some(value),
            ..RecordArtifact::default()
        };
        match self.ctx.record_artifact(&spec, &content, extra).await {
            Ok(recorded) => Ok(Ok(recorded)),
            Err(error) if error.is(ErrorCode::ArtifactInvalid) => {
                Ok(Err(self.unusable_answer(error.message().to_owned(), stop_reason)))
            }
            Err(error) => Err(error),
        }
    }

    /// The `step.completing` gate (#1941): asked once Orrery's own checks pass, before the step
    /// completes. A retry is the next follow-up within `maxFollowUps` (the gate fails the step when
    /// none is left); a fail fails the step, not retried. `None`: go round again.
    async fn completing(
        &mut self,
        follow_up: i64,
        artifacts: Vec<Artifact>,
        stop_reason: &str,
    ) -> Result<Option<AgentTurnOutcome>> {
        let max_follow_ups = self.spec.completion.max_follow_ups;
        let gated = match &self.seams.completion_gate {
            None => StepCompletingOutcome::Continue,
            Some(gate) => {
                let named = |artifact: &Artifact| StepCompletingArtifact {
                    id: artifact.id.clone(),
                    kind: artifact.kind.clone(),
                    size: artifact.size,
                };
                let input = StepCompletingInput {
                    follow_up,
                    max_follow_ups,
                    artifacts: artifacts.iter().map(named).collect(),
                };
                gate.ask(&input).await?
            }
        };
        let (prompt, gates) = match gated {
            StepCompletingOutcome::Continue => {
                return Ok(Some(AgentTurnOutcome::Completed {
                    artifacts,
                    stop_reason: stop_reason.to_owned(),
                }));
            }
            StepCompletingOutcome::Failed { error } => {
                return Ok(Some(AgentTurnOutcome::refused(StepError {
                    code: error.code.as_str().into(),
                    message: error.message,
                    details: Some(error.details),
                })));
            }
            StepCompletingOutcome::Retry { prompt, gates } => (prompt, gates),
        };
        // Never past the step's own bound, whatever the gate said: no follow-up left fails the step.
        if follow_up >= max_follow_ups {
            return Ok(Some(AgentTurnOutcome::refused(StepError::new(
                ErrorCode::HookBlocked,
                format!(
                    "step.completing asked for another try, but the step has no follow-ups left \
                     (completion.maxFollowUps: {max_follow_ups})"
                ),
                json!({ "gates": gates, "followUp": follow_up, "maxFollowUps": max_follow_ups }),
            ))));
        }
        self.prompt = if self.deliverables.is_empty() {
            prompt
        } else {
            format!("{prompt}\n\n{}", render_deliverables_block(self.deliverables))
        };
        self.hook_retry = true;
        Ok(None)
    }
}

struct SentTurn {
    result: Result<TurnResult>,
    live_turn: LiveTurn,
}

fn receipt(brief: &MemoryBrief) -> AgentTurnStartedMemory {
    let entries = brief.record.entries.iter().map(|entry| AgentTurnStartedMemoryEntries {
        id: entry.id.clone(),
        revision: entry.revision.clone(),
    });
    AgentTurnStartedMemory {
        entries: entries.collect(),
        hash: brief.record.hash.clone(),
        bytes: Some(i64::try_from(string::byte_len(&brief.text)).unwrap_or(i64::MAX)),
    }
}

/// What every turn of the step says of itself.
pub(super) fn turn_context(ctx: &dyn StepContext, follow_up: i64, task: String) -> TurnContext {
    let step = ctx.step();
    TurnContext {
        run_id: ctx.run().id.clone(),
        step_run_id: step.id.clone(),
        delegation_id: first_attempt_of(&ctx.run().state.borrow(), &step),
        node_id: ctx.node_id().to_owned(),
        attempt: step.attempt,
        follow_up,
        task,
        ..TurnContext::default()
    }
}

/// `details` of a failure that names the node.
pub(super) fn node_details(ctx: &dyn StepContext, fields: Json) -> Json {
    let mut details = JsonObject::from_iter([("nodeId".to_owned(), json!(ctx.node_id()))]);
    if let Json::Object(fields) = fields {
        details.extend(fields);
    }
    Json::Object(details)
}
