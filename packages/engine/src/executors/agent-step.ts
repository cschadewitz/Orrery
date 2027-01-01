/**
 * Agent step executor - the heart of the hand-off.
 *
 *  1. resolve input artifacts and render the prompt template
 *  2. open (or reuse) an ACP session on the agent's host
 *  3. send the prompt; stream updates into the event log
 *  4. when the turn ends, read the promised artifacts from the host's file
 *     system, validate their front matter, and record them
 *  5. if something is missing, send a follow-up prompt (bounded)
 */
import { randomBytes } from "node:crypto";
import { isAbsolute } from "node:path";
import { randomUUID } from "node:crypto";
import {
  HostFileTooLarge,
  type AgentSession,
  type CodeReviewTarget,
  type HostFileSystem,
  type OpenSessionSubagent,
  type SessionUpdateEvent,
  type TrustedCommandGrant,
  type TurnContext,
} from "@orrery/agents";
import type { StepFork } from "../orchestrator.js";
import {
  artifactFieldGet,
  checkStepOutput,
  coerceWorkflowString,
  composeAgentPrompt,
  describeError,
  evaluateVars,
  OrreryError,
  renderDeliverablesBlock,
  sha256,
  type AgentNode,
  type AgentUpdateSummary,
  type AgentSelector,
  type Artifact,
  type ArtifactRef,
  type ArtifactSpec,
  type CompletionPolicy,
  type Deliverable,
  type StepCommand,
  type StepOutput,
  type StepReview,
  type Workspace,
} from "@orrery/core";
import {
  completed,
  failed,
  type ArtifactProvenanceInput,
  type NodeExecutor,
  type ResolvedArtifact,
  type StepContext,
  type StepOutcome,
} from "./types.js";
import {
  BinaryHoldsSecret,
  binaryDeliverableType,
  MAX_BINARY_DELIVERABLE_BYTES,
  textRulesOnBinary,
  tooLargeReason,
} from "../binary-artifact.js";
import { holdForUsage } from "./usage-hold.js";
import {
  claimCheckpoint,
  inboxTurnPrompt,
  peerBlockPlaceholder,
  promptMayHaveReached,
  sendWithCheckpoint,
  type CheckpointClaim,
} from "../peers/checkpoint.js";
import type { LiveAuditEntry, QueuedGuidance } from "../peers/live-delivery.js";
import { GUIDANCE_SENT_RECORD, GUIDANCE_UNCONFIRMED_RECORD } from "../live-sessions.js";

export interface AgentTurnSpec {
  agent: AgentSelector;
  template?: string;
  prompt?: string;
  inputs: ArtifactRef[];
  produces: ArtifactSpec[];
  completion: CompletionPolicy;
  /** Already-evaluated template vars: callers resolve "="-prefixed expressions with evaluateVars first. */
  vars: Record<string, unknown>;
  /** The earlier session this step's session branches, and its own checkout (#1140). */
  fork?: StepFork | undefined;
  /** A typed result (#1172): the final answer must match this schema and is recorded as an artifact. */
  output?: StepOutput;
  /** Orrery roles the step's agent may hand work to as its subagents (#1141). */
  subagents?: readonly OpenSessionSubagent[] | undefined;
}

export type AgentTurnOutcome =
  | { kind: "completed"; artifacts: Artifact[]; stopReason: string }
  | {
      kind: "failed";
      error: { code: string; message: string; details?: Record<string, unknown> };
      /** False: the step is not tried again whatever its retry budget (a refused typed turn, #1137, or a person stopping it at a usage hold, #1179). */
      retryable?: boolean;
    };

export interface PlannedDeliverable extends Deliverable {
  spec: ArtifactSpec;
}

export function absolutize(cwd: string, path: string, join: (...p: string[]) => string): string {
  return isAbsolute(path) || /^[A-Za-z]:[\\/]/.test(path) ? path : join(cwd, path);
}

/** Where each deliverable of this visit goes, joined as the turn's host joins paths. */
export async function planDeliverables(
  ctx: StepContext,
  agent: AgentSelector,
  produces: ArtifactSpec[],
  extra: Record<string, unknown>,
): Promise<PlannedDeliverable[]> {
  // Paths are joined with the conventions of the host that will run the turn, so resolve
  // through the turn's own selector (decision nodes carry it under `source.agent`, not `node.agent`).
  const { host } = ctx.agents.resolve(agent);
  const out: PlannedDeliverable[] = [];
  for (const spec of produces) {
    const rel = (await ctx.render(spec.path, extra)).trim();
    // The configured path chooses the directory and filename; every visit gets a private
    // output slot. Even an identical report must be written by this attempt to count.
    const parts = rel.replaceAll("\\", "/").split("/");
    const filename = parts.pop()!;
    const attemptPath = host.joinPath(parts.join("/"), ".orrery-attempts", ctx.run.id, ctx.step.id, filename);
    out.push({
      spec,
      kind: spec.kind,
      ...(spec.name ? { name: spec.name } : {}),
      path: absolutize(ctx.workspace.cwd, attemptPath, (...p) => host.joinPath(...p)),
      required: spec.required,
      ...(spec.mediaType ? { mediaType: spec.mediaType } : {}),
      ...(spec.validate?.requiredFields ? { requiredFields: spec.validate.requiredFields } : {}),
      ...(spec.validate?.fieldValues ? { fieldValues: spec.validate.fieldValues } : {}),
    });
  }
  return out;
}

/**
 * Validate an artifact's structured data against the node's rules. Returns a reason when invalid.
 *
 * A field name reads an exact top-level key first, then a dotted path into the data (#309),
 * the same way a decision's `field` does.
 */
export function validateArtifact(spec: ArtifactSpec, data: Record<string, unknown>, body: string): string | undefined {
  const v = spec.validate;
  if (!v) return undefined;
  for (const f of v.requiredFields ?? []) {
    const val = artifactFieldGet(data, f);
    if (val === undefined || val === null || val === "") return `front matter field '${f}' is missing`;
  }
  for (const [f, allowed] of Object.entries(v.fieldValues ?? {})) {
    const val = artifactFieldGet(data, f);
    if (val !== undefined && !allowed.includes(coerceWorkflowString(val)))
      return `front matter field '${f}' must be one of ${allowed.join(", ")} (got '${coerceWorkflowString(val)}')`;
  }
  if (v.minBodyLength !== undefined && body.trim().length < v.minBodyLength)
    return `body shorter than ${v.minBodyLength} characters`;
  return undefined;
}

