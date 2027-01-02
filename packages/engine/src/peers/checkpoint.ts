/**
 * Checkpoint delivery of peer messages (#376, ADR 0013 "Checkpoint delivery"; experimental flag
 * `peer-collaboration`): how a participant receives at prompt boundaries, on every route, and the
 * only way in `checkpoint` mode.
 *
 * - **Before a prompt.** `claimCheckpoint` claims the participant's waiting messages (bounded by
 *   count and bytes) and frames them as one block under the fixed notice, each with its verified
 *   sender, id and age. The caller appends the block to the prompt it is about to send. With a
 *   `prompt.pre` gate (#1940) the claim comes first and the gate sees `peerBlockPlaceholder` in
 *   place of the block; a prompt the gate blocks is not sent and its claim is released untouched.
 * - **Confirmation order** (as revision delivery's): the claim is recorded first, then the prompt
 *   is sent, then the claim is confirmed (`received`) when that prompt's turn completes, and only
 *   when it completed as the driver's own answer to it (not `cancelled`: a route may resolve a
 *   cancelled turn without having sent anything). Session updates are not bound to a turn, so
 *   none of them confirms a claim. A prompt Orrery refused before sending
 *   (`details.promptSent === false`) releases the claim untouched; every other failure, and a
 *   cancelled turn, releases it as possibly delivered, so the message comes back marked as a
 *   possible duplicate.
 * - **Settling never fails a turn.** The turn's work stands whatever the mailbox says. A confirm
 *   or release that fails (a store error, or a claim that lapsed because the turn outlived the
 *   scope's `claimTtlMs`) leaves the claim to lapse at its deadline, which hands the message back
 *   marked as a possible duplicate: the safe outcome. A failed attempt is not remembered, so a
 *   later call tries again. Claims cannot be renewed yet, so a scope whose turns routinely run
 *   longer than `claimTtlMs` sees its checkpoint messages come back as possible repeats.
 * - **Not for a delegated step.** Its session sends the step's task to another daemon, not the
 *   prompt text, so a block appended to the prompt never leaves; the caller does not claim for it.
 * - **Never mid-turn.** Nothing here prompts a session; the caller sends only between turns, so a
 *   message that arrives during a turn waits (`pending`, the participant `busy`).
 * - **Inbox turns.** `inboxTurnPrompt` is the prompt of one extra turn that carries messages that
 *   arrived during the step's last turn, up to the node's `inboxTurns` per attempt.
 *
 * Nothing here needs a workflow step: a session that is not one (a daemon-level coordinator's) can
 * claim, frame and confirm the same way and keep its one active prompt.
 */
import { OrreryError, type PeerCaller, type PeerHandedMessage, type PeerLimits, type PeerService } from "@orrery/core";
import { PEER_MESSAGE_NOTICE } from "@orrery/agents";

/** A step's participant for checkpoint delivery, as the engine binds it (workstream A's seam fills it). */
export interface StepPeerDelivery {
  readonly service: PeerService;
  /** The participant's current generation; undefined once the step let go of it. Read at every claim. */
  readonly caller: () => PeerCaller | undefined;
  /** The node may `receive`. False: nothing is ever claimed for it, so its prompts go as they are. Default true. */
  readonly receives?: boolean;
  /** Extra inbox turns the node allows per attempt (`collaboration.inboxTurns`; 0 is off). */
  readonly inboxTurns: number;
  readonly limits: Pick<PeerLimits, "maxBatchMessages" | "maxBatchBytes">;
  /** Milliseconds since the epoch, for a message's age. Default `Date.now`. */
  readonly now?: () => number;
  /**
   * The session's peer tools' turn-end receipt boundary (`PeerSessionTools.settleReceipts`): what
   * `inbox_read` handed out and the agent never acknowledged goes back as possibly delivered.
   * Called after every turn; absent on a session without the tools.
   */
  readonly settleReceipts?: () => Promise<void>;
}

/** How a batch reached the session, for `agent.peer.delivered`. */
export type CheckpointMode = "prompt" | "inbox-turn";

/** One claimed batch, framed, with its settlement. */
export interface CheckpointClaim {
  readonly claimId: string;
  readonly caller: PeerCaller;
  readonly messages: readonly PeerHandedMessage[];
  /** The framed block to append to the prompt. */
  readonly block: string;
  /** Pending deliveries left after this batch. */
  readonly remaining: number;
  /** `received`: the agent took the turn that carried it. A no-op once settled; a failure may be retried. */
  confirm(): Promise<void>;
  /** Back to `pending`, marked a possible duplicate when `mayHaveReached`. A no-op once settled. */
  release(mayHaveReached: boolean): Promise<void>;
  readonly settled: () => "confirmed" | "released" | undefined;
}