/** Read deliverables from the host; returns recorded artifacts and problems. */
async function collect(
  ctx: StepContext,
  planned: PlannedDeliverable[],
  inputs: ResolvedArtifact[],
  session: AgentSession,
): Promise<{ artifacts: Artifact[]; problems: string[] }> {
  const { extractStructuredData, parseFrontMatter } = await import("@orrery/core");
  const { host } = ctx.agents.resolve(session.agentId);
  const artifacts: Artifact[] = [];
  const problems: string[] = [];
  // One existence round trip for the whole set, then every read in flight at once: on a remote
  // host each of these is an ssh process, and doing them serially per deliverable showed up as
  // dead time at the end of every turn.
  const present = await host.fs.existsMany(planned.map((d) => d.path));
  const binaryTypes = planned.map((d) => binaryDeliverableType(d.spec, d.path));
  const contents = await Promise.all(
    // eslint-disable-next-line @typescript-eslint/await-thenable -- an absent or binary deliverable maps to a plain `undefined`.
    planned.map((d, i) => (present[i] && !binaryTypes[i] ? host.fs.readFile(d.path) : undefined)),
  );
  const reject = async (d: PlannedDeliverable, reason: string) => {
    await ctx.emit({
      type: "artifact.rejected",
      payload: { stepRunId: ctx.step.id, kind: d.kind, path: d.path, reason },
    });
    if (d.required) problems.push(`${d.kind} at ${d.path}: ${reason}`);
  };
  for (const [i, d] of planned.entries()) {
    const provenance = {
      path: d.path,
      parents: inputs.map((i) => i.id),
      agentSessionId: session.id,
      agentId: session.agentId,
    };
    const mediaType = binaryTypes[i];
    if (present[i] && mediaType) {
      const collected = await collectBinary(ctx, host.fs, { ...d.spec, mediaType }, provenance);
      if (typeof collected === "string") await reject(d, collected);
      else artifacts.push(collected);
      continue;
    }
    const content = contents[i];
    if (content === undefined) {
      if (d.required) problems.push(`missing ${d.kind} at ${d.path}`);
      continue;
    }
    let parsed: { data: Record<string, unknown>; body: string } | undefined;
    let reason: string | undefined;
    // Only malformed content is repairable here. Reads, validation, event recording and
    // artifact storage stay outside the catch so operational/ownership failures propagate.
    try {
      parsed = { data: extractStructuredData(content, d.mediaType), body: parseFrontMatter(content).body };
    } catch (error) {
      reason = `could not parse artifact structured data: ${describeError(error).message}`;
    }
    if (parsed) reason = validateArtifact(d.spec, parsed.data, parsed.body);
    if (reason) {
      await reject(d, reason);
      continue;
    }
    artifacts.push(await ctx.recordArtifact(d.spec, content, provenance));
  }
  return { artifacts, problems };
}

/**
 * Read and record one binary deliverable (#2535); a string is the reason it is refused. Called
 * for one deliverable at a time, so a step holds one binary body in memory, not all of them. As
 * for text, only what the agent can put right is a reason: a failed read or store still throws.
 */
async function collectBinary(
  ctx: StepContext,
  fs: HostFileSystem,
  spec: ArtifactSpec & { mediaType: string },
  provenance: ArtifactProvenanceInput & { path: string },
): Promise<Artifact | string> {
  const unmeetable = textRulesOnBinary(spec, spec.mediaType);
  if (unmeetable) return unmeetable;
  try {
    const bytes = await fs.readFileBytes(provenance.path, {
      maxBytes: MAX_BINARY_DELIVERABLE_BYTES,
      signal: ctx.signal,
    });
    ctx.signal.throwIfAborted();
    return await ctx.recordBinaryArtifact(spec, bytes, provenance);
  } catch (error) {
    // The turn is over, so its deadline no longer runs: a cancelled step must not wait for the host.
    if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
    if (error instanceof HostFileTooLarge) return tooLargeReason(error);
    if (error instanceof BinaryHoldsSecret) return error.message;
    throw error;
  }
}

/**
 * Coalesce streamed text so the event log holds readable messages, not thousands of chunks.
 *
 * `handle` is an ACP callback: it cannot await, and it must not leave a rejected promise
 * behind - an unobserved append failure would take the whole process down (#268). So every
 * append goes onto one chain (`tail`), which keeps them in order and in which the first
 * failure is captured rather than thrown. The turn asks for it with `drain()` when it ends,
 * and fails the step with it.
 */
class UpdateRecorder {
  private buffer = "";
  private bufferKind = "";
  /** The serialised append chain; never rejects, because `append` captures instead. */
  private tail: Promise<void> = Promise.resolve();
  private failure: unknown;
  constructor(
    private readonly ctx: StepContext,
    private readonly sessionId: string,
    private readonly agentId: string,
  ) {}
  handle = (e: SessionUpdateEvent): void => {
    // Anything at all over this session is the agent alive, so `lastSeenAt` moves here and
    // not at the handshake. A pooled per-run session hands out one handshake and then talks
    // for as long as the run does (#227); it is one map write, on the coalescing path rather
    // than per chunk, and it notifies nobody - see `AgentHealthTracker.touch`.
    this.ctx.agents.health.touch(this.agentId);
    const s = e.summary;
    if ((e.media || e.mediaOmitted) && this.ctx.keepMedia) {
      // An event of its own, also within a message: it names what came at this point (#2536).
      void this.flush();
      this.append(s, e);
      return;
    }
    if (s.kind === "agent_message_chunk" || s.kind === "agent_thought_chunk") {
      if (this.bufferKind && this.bufferKind !== s.kind) void this.flush();
      this.bufferKind = s.kind;
      this.buffer += s.text ?? "";
      if (this.buffer.length > 4000) void this.flush();
      return;
    }
    void this.flush();
    this.append(s);
  };
  /** Queue the buffered text, if any; resolves when everything queued so far has settled. */
  flush(): Promise<void> {
    const text = this.buffer;
    const kind = this.bufferKind;
    this.buffer = "";
    if (text.trim()) this.append({ kind, text });
    return this.tail;
  }
  /** Await every queued append and hand back the first one that failed, if one did. */
  async drain(): Promise<unknown> {
    await this.flush();
    return this.failure;
  }
  private append(update: AgentUpdateSummary, held?: Pick<SessionUpdateEvent, "media" | "mediaOmitted">): void {
    this.tail = this.tail.then(async () => {
      // Once one append has failed the step is finished either way; queueing more writes
      // against a store that is already refusing them only multiplies the log lines.
      if (this.failure !== undefined) return;
      try {
        // Stored first: an event never names bytes that are not there.
        const kept = held && (await this.ctx.keepMedia?.(held.media ?? []));
        const mediaOmitted = [...(held?.mediaOmitted ?? []), ...(kept?.mediaOmitted ?? [])];
        await this.ctx.emit({
          type: "agent.update",
          payload: {
            stepRunId: this.ctx.step.id,
            sessionId: this.sessionId,
            update: { ...update, ...kept, ...(mediaOmitted.length ? { mediaOmitted } : {}) },
          },
        });
      } catch (e) {
        this.failure = e;
        this.ctx.logger.error("agent.update append failed", {
          stepRunId: this.ctx.step.id,
          sessionId: this.sessionId,
          error: describeError(e),
        });
      }
    });
  }
}

/** Base delay between two artifact-presence checks. */
const WATCH_POLL_MS = 1500;
/** Upper bound for the adaptive delay, so a sick host is still checked occasionally. */
const WATCH_MAX_POLL_MS = 30_000;

/**
 * Poll `paths` until all of them exist on the host, then call `onPresent` once.
 *
 * Checks never overlap: the next one is scheduled only after the previous has
 * settled, and it waits at least as long as that check took. A host answering in
 * 4 s is therefore polled every 4 s rather than accumulating a backlog of
 * in-flight checks (on an SSH host each check is a process). Errors are transient
 * by assumption - the turn ends on its own anyway - so they back off exponentially
 * instead of aborting the watch. Returns a function that stops the watcher.
 *
 * `pollMs` replaces the 1.5 s base delay, for a caller that knows its host answers at once.
 */
export function watchForArtifacts(
  fs: HostFileSystem,
  paths: string[],
  onPresent: () => void,
  pollMs: number = WATCH_POLL_MS,
): () => void {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let errorDelay = pollMs;

  const schedule = (delayMs: number): void => {
    if (stopped) return;
    timer = setTimeout(() => void tick(), Math.min(delayMs, WATCH_MAX_POLL_MS));
  };

  const tick = async (): Promise<void> => {
    const started = Date.now();
    let flags: boolean[];
    try {
      flags = await fs.existsMany(paths);
      errorDelay = pollMs;
    } catch {
      errorDelay = Math.min(errorDelay * 2, WATCH_MAX_POLL_MS);
      schedule(errorDelay);
      return;
    }
    if (stopped) return;
    if (flags.every(Boolean)) {
      stopped = true;
      onPresent();
      return;
    }
    schedule(Math.max(pollMs, Date.now() - started));
  };

  schedule(pollMs);
  return () => {
    stopped = true;
    if (timer) clearTimeout(timer);
  };
}

/** A peer part of a prompt: what is sent, and what a `prompt.pre` gate sees in its place. */
interface PeerPromptPart {
  readonly send: string;
  readonly view: string;
}

/** A claimed checkpoint block as a prompt part (#376): the block, and a count in its place for a gate. */
function peerPart(claim: CheckpointClaim): PeerPromptPart {
  return { send: claim.block, view: peerBlockPlaceholder(claim) };
}

/**
 * The text one turn sends (#1940, #376, #1854): `head` (an operator's queued guidance, then the
 * prompt, when there is one), then the peer part, joined by blank lines, then any context the
 * `prompt.pre` gate added. The gate is asked once, on exactly that composition, except that the
 * peer part is its `view`: a count of the messages, never their text, so no hook payload carries
 * a peer message body. Unset, nothing is asked and nothing is added. The gate only appends: a
 * prompt it gave back that does not start with what it was asked about is refused (fails closed).
 */
async function gateTurnPrompt(
  ctx: StepContext,
  followUp: number,
  head: readonly string[],
  peer: PeerPromptPart | undefined,
): Promise<
  | { blocked: { code: string; message: string; details: Record<string, unknown> } }
  | { sent: string; hookContext: readonly { gate: string; bytes: number }[] }
> {
  const sent = [...head, ...(peer ? [peer.send] : [])].join("\n\n");
  if (!ctx.promptGate) return { sent, hookContext: [] };
  const view = [...head, ...(peer ? [peer.view] : [])].join("\n\n");
  const gated = await ctx.promptGate({ followUp, prompt: view });
  if ("blocked" in gated) return gated;
  if (!gated.prompt.startsWith(view))
    throw new OrreryError("INTERNAL", "the prompt.pre gate changed the prompt instead of appending to it", {
      followUp,
    });
  return { sent: sent + gated.prompt.slice(view.length), hookContext: gated.blocks };
}