const MINUTE = 60_000;

function age(createdAt: string, now: number): string {
  const ms = Math.max(0, now - Date.parse(createdAt));
  if (!Number.isFinite(ms) || ms < MINUTE) return "less than a minute ago";
  const minutes = Math.floor(ms / MINUTE);
  if (minutes < 60) return `${minutes} min ago`;
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min ago`;
}

/** Every line break a reader may take as one, and control characters other than tab. */
const LINE_BREAKS = /\r\n|\r|\n|\u2028|\u2029|\u0085/;
// eslint-disable-next-line no-control-regex -- the point is to find them
const CONTROLS = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g;

/** A body as framed lines: split at every line break, control characters made visible. */
export function frameLines(body: string): string[] {
  return body.split(LINE_BREAKS).map((line) => line.replace(CONTROLS, "\uFFFD"));
}

/** At most this many characters of one metadata field (a label, a role, an id) in the frame. */
const META_MAX = 120;

/**
 * A metadata field (sender label and role, ids, artifact ids) as one control-safe line: a
 * verified identity does not make its display string safe to print inside the frame, so line
 * breaks and control characters become U+FFFD and it is cut to a bounded length.
 */
export function frameMeta(value: string): string {
  const one = frameLines(value).join("\uFFFD");
  return one.length > META_MAX ? `${one.slice(0, META_MAX - 1)}\u2026` : one;
}

/**
 * The framed block: the fixed notice, then each message with its verified sender, id and age.
 * The body is set apart so it cannot pass for Orrery's own text; a body that tries to close the
 * frame only adds text inside it.
 */
export function peerCheckpointBlock(messages: readonly PeerHandedMessage[], now: number = Date.now()): string {
  const lines = ["--- Messages from other agents (Orrery peer collaboration) ---", PEER_MESSAGE_NOTICE, ""];
  for (const m of messages) {
    const from =
      `${frameMeta(m.sender.label)}${m.sender.role ? ` (${frameMeta(m.sender.role)})` : ""}, ` +
      `id ${frameMeta(m.sender.participantId)}`;
    lines.push(
      `Message ${frameMeta(m.messageId)} from ${from}, ${frameMeta(m.kind)}, sent ${age(m.createdAt, now)}` +
        (m.inReplyTo ? `, in reply to ${frameMeta(m.inReplyTo)}` : "") +
        (m.redelivery ? " (possibly a repeat of a message you already saw)" : "") +
        ":",
    );
    for (const line of frameLines(m.body)) lines.push(`| ${line}`);
    if (m.artifactRefs.length)
      lines.push(`Artifacts referenced: ${m.artifactRefs.map((r) => frameMeta(r.artifactId)).join(", ")}`);
    if (m.droppedRefs > 0) lines.push(`(${m.droppedRefs} artifact reference(s) withheld: not visible to this step)`);
    lines.push("");
  }
  lines.push("--- End of messages from other agents ---");
  return lines.join("\n");
}

/**
 * Whether `caller`'s participant was closed because its owner lost `peers.use` (#1856). A refused
 * operation closes the participant as `revoked` before it is refused, so a claim that failed
 * because of revocation finds it so.
 */
async function revokedMidStep(service: PeerService, caller: PeerCaller): Promise<boolean> {
  const snapshots = await service.participants(caller.scopeId).catch(() => []);
  const participant = snapshots.find((s) => s.participant.participantId === caller.participantId)?.participant;
  return participant?.state === "closed" && participant.closeReason === "revoked";
}

/**
 * Claims the participant's waiting messages for a prompt; undefined when nothing waits, it has none,
 * or its node may not `receive` (the service would refuse the claim, and fail the step with it).
 *
 * A participant revoked while its step runs (its owner lost `peers.use`; #1856) has nothing more to
 * be delivered: the claim is refused (`PEER_CLOSED`, or `PEER_FORBIDDEN` for the call that found
 * the grant gone), nothing is handed over, and this answers undefined, so the step goes on without
 * peer messages as its agent's own peer tool calls already do. Any other refusal still fails the
 * step.
 */
export async function claimCheckpoint(delivery: StepPeerDelivery): Promise<CheckpointClaim | undefined> {
  if (delivery.receives === false) return undefined;
  const caller = delivery.caller();
  if (!caller) return undefined;
  let batch: Awaited<ReturnType<PeerService["claim"]>>;
  try {
    batch = await delivery.service.claim(caller, {
      via: "checkpoint",
      maxMessages: delivery.limits.maxBatchMessages,
      maxBytes: delivery.limits.maxBatchBytes,
    });
  } catch (error) {
    if (
      error instanceof OrreryError &&
      (error.code === "PEER_CLOSED" || error.code === "PEER_FORBIDDEN") &&
      (await revokedMidStep(delivery.service, caller))
    )
      return undefined;
    throw error;
  }
  if (!batch.claimId) return undefined;
  const claimId = batch.claimId;
  if (batch.messages.length === 0) {
    // Nothing to carry: give the (empty) claim back at once rather than leave it to lapse.
    await delivery.service.release(caller, claimId, { mayHaveReached: false }).catch(() => undefined);
    return undefined;
  }
  let state: "confirmed" | "released" | undefined;
  let settling: Promise<void> | undefined;
  const settle = (next: "confirmed" | "released", run: () => Promise<void>): Promise<void> => {
    if (state) return Promise.resolve();
    if (settling) return settling;
    // A failed attempt is forgotten, so the next call tries again.
    settling = run().then(
      () => {
        state = next;
      },
      (error: unknown) => {
        settling = undefined;
        throw error;
      },
    );
    return settling;
  };
  return {
    claimId,
    caller,
    messages: batch.messages,
    block: peerCheckpointBlock(batch.messages, (delivery.now ?? Date.now)()),
    remaining: batch.remaining,
    confirm: () => settle("confirmed", () => delivery.service.confirm(caller, claimId)),
    release: (mayHaveReached) =>
      settle("released", () => delivery.service.release(caller, claimId, { mayHaveReached })),
    settled: () => state,
  };
}

/**
 * Whether a failed prompt may have reached the agent. Only a refusal that says Orrery did not
 * send it (`details.promptSent === false`) is taken as not; an error code alone (`RUN_STATE`,
 * `NOT_SUPPORTED`, a cancel) does not establish that, so every other failure may have.
 */
export function promptMayHaveReached(error: unknown): boolean {
  if (!(error instanceof OrreryError)) return true;
  const details = error.details as { promptSent?: unknown } | undefined;
  return details?.promptSent !== false;
}

/**
 * Sends one prompt that carries `claim` (or none), in the confirmation order: confirmed once that
 * prompt's turn completed as its answer (`taken`, default: any answer; a step passes "not
 * `cancelled`"); otherwise released, as possibly delivered unless Orrery said it never sent the
 * prompt. Settling never throws: the turn's own result or error is what the caller gets, and
 * `claim.settled()` says how the claim ended (undefined: it is left to lapse).
 */
export async function sendWithCheckpoint<T>(
  claim: CheckpointClaim | undefined,
  send: () => Promise<T>,
  taken: (result: T) => boolean = () => true,
): Promise<T> {
  if (!claim) return send();
  let result: T;
  try {
    result = await send();
  } catch (error) {
    if (claim.settled() === undefined) await claim.release(promptMayHaveReached(error)).catch(() => undefined);
    throw error;
  }
  if (taken(result)) await claim.confirm().catch(() => undefined);
  else await claim.release(true).catch(() => undefined);
  return result;
}

/**
 * What a `prompt.pre` gate sees in place of a claimed block (#1940, #376): how many peer messages
 * the prompt carries there, never their bodies, senders or ids. Peer message text stays out of
 * every hook payload, `payload: full` included.
 */
export function peerBlockPlaceholder(claim: Pick<CheckpointClaim, "messages">): string {
  const n = claim.messages.length;
  return `[Orrery: ${n} message${n === 1 ? "" : "s"} from other agents here, withheld from hooks]`;
}

/**
 * The prompt of an inbox turn: the messages, and what the agent is asked to do with them. `block`
 * is what stands for the messages: the claim's framed block (default), or for a gate's view of
 * the prompt `peerBlockPlaceholder`.
 */
export function inboxTurnPrompt(claim: CheckpointClaim, block: string = claim.block): string {
  return [
    "While your last turn ran, other agents working on this request sent you the messages below.",
    "Read them. If one bears on your task, act on it or answer it; if none does, say so briefly and stop.",
    "Your deliverables from the last turn still stand unless you change them.",
    "",
    block,
  ].join("\n");
}