/** Run one agent step (prompt -> artifacts) inside an existing StepContext. Shared by agent and decision nodes. */
export async function runAgentTurn(ctx: StepContext, spec: AgentTurnSpec): Promise<AgentTurnOutcome> {
  // A run at its turn limit asks before the step claims or renders anything (#2443).
  await ctx.turnLimit?.hold();
  // A workflow's usage hold comes first (#1179): a held step has claimed and rendered nothing.
  const held = await holdForUsage(ctx, spec.agent);
  if (held) return { kind: "failed", error: held, retryable: false };
  // resolved[i] belongs to spec.inputs[i] (undefined when an optional ref did not resolve),
  // so a missing optional input never shifts an `as` alias onto the next artifact.
  const resolved = await ctx.resolveInputs(spec.inputs);
  const inputs = resolved.filter((a): a is ResolvedArtifact => a !== undefined);
  const inputViews: Record<string, ResolvedArtifact> = {};
  spec.inputs.forEach((ref, i) => {
    const a = resolved[i];
    if (a) inputViews[ref.as ?? a.name] = a;
  });
  const extra = { inputs: inputViews, vars: { ...ctx.run.state.run.vars, ...spec.vars } };
  const deliverables = await planDeliverables(ctx, spec.agent, spec.produces, extra);
  // The run's template pack (#191), when it chose one: `<pack>/<id>` wins over `<id>`.
  const pack = ctx.run.state.run.overrides?.templatePack;
  const body = spec.template ? ctx.templates.get(spec.template, pack ? { pack } : {}).body : (spec.prompt ?? "");
  // Project memory (#1396): composed once for the step. A delegated worker (`orrery-daemon`) is
  // told nothing: delegation is #1410's. The brief never passes through the template engine: a
  // template that places `{{ memory }}` places a one-off mark, and the brief replaces the first
  // mark after rendering (any other copy of it is dropped), so a filter or a repeat cannot
  // transform or duplicate it. A template that places none gets it after its task. Never part
  // of the context conditions, routing or inputs read. Without the flag `memory` is not set.
  const delegated = ctx.agents.resolve(spec.agent).agent.type === "orrery-daemon";
  const brief = ctx.memoryBrief && !delegated ? await ctx.memoryBrief() : undefined;
  const mark = brief ? `[[orrery-memory-${randomBytes(12).toString("hex")}]]` : undefined;
  const memory = ctx.memoryBrief ? { memory: mark ?? "" } : {};
  const renderRaw = async (revision?: import("../revision-delivery.js").RevisionSlot) =>
    (await ctx.render(body, { ...extra, deliverables, ...memory, ...(revision ? { revision } : {}) })).trim();
  const place = (raw: string): { text: string; placed: boolean } => {
    if (!mark || !brief) return { text: raw, placed: false };
    const at = raw.indexOf(mark);
    if (at < 0) return { text: raw, placed: false };
    return {
      text:
        raw.slice(0, at) +
        brief.text +
        raw
          .slice(at + mark.length)
          .split(mark)
          .join(""),
      placed: true,
    };
  };
  const renderTask = async (revision?: import("../revision-delivery.js").RevisionSlot) =>
    place(await renderRaw(revision)).text;
  const renderPrompt = async (revision?: import("../revision-delivery.js").RevisionSlot) => {
    const task = place(await renderRaw(revision));
    return composeAgentPrompt(task.placed || !brief ? task.text : `${task.text}\n\n${brief.text}`, deliverables);
  };
  const revisionHandoff = await ctx.revisionInput?.claim(renderPrompt);
  const basePrompt = revisionHandoff?.prompt ?? (await renderPrompt());

  await ctx.emit({ type: "step.waiting", payload: { stepRunId: ctx.step.id, on: "agent-turn" } });
  const { session, release } = await ctx.openSession(
    spec.agent,
    spec.fork || spec.subagents?.length
      ? { ...(spec.fork ? { fork: spec.fork } : {}), ...(spec.subagents?.length ? { subagents: spec.subagents } : {}) }
      : undefined,
  );
  // Only a session that can be forked reports where it stands (#1140).
  const forkable = "forkPoint" in session;
  const recorder = new UpdateRecorder(ctx, session.id, session.agentId);
  const unsubscribe = session.onUpdate(recorder.handle);
  // What each file Claude's edit tools change held before and after (#1139), recorded before
  // the edit runs and before Claude sees its result: what a file restore checks against.
  const unobserve = session.fileCheckpoints?.observe((o) =>
    ctx.emit({
      type: "agent.file.observed",
      payload: {
        stepRunId: ctx.step.id,
        sessionId: session.id,
        toolCallId: o.toolUseId,
        phase: o.phase,
        path: o.path,
        digest: o.digest,
      },
    }),
  );
  const { agent } = ctx.agents.resolve(spec.agent);
  const timeoutMs = spec.completion.timeoutMs ?? agent.turnTimeoutMs;

  try {
    // A typed result needs a session that can ask the agent for one (#1172): refused before any turn.
    if (spec.output && session.structuredOutput !== true)
      return {
        kind: "failed",
        error: {
          code: "NOT_SUPPORTED",
          message:
            `step ${ctx.nodeId} asks for a typed result (output), but agent ${agent.id}'s session cannot ` +
            `ask for one; only the claude-agent-sdk and codex-app-server drivers can`,
          details: { nodeId: ctx.nodeId, agentId: agent.id },
        },
      };
    let prompt = basePrompt;
    // Whether `prompt` is a `step.completing` gate's retry (#1941): its text is the gate's, so it is
    // never previewed in the turn's record.
    let hookRetry = false;
    // The step's peer participant for checkpoint delivery (#376). Not for a delegated step: its
    // session sends the step's task to the other daemon, never the prompt a block is appended to.
    const peers = delegated ? undefined : ctx.peers;
    /** Inbox turns this attempt has taken (#376), across its follow-ups. */
    let inboxTurnsTaken = 0;
    /** The last main turn's context, which an inbox turn carries too (#376). */
    let lastTurnContext: TurnContext | undefined;
    for (let followUp = 0; followUp <= spec.completion.maxFollowUps; followUp++) {
      if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
      // Peer messages waiting for this participant go with the prompt (#376), claimed first and
      // confirmed once that prompt's turn completed. Never into a running turn. An operator's
      // guidance no turn could take goes first (#1854). Both are taken before the `prompt.pre`
      // gate is asked, so the gate is asked about the prompt as composed (`gateTurnPrompt`).
      const peerClaim = peers ? await claimCheckpoint(peers) : undefined;
      // Whether this turn's prompt went to the session: until it did, a failure gives the claim
      // back untouched (`release(false)`: not sent); from then on `sendWithCheckpoint` settles it.
      let handedOver = false;
      const giveBack = async () => {
        if (handedOver) return;
        await peerClaim?.release(false).catch(() => undefined);
        // A person's guidance this prompt took and never sent goes back, so the step's let-go
        // logs it dropped instead of it vanishing (#1888).
        ctx.live?.requeue(queuedGuidance);
      };
      const queuedGuidance = ctx.live?.takeQueued() ?? [];
      const guidance = queuedGuidance.map((g) => g.text);
      // The `prompt.pre` gate (#1940): a block fails the step, not retried, and sends nothing;
      // added context is appended in labelled blocks to what this turn sends, never written back
      // into `prompt`.
      let composed: Awaited<ReturnType<typeof gateTurnPrompt>>;
      try {
        composed = await gateTurnPrompt(ctx, followUp, [...guidance, prompt], peerClaim && peerPart(peerClaim));
      } catch (error) {
        await giveBack();
        throw error;
      }
      if ("blocked" in composed) {
        await giveBack();
        return { kind: "failed", error: composed.blocked, retryable: false };
      }
      const { sent, hookContext } = composed;
      // Claude Code's file checkpoint for this turn (#1139): its message's id, recorded before
      // the prompt is sent, so a review can wind the step's edits back even after a crash.
      const fileCheckpoint = session.fileCheckpoints
        ? { id: randomUUID(), session: session.fileCheckpoints.sessionId }
        : undefined;
      // Counted just before it is recorded and sent (#2443). At the limit this asks, and nothing is sent.
      try {
        await ctx.turnLimit?.take();
      } catch (error) {
        await giveBack();
        throw error;
      }
      await ctx
        .emit({
          type: "agent.turn.started",
          payload: {
            stepRunId: ctx.step.id,
            sessionId: session.id,
            // The exact text this turn sends: an operator's queued guidance (#1854), the prompt, a
            // peer checkpoint block (#376) and any `prompt.pre` context (#1940). `agent.peer.delivered`
            // names the messages the block carried.
            promptHash: sha256(sent),
            // A prompt rendered with a brief is withheld whole: the brief's text, or any part of it a
            // template transformed, stays out of every public projection.
            // The preview is of the prompt before any `prompt.pre` context: hook text never reaches the
            // journal or a public projection, only its gate id and size below (#1940).
            promptPreview: revisionHandoff || brief ? "[REDACTED]" : prompt.slice(0, 400),
            followUp,
            // A gate's retry prompt (#1941) is withheld whole, like a brief: hook text never reaches
            // the journal or a public projection. Only its hash is recorded.
            ...(hookRetry ? { promptPreview: "[REDACTED]" } : {}),
            ...(forkable ? { forkPoint: session.forkPoint ?? null } : {}),
            ...(fileCheckpoint ? { fileCheckpoint } : {}),
            // What this turn was actually sent: a receipt only when these bytes hold the brief
            // (a follow-up prompt does not), never the text; its size in UTF-8 bytes is a count.
            ...(brief && prompt.includes(brief.text)
              ? {
                  memory: {
                    entries: [...brief.entries],
                    hash: brief.hash,
                    bytes: Buffer.byteLength(brief.text, "utf8"),
                  },
                }
              : {}),
            // Context `prompt.pre` gates added, by gate id and size: hook-provided, never its text.
            ...(hookContext.length ? { hookContext: hookContext.map((block) => ({ ...block })) } : {}),
          },
        })
        .catch(async (error: unknown) => {
          await giveBack();
          throw error;
        });

      // artifact-present mode: watch the host while the turn runs and cancel once every *required*
      // deliverable exists. With nothing required there is nothing to wait for (`[].every` is
      // vacuously true and would cancel on the first tick), so the step behaves like turn-end.
      const watched = spec.completion.mode === "artifact-present" ? deliverables.filter((d) => d.required) : [];
      const stopWatching =
        watched.length > 0
          ? watchForArtifacts(
              ctx.agents.resolve(spec.agent).host.fs,
              watched.map((d) => d.path),
              () => void session.cancel(),
              ctx.artifactWatchPollMs,
            )
          : undefined;
      let stopReason: string;
      let timedOut = false;
      let finalAnswer: string | undefined;
      try {
        if (followUp === 0 && revisionHandoff) await ctx.revisionInput!.beforeSend(revisionHandoff);
        const task = revisionHandoff ? prompt : await renderTask();
        const protectedValues = ctx.run.protectedValuesIn(task);
        const turnContext: TurnContext = {
          runId: ctx.run.id,
          stepRunId: ctx.step.id,
          delegationId: firstAttemptOf(ctx.run.state, ctx.step),
          nodeId: ctx.nodeId,
          attempt: ctx.step.attempt,
          followUp,
          // A revision handoff's prompt is its own (and may be redacted): a delegating session
          // gets the whole prompt then, never a task rendered without the revision.
          task,
          ...(protectedValues.length || ctx.run.holdsProtectedValue(sent) ? { sensitive: true } : {}),
          ...(protectedValues.length ? { protectedValues } : {}),
          deliverables: deliverables.map((d) => {
            const mediaType = binaryDeliverableType(d.spec, d.path);
            return {
              kind: d.kind,
              ...(d.name ? { name: d.name } : {}),
              path: d.path,
              required: d.required,
              ...(mediaType ? { mediaType } : {}),
            };
          }),
          ...(ctx.peerBridge ? { collaboration: ctx.peerBridge } : {}),
        };
        lastTurnContext = turnContext;
        const endLive = openLiveTurn(ctx, session);
        handedOver = true;
        const turn = await sendWithCheckpoint(
          peerClaim,
          () =>
            sendGuided(ctx, session.id, queuedGuidance, () =>
              session.prompt(sent, {
                signal: ctx.signal,
                timeoutMs,
                turn: turnContext,
                ...(fileCheckpoint ? { fileCheckpoint: fileCheckpoint.id } : {}),
                ...(spec.output ? { outputSchema: spec.output.schema } : {}),
              }),
            ),
          (result) => result.stopReason !== "cancelled",
        )
          .catch(async (error: unknown) => {
            if (followUp === 0 && revisionHandoff) await ctx.revisionInput!.uncertain(revisionHandoff);
            throw error;
          })
          // The live turn's end (a steer in flight settles first), then what the peer tools handed
          // out in the turn and the agent never acknowledged (#376, #1854).
          .finally(async () => {
            await endLive();
            await peers?.settleReceipts?.().catch(() => undefined);
          });
        if (peerClaim?.settled() === "confirmed") await recordPeerDelivery(ctx, session.id, peerClaim, "prompt");
        if (followUp === 0 && revisionHandoff) await ctx.revisionInput!.confirm(revisionHandoff);
        stopReason = turn.stopReason;
        timedOut = turn.timedOut === true;
        finalAnswer = turn.finalAnswer;
        await recorder.flush();
        await ctx.emit({
          type: "agent.turn.completed",
          payload: {
            stepRunId: ctx.step.id,
            sessionId: session.id,
            stopReason,
            durationMs: turn.durationMs,
            ...(forkable && turn.forkPoint !== undefined ? { forkPoint: turn.forkPoint } : {}),
          },
        });
      } catch (error) {
        await giveBack();
        throw error;
      } finally {
        stopWatching?.();
        await recorder.flush();
      }
      // The streamed appends run off an ACP callback, so a store that refused one says so
      // here rather than as an unhandled rejection (#268). The turn's own output is part of
      // the run's record: if it did not land, the step failed, retryably.
      const appendFailure = await recorder.drain();
      if (appendFailure !== undefined) {
        const described = describeError(appendFailure);
        return {
          kind: "failed",
          error: {
            code: "STORE_WRITE",
            message: `could not record agent output for step ${ctx.step.id} (${ctx.nodeId}): ${described.message}`,
            details: { stepRunId: ctx.step.id, nodeId: ctx.nodeId, sessionId: session.id, cause: described },
          },
        };
      }
      if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");

      // Messages that arrived while the turn ran get one more turn each, up to the node's bound
      // (#376), before the deliverables are collected. Not for a typed result, whose session's
      // every turn must answer in its shape, and not after a stop other than the turn's own end.
      while (peers && !spec.output && stopReason === "end_turn" && inboxTurnsTaken < peers.inboxTurns) {
        // An inbox turn is extra: with no turn left (#2443) the messages wait for the next prompt.
        if (ctx.turnLimit && !(await ctx.turnLimit.hasRoom())) break;
        const claim = await claimCheckpoint(peers);
        if (!claim) break;
        inboxTurnsTaken++;
        const queuedInboxGuidance = ctx.live?.takeQueued() ?? [];
        const inboxGuidance = queuedInboxGuidance.map((g) => g.text);
        // The same `prompt.pre` gate as every prompt (#1940), asked with this follow-up's index, on
        // the prompt as composed; a block sends nothing, gives the claim back untouched and fails
        // the step, not retried. Until the prompt is handed over, any failure gives it back too.
        let inbox: Awaited<ReturnType<typeof gateTurnPrompt>>;
        try {
          inbox = await gateTurnPrompt(ctx, followUp, inboxGuidance, {
            send: inboxTurnPrompt(claim),
            view: inboxTurnPrompt(claim, peerBlockPlaceholder(claim)),
          });
          if ("blocked" in inbox) {
            await claim.release(false).catch(() => undefined);
            ctx.live?.requeue(queuedInboxGuidance);
            return { kind: "failed", error: inbox.blocked, retryable: false };
          }
          await ctx.turnLimit?.take();
          await ctx.emit({
            type: "agent.turn.started",
            payload: {
              stepRunId: ctx.step.id,
              sessionId: session.id,
              // The exact text this turn sends, as for a main turn.
              promptHash: sha256(inbox.sent),
              promptPreview: "[peer messages]",
              followUp,
              // Where it starts, so a fork of the step "at end" still finds where its last turn ended.
              ...(forkable ? { forkPoint: session.forkPoint ?? null } : {}),
              ...(inbox.hookContext.length ? { hookContext: inbox.hookContext.map((block) => ({ ...block })) } : {}),
            },
          });
        } catch (error) {
          await claim.release(false).catch(() => undefined);
          ctx.live?.requeue(queuedInboxGuidance);
          throw error;
        }
        const inboxSent = inbox.sent;
        const endInboxLive = openLiveTurn(ctx, session);
        // The step's turn context too: a route that reports deliverables by it (Codex) needs it.
        const inboxTurn = await sendWithCheckpoint(
          claim,
          () =>
            sendGuided(ctx, session.id, queuedInboxGuidance, () =>
              session.prompt(inboxSent, {
                signal: ctx.signal,
                timeoutMs,
                ...(lastTurnContext ? { turn: lastTurnContext } : {}),
              }),
            ),
          (result) => result.stopReason !== "cancelled",
        ).finally(async () => {
          await endInboxLive();
          await peers.settleReceipts?.().catch(() => undefined);
        });
        if (claim.settled() === "confirmed") await recordPeerDelivery(ctx, session.id, claim, "inbox-turn");
        await recorder.flush();
        await ctx.emit({
          type: "agent.turn.completed",
          payload: {
            stepRunId: ctx.step.id,
            sessionId: session.id,
            stopReason: inboxTurn.stopReason,
            durationMs: inboxTurn.durationMs,
            ...(forkable && inboxTurn.forkPoint !== undefined ? { forkPoint: inboxTurn.forkPoint } : {}),
          },
        });
        stopReason = inboxTurn.stopReason;
        timedOut = inboxTurn.timedOut === true;
        if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
      }

      // A turn cut off at its time limit did not finish its work (#2671), and its answer is no typed
      // result. Any other step with required deliverables is judged by them, below: all there and
      // valid, it completes; else it gets its follow-ups, then fails ARTIFACT_MISSING.
      if (timedOut && (spec.output || !deliverables.some((d) => d.required)))
        return {
          kind: "failed",
          error: {
            code: "STEP_TIMEOUT",
            message: `step ${ctx.nodeId}: the agent's turn went over its time limit of ${timeoutMs} ms and was stopped before it finished`,
            details: { nodeId: ctx.nodeId, stopReason, timeoutMs },
          },
        };

      // Only a turn that ended normally hands in a typed result (#1137). Any other stop fails the
      // step before anything is collected or asked again, whatever answer came with it; a
      // refusal is the model's answer about the content, so the step is not tried again either.
      if (spec.output && stopReason !== "end_turn")
        return {
          kind: "failed",
          error: {
            code: "ARTIFACT_INVALID",
            message: `step ${ctx.nodeId}: the agent's turn ended with ${stopReason}, so its answer is not taken as the step's typed result`,
            details: { nodeId: ctx.nodeId, stopReason },
          },
          ...(stopReason === "refusal" ? { retryable: false } : {}),
        };

      const { artifacts, problems } = await collect(ctx, deliverables, inputs, session);
      // The `step.completing` gate (#1941): asked once Orrery's own checks pass, before the step
      // completes. A retry is the next follow-up within `maxFollowUps` (the gate fails the step when
      // none is left); a fail fails the step, not retried. `undefined`: go round again.
      const completing = async (done: Artifact[]): Promise<AgentTurnOutcome | undefined> => {
        if (!ctx.completionGate) return { kind: "completed", artifacts: done, stopReason };
        const gated = await ctx.completionGate({
          followUp,
          maxFollowUps: spec.completion.maxFollowUps,
          artifacts: done,
        });
        if (gated.kind === "continue") return { kind: "completed", artifacts: done, stopReason };
        if (gated.kind === "failed") return { kind: "failed", error: gated.error, retryable: false };
        // Never past the step's own bound, whatever the gate said: no follow-up left fails the step.
        if (followUp >= spec.completion.maxFollowUps)
          return {
            kind: "failed",
            error: {
              code: "HOOK_BLOCKED",
              message: `step.completing asked for another try, but the step has no follow-ups left (completion.maxFollowUps: ${spec.completion.maxFollowUps})`,
              details: { gates: [...gated.gates], followUp, maxFollowUps: spec.completion.maxFollowUps },
            },
            retryable: false,
          };
        prompt = deliverables.length ? `${gated.prompt}\n\n${renderDeliverablesBlock(deliverables)}` : gated.prompt;
        hookRetry = true;
        return undefined;
      };
      if (problems.length === 0) {
        if (!spec.output) {
          const settled = await completing(artifacts);
          if (settled) return settled;
          continue;
        }
        // The typed result (#1172). The driver asked for the shape; this checks what came back,
        // and an answer of another shape fails the step rather than being asked for again.
        const checked = checkStepOutput(spec.output.schema, finalAnswer);
        if ("problem" in checked)
          return {
            kind: "failed",
            error: {
              code: "ARTIFACT_INVALID",
              message: `step ${ctx.nodeId}: ${checked.problem}`,
              details: { nodeId: ctx.nodeId, stopReason },
            },
          };
        // What is stored is the run's redacted form (#336): a secret value the agent read is
        // replaced in the parsed answer, keys included, before it is serialized (`json`, #1137).
        // The check runs there, on exactly the bytes stored, so an answer that no longer matches
        // once redacted fails the step unrecorded.
        const output = spec.output;
        let recorded: Artifact;
        try {
          recorded = await ctx.recordArtifact(
            {
              kind: output.kind,
              name: output.name ?? ctx.nodeId,
              path: "",
              mediaType: "application/json",
              required: true,
            },
            JSON.stringify(checked.value, null, 2),
            {
              parents: inputs.map((i) => i.id),
              agentSessionId: session.id,
              agentId: session.agentId,
              json: checked.value,
              check: (stored) =>
                "problem" in checkStepOutput(output.schema, stored)
                  ? `step ${ctx.nodeId}: the agent's final answer holds a secret value of this run, and once ` +
                    `Orrery redacts it the answer no longer matches the output schema, so it is not recorded`
                  : undefined,
            },
          );
        } catch (error) {
          if (!(error instanceof OrreryError) || error.code !== "ARTIFACT_INVALID") throw error;
          return {
            kind: "failed",
            error: { code: "ARTIFACT_INVALID", message: error.message, details: { nodeId: ctx.nodeId, stopReason } },
          };
        }
        const settled = await completing([...artifacts, recorded]);
        if (settled) return settled;
        continue;
      }
      if (followUp === spec.completion.maxFollowUps) {
        return {
          kind: "failed",
          error: {
            code: "ARTIFACT_MISSING",
            message: `agent did not deliver required artifacts: ${problems.join("; ")}`,
            details: { problems, stopReason },
          },
        };
      }
      hookRetry = false;
      prompt = `Your previous turn ended (${stopReason}) but the following deliverables are missing or invalid:\n\n${problems.map((p) => `- ${p}`).join("\n")}\n\nPlease fix them now. Do not start unrelated work.\n\n${renderDeliverablesBlock(deliverables)}`;
    }
    throw new OrreryError("INTERNAL", "unreachable");
  } finally {
    unsubscribe();
    unobserve?.();
    await release();
  }
}

/** The agent session's review target for a step's `review` (#1176). */
export function codeReviewTarget(review: StepReview): CodeReviewTarget {
  switch (review.target) {
    case "uncommitted-changes":
      return { type: "uncommittedChanges" };
    case "base-branch":
      return { type: "baseBranch", branch: review.branch };
    case "commit":
      return { type: "commit", sha: review.sha, ...(review.title ? { title: review.title } : {}) };
  }
}

/**
 * Run a code review step (#1176): the agent's own review of `review`'s target, in a session of
 * the step's own that cannot write. No prompt is sent and nothing is asked again: the findings,
 * as the agent wrote them up, are recorded (redacted) as the step's artifact, and a review that
 * gave none fails the step.
 */
export async function runReviewTurn(
  ctx: StepContext,
  spec: { agent: AgentSelector; review: StepReview; completion: CompletionPolicy },
): Promise<AgentTurnOutcome> {
  const refuse = (message: string): AgentTurnOutcome => ({
    kind: "failed",
    error: { code: "NOT_SUPPORTED", message, details: { nodeId: ctx.nodeId } },
  });
  // A revision is delivered as part of a prompt, and a review sends none.
  if (ctx.revisionInput)
    return refuse(`step ${ctx.nodeId} is a code review step (review), which cannot take a revision`);
  const target = codeReviewTarget(spec.review);
  await ctx.turnLimit?.hold();
  // A review uses the agent's login as much as a prompt does: the workflow's usage hold applies (#1179).
  const held = await holdForUsage(ctx, spec.agent);
  if (held) return { kind: "failed", error: held, retryable: false };
  await ctx.emit({ type: "step.waiting", payload: { stepRunId: ctx.step.id, on: "agent-turn" } });
  const { session, release } = await ctx.openSession(spec.agent, { readOnly: true });
  const recorder = new UpdateRecorder(ctx, session.id, session.agentId);
  const unsubscribe = session.onUpdate(recorder.handle);
  const { agent } = ctx.agents.resolve(spec.agent);
  const timeoutMs = spec.completion.timeoutMs ?? agent.turnTimeoutMs;
  try {
    // A factory that opened a session at all opened it read-only; one that cannot review is refused here.
    if (session.codeReview !== true)
      return refuse(
        `step ${ctx.nodeId} is a code review step (review), but agent ${agent.id}'s session cannot run ` +
          `one; only the codex-app-server driver can`,
      );
    if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
    const described = `code review: ${JSON.stringify(target)}`;
    await ctx.turnLimit?.take();
    await ctx.emit({
      type: "agent.turn.started",
      payload: {
        stepRunId: ctx.step.id,
        sessionId: session.id,
        promptHash: sha256(described),
        promptPreview: described,
        followUp: 0,
      },
    });
    let turn: Awaited<ReturnType<AgentSession["prompt"]>>;
    try {
      turn = await session.prompt("", {
        signal: ctx.signal,
        timeoutMs,
        review: target,
        turn: {
          runId: ctx.run.id,
          stepRunId: ctx.step.id,
          delegationId: firstAttemptOf(ctx.run.state, ctx.step),
          nodeId: ctx.nodeId,
          attempt: ctx.step.attempt,
          followUp: 0,
          task: described,
          deliverables: [],
        },
      });
      await recorder.flush();
      await ctx.emit({
        type: "agent.turn.completed",
        payload: {
          stepRunId: ctx.step.id,
          sessionId: session.id,
          stopReason: turn.stopReason,
          durationMs: turn.durationMs,
        },
      });
    } finally {
      await recorder.flush();
    }
    const appendFailure = await recorder.drain();
    if (appendFailure !== undefined) {
      const failure = describeError(appendFailure);
      return {
        kind: "failed",
        error: {
          code: "STORE_WRITE",
          message: `could not record agent output for step ${ctx.step.id} (${ctx.nodeId}): ${failure.message}`,
          details: { stepRunId: ctx.step.id, nodeId: ctx.nodeId, sessionId: session.id, cause: failure },
        },
      };
    }
    if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
    const stopReason = turn.stopReason;
    const findings = turn.finalAnswer;
    if (stopReason !== "end_turn" || findings === undefined || !findings.trim())
      return {
        kind: "failed",
        error: {
          code: "ARTIFACT_MISSING",
          message: `step ${ctx.nodeId}: the code review ended (${stopReason}) without its findings`,
          details: { nodeId: ctx.nodeId, stopReason },
        },
      };
    // Stored in the run's redacted form (#336), as every agent output is.
    const recorded = await ctx.recordArtifact(
      {
        kind: spec.review.kind,
        name: spec.review.name ?? ctx.nodeId,
        path: "",
        mediaType: "text/markdown",
        required: true,
      },
      findings,
      { parents: [], agentSessionId: session.id, agentId: session.agentId },
    );
    return { kind: "completed", artifacts: [recorded], stopReason };
  } finally {
    unsubscribe();
    await release();
  }
}

/**
 * Run a command step (#1180): `command.run` in the agent's own sandbox, without a model turn,
 * once Orrery's policy (or a person it asks) allows it. Its exit code and output are recorded,
 * redacted, as the step's JSON artifact; a command not allowed fails the step unrun, and one
 * that exits non-zero fails it after its output is recorded.
 */
export async function runCommandStep(
  ctx: StepContext,
  spec: {
    agent: AgentSelector;
    command: StepCommand;
    completion: CompletionPolicy;
    /**
     * Trusted engine code only (a feedback trigger's prepare and verify steps, #1852): a grant
     * for exactly `command.run` in this run, re-checked by `confirm` just before it runs, in
     * place of a config allow rule. An ordinary command step never has one.
     */
    trusted?: { source: string; confirm(): Promise<boolean>; run?: TrustedCommandGrant["run"] };
    /**
     * Trusted engine code only (#1852): the checkout the command runs in, in place of the run's
     * own (a session of its own is opened there, never a pooled one).
     */
    workspace?: Workspace;
    /**
     * Trusted engine code only (#1852): fields to record with the command's result, read once the
     * command has exited (a feedback verify check's exact argv and the tree it checked).
     */
    receipt?: () => Promise<Record<string, unknown>>;
  },
): Promise<AgentTurnOutcome> {
  const fail = (code: string, message: string, details: Record<string, unknown> = {}): AgentTurnOutcome => ({
    kind: "failed",
    error: { code, message, details: { nodeId: ctx.nodeId, ...details } },
  });
  // A revision is delivered as part of a prompt, and a command step sends none.
  if (ctx.revisionInput)
    return fail("NOT_SUPPORTED", `step ${ctx.nodeId} is a command step (command), which cannot take a revision`);
  await ctx.emit({ type: "step.waiting", payload: { stepRunId: ctx.step.id, on: "agent-turn" } });
  const { session, release } = await ctx.openSession(
    spec.agent,
    spec.workspace ? { workspace: spec.workspace } : undefined,
  );
  const recorder = new UpdateRecorder(ctx, session.id, session.agentId);
  const unsubscribe = session.onUpdate(recorder.handle);
  const { agent } = ctx.agents.resolve(spec.agent);
  const timeoutMs = spec.completion.timeoutMs ?? agent.turnTimeoutMs;
  const trusted = spec.trusted;
  try {
    if (!session.runCommand)
      return fail(
        "NOT_SUPPORTED",
        `step ${ctx.nodeId} is a command step (command), but agent ${agent.id}'s session cannot run one; ` +
          `only the codex-app-server driver can`,
        { agentId: agent.id },
      );
    if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
    const line = spec.command.run.join(" ");
    await ctx.emit({
      type: "agent.turn.started",
      payload: {
        stepRunId: ctx.step.id,
        sessionId: session.id,
        promptHash: sha256(`command: ${JSON.stringify(spec.command.run)}`),
        promptPreview: `command: ${line}`.slice(0, 400),
        followUp: 0,
      },
    });
    let result: Awaited<ReturnType<NonNullable<AgentSession["runCommand"]>>>;
    const commandStarted = ctx.clock.now();
    try {
      result = await session.runCommand(spec.command.run, {
        signal: ctx.signal,
        ...(timeoutMs ? { timeoutMs } : {}),
        ...(trusted
          ? {
              trustedStep: {
                runId: ctx.run.id,
                argv: [...spec.command.run],
                source: trusted.source,
                confirm: () => trusted.confirm(),
                // The runner trusted code bound the command's inputs with (#2150), if any.
                ...(trusted.run ? { run: trusted.run } : {}),
              },
            }
          : {}),
        turn: {
          runId: ctx.run.id,
          stepRunId: ctx.step.id,
          delegationId: firstAttemptOf(ctx.run.state, ctx.step),
          nodeId: ctx.nodeId,
          attempt: ctx.step.attempt,
          followUp: 0,
          task: `command: ${line}`,
          deliverables: [],
        },
      });
    } catch (error) {
      // A stopped command: the step's record says whether Codex confirmed it ended, or whether
      // it may still be running (#1180), before the cancel goes on.
      if (error instanceof OrreryError && error.code === "CANCELLED" && error.details?.["cancel"] !== undefined) {
        await recorder.flush();
        await ctx.emit({
          type: "agent.turn.completed",
          payload: {
            stepRunId: ctx.step.id,
            sessionId: session.id,
            stopReason: error.details["cancel"] === "confirmed" ? "cancelled" : "cancelled:unconfirmed",
            durationMs: ctx.clock.now() - commandStarted,
          },
        });
      }
      throw error;
    } finally {
      await recorder.flush();
    }
    await ctx.emit({
      type: "agent.turn.completed",
      payload: {
        stepRunId: ctx.step.id,
        sessionId: session.id,
        stopReason: result.outcome === "ran" ? "end_turn" : "refusal",
        durationMs: result.durationMs,
      },
    });
    const appendFailure = await recorder.drain();
    if (appendFailure !== undefined) {
      const failure = describeError(appendFailure);
      return fail(
        "STORE_WRITE",
        `could not record agent output for step ${ctx.step.id} (${ctx.nodeId}): ${failure.message}`,
        { stepRunId: ctx.step.id, sessionId: session.id, cause: failure },
      );
    }
    if (ctx.signal.aborted) throw new OrreryError("CANCELLED", "cancelled");
    if (result.outcome === "denied")
      return fail(
        "COMMAND_DENIED",
        `step ${ctx.nodeId}: the command was not allowed (${result.decision}), so it did not run`,
        {
          decision: result.decision,
        },
      );
    // Stored in the run's redacted form (#336), as every agent output is.
    const recorded = await ctx.recordArtifact(
      {
        kind: spec.command.kind,
        name: spec.command.name ?? ctx.nodeId,
        path: "",
        mediaType: "application/json",
        required: true,
      },
      JSON.stringify(
        {
          ...(spec.receipt ? await spec.receipt() : {}),
          exitCode: result.exitCode,
          stdout: result.stdout,
          stderr: result.stderr,
        },
        null,
        2,
      ),
      { parents: [], agentSessionId: session.id, agentId: session.agentId },
    );
    if (result.exitCode !== 0)
      return fail("COMMAND_FAILED", `step ${ctx.nodeId}: the command exited with ${result.exitCode}`, {
        exitCode: result.exitCode,
        artifactId: recorded.id,
      });
    return { kind: "completed", artifacts: [recorded], stopReason: "end_turn" };
  } finally {
    unsubscribe();
    await release();
  }
}

export const agentExecutor: NodeExecutor<AgentNode> = {
  type: "agent",
  async execute(ctx): Promise<StepOutcome> {
    const n = ctx.node;
    if (n.command) {
      const ran = await runCommandStep(ctx, { agent: n.agent, command: n.command, completion: n.completion });
      // A command that ran may have changed the workspace, so a failed command step is not run again.
      if (ran.kind === "failed") return failed(ran.error.code, ran.error.message, ran.error.details, false);
      return completed({ artifactIds: ran.artifacts.map((a) => a.id), data: { stopReason: ran.stopReason } });
    }
    if (n.review) {
      const reviewed = await runReviewTurn(ctx, { agent: n.agent, review: n.review, completion: n.completion });
      if (reviewed.kind === "failed")
        return failed(
          reviewed.error.code,
          reviewed.error.message,
          reviewed.error.details,
          reviewed.error.code !== "NOT_SUPPORTED" && reviewed.retryable !== false,
        );
      return completed({
        artifactIds: reviewed.artifacts.map((a) => a.id),
        data: { stopReason: reviewed.stopReason },
      });
    }
    // A fork (#1140) works in its own checkout: its deliverables are planned and read there too.
    let fork: StepFork | undefined;
    if (n.fork) {
      if (!ctx.prepareFork) return failed("NOT_SUPPORTED", `step ${ctx.nodeId} cannot fork a session here`, {}, false);
      fork = await ctx.prepareFork(n.fork);
    }
    let subagents: OpenSessionSubagent[] | undefined;
    if (n.subagents?.length) {
      if (!ctx.resolveSubagents)
        return failed("NOT_SUPPORTED", `step ${ctx.nodeId} cannot give its agent subagents here`, {}, false);
      subagents = ctx.resolveSubagents(n.subagents);
    }
    const turn = await runAgentTurn(fork ? { ...ctx, workspace: fork.workspace } : ctx, {
      ...(fork ? { fork } : {}),
      ...(subagents ? { subagents } : {}),
      agent: n.agent,
      ...(n.template ? { template: n.template } : {}),
      ...(n.prompt ? { prompt: n.prompt } : {}),
      inputs: n.inputs,
      produces: n.produces,
      completion: n.completion,
      vars: await evaluateVars(n.vars, (expr) => ctx.evaluate(expr)),
      ...(n.output ? { output: n.output } : {}),
    });
    if (turn.kind === "failed")
      return failed(turn.error.code, turn.error.message, turn.error.details, turn.retryable !== false);
    return completed({ artifactIds: turn.artifacts.map((a) => a.id), data: { stopReason: turn.stopReason } });
  },
};

/**
 * The step run of this visit's first attempt: what names one logical delegation (#883) across
 * the step's retries. A visit's attempts are the earlier step runs of the same node with
 * descending attempt numbers; steps of other nodes (parallel branches) may sit between them.
 * A later visit through a back-edge starts again at attempt 1 and so names a new delegation.
 */
export function firstAttemptOf(
  state: {
    stepOrder: readonly string[];
    steps: Readonly<Record<string, { nodeId: string; attempt: number } | undefined>>;
  },
  step: { id: string; nodeId: string; attempt: number },
): string {
  let first = step.id;
  let want = step.attempt - 1;
  const order = state.stepOrder;
  for (let i = order.indexOf(step.id) - 1; i >= 0 && want >= 1; i--) {
    const prev = state.steps[order[i]!];
    if (!prev || prev.nodeId !== step.nodeId) continue;
    if (prev.attempt !== want) break;
    first = order[i]!;
    want--;
  }
  return first;
}

/**
 * Opens live delivery (#1854) for the turn being sent, once the session reports it under way, so
 * a steer never races the prompt. Returns the turn's end, which waits for a steer in flight.
 */
function openLiveTurn(ctx: StepContext, session: AgentSession): () => Promise<void> {
  const live = ctx.live;
  if (!live) return () => Promise.resolve();
  const turnId = randomUUID();
  let end: (() => Promise<void>) | undefined;
  const steered = (entry: LiveAuditEntry) => {
    if (!entry.participantId) return;
    ctx
      .emit({
        type: "agent.peer.delivered",
        payload: {
          stepRunId: ctx.step.id,
          sessionId: session.id,
          participantId: entry.participantId,
          mode: "steer",
          messageIds: entry.messageIds.slice(0, 64),
          redeliveries: entry.redeliveries ?? 0,
        },
      })
      .catch(() => undefined);
  };
  const off = session.onUpdate(() => {
    end ??= live.turn(session, turnId, steered);
  });
  return async () => {
    off();
    await end?.();
  };
}

/**
 * Sends a prompt that carries a person's guidance (#1888) and records, for each piece, only what
 * the send's own boundary shows (`agent.session.controlled` `guidance`, with its approver and
 * route, never the words):
 *
 * - `sent` once the prompt's turn completed as its answer (any stop but `cancelled`): the session
 *   took the prompt and answered it.
 * - `unconfirmed` when the turn was cancelled, or the send failed after the prompt may have reached
 *   the session (`promptMayHaveReached`): it may or may not have been read, and is never re-sent.
 * - Put back (`requeue`) when Orrery says the prompt was never sent, so the step's let-go logs it
 *   `dropped`.
 *
 * Nothing is recorded before the send. A record that fails is skipped, not retried: a piece with no
 * outcome is read as unconfirmed by whoever follows it, never as sent.
 */
async function sendGuided<T extends { stopReason: string }>(
  ctx: StepContext,
  sessionId: string,
  items: readonly QueuedGuidance[],
  send: () => Promise<T>,
): Promise<T> {
  let result: T;
  try {
    result = await send();
  } catch (error) {
    if (promptMayHaveReached(error)) await recordGuidance(ctx, sessionId, items, "unconfirmed");
    else ctx.live?.requeue(items);
    throw error;
  }
  await recordGuidance(ctx, sessionId, items, result.stopReason === "cancelled" ? "unconfirmed" : "sent");
  return result;
}

async function recordGuidance(
  ctx: StepContext,
  sessionId: string,
  items: readonly QueuedGuidance[],
  guidance: "sent" | "unconfirmed",
): Promise<void> {
  for (const item of items)
    await ctx
      .emit({
        type: "agent.session.controlled",
        payload: {
          stepRunId: ctx.step.id,
          sessionId,
          control: "steer",
          record: guidance === "sent" ? GUIDANCE_SENT_RECORD : GUIDANCE_UNCONFIRMED_RECORD,
          guidance,
          ...(item.actor ? { actor: item.actor } : {}),
          ...(item.route ? { route: item.route } : {}),
        },
      })
      .catch(() => undefined);
}

/** `agent.peer.delivered` (#376): what was handed to the step's agent, by id and count only. */
async function recordPeerDelivery(
  ctx: StepContext,
  sessionId: string,
  claim: CheckpointClaim,
  mode: "prompt" | "inbox-turn",
): Promise<void> {
  await ctx.emit({
    type: "agent.peer.delivered",
    payload: {
      stepRunId: ctx.step.id,
      sessionId,
      participantId: claim.caller.participantId,
      mode,
      messageIds: claim.messages.map((m) => m.messageId).slice(0, 64),
      redeliveries: claim.messages.filter((m) => m.redelivery).length,
    },
  });
}
