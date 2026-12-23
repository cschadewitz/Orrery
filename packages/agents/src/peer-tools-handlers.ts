/**
 * The peer tools' handlers over `PeerService` (#376, ADR 0013 "Peer tools"; experimental flag
 * `peer-collaboration`): the one implementation of `PeerToolHandlers` that every route adapts,
 * the ACP relay's `orrery-peers` server, the Claude Agent SDK's in-process `orrery` server and
 * Codex app-server's `orrery` dynamic tools alike, so their rules cannot drift.
 *
 * - The caller is the binding the engine gave the call, never anything in the arguments. With no
 *   binding the call is refused as `notParticipant`; outside a live turn as `noTurn`.
 * - Every refusal is a fixed text (`peerRefusal`), chosen by the service's typed code alone. An
 *   error that is not a peer refusal answers `failed`: its message never reaches the agent.
 * - `inbox_read` claims a batch and answers with it and a fresh `receipt`, but does not confirm
 *   it: an answer handed out can still be lost on its way. The batch counts as `received` only
 *   when the agent passes that answer's receipt to `inbox_ack`. A batch nobody receipted goes back
 *   as possibly delivered at the turn's end (`settleReceipts`) or at its claim's deadline. A call
 *   that ended before its answer was formed releases the claim untouched.
 * - `peer_send` without a key uses `derivedPeerIdempotencyKey` from the route's tool-call id. Where
 *   the route supplies a stable id for one tool call (the agent's own), a repeated transport call
 *   of it cannot send twice; where it mints one per call (the relay), the key does not dedup.
 */
import { randomBytes } from "node:crypto";
import {
  derivedPeerIdempotencyKey,
  isPeerErrorCode,
  OrreryError,
  PEER_LIMIT_DEFAULTS,
  type PeerCaller,
  type PeerHandedMessage,
  type PeerLimitName,
  type PeerLimits,
  type PeerService,
} from "@orrery/core";
import {
  PEER_MESSAGE_NOTICE,
  PEER_TOOL_REFUSALS,
  peerRefusal,
  type PeerInboxMessage,
  type PeerToolBinding,
  type PeerToolCallContext,
  type PeerToolHandlers,
  type PeerToolOutcome,
  type PeerToolRefusal,
} from "./peer-tools.js";

export interface PeerToolHandlerOptions {
  /** The participant's effective limits (`inboxWaitDefaultMs`, `maxBatchMessages`, `maxBatchBytes`). */
  limits?: Pick<PeerLimits, "inboxWaitDefaultMs" | "inboxWaitMaxMs" | "maxBatchMessages" | "maxBatchBytes">;
  /**
   * Whether a `steer` request can be tried in the recipient's running turn (#1854). Absent: never,
   * and `peer_send` says `not-available` for every steer request.
   */
  steerAvailable?: (binding: PeerToolBinding) => boolean;
  /** Told of every call's outcome, for the step's record. Ids and codes only, never bodies. */
  onOutcome?: (outcome: PeerToolCallRecord) => void;
}

/** One call as the step records it. Never a body. */
export interface PeerToolCallRecord {
  readonly tool: keyof PeerToolHandlers;
  readonly participantId?: string;
  readonly outcome: "ok" | "refused";
  readonly code?: PeerToolRefusal["code"];
  /** The messages the call sent, handed over or acknowledged. */
  readonly messageIds?: readonly string[];
}

const ok = <T>(value: T) => ({ refused: false as const, value });

/** The refusal for whatever the service threw: its peer code, or `failed` for anything else. */
export function peerToolRefusalFor(error: unknown): PeerToolRefusal {
  if (error instanceof OrreryError && isPeerErrorCode(error.code)) {
    const limit = (error.details as { limit?: unknown } | undefined)?.limit;
    return peerRefusal(error.code, typeof limit === "string" ? (limit as PeerLimitName) : undefined);
  }
  return { refused: true, code: "PEER_UNAVAILABLE", text: PEER_TOOL_REFUSALS.failed };
}

/** A handed message as `inbox_read` shows it: the verified sender, framed under the fixed notice. */
export function peerInboxMessage(m: PeerHandedMessage): PeerInboxMessage {
  return {
    message_id: m.messageId,
    from: { id: m.sender.participantId, label: m.sender.label, ...(m.sender.role ? { role: m.sender.role } : {}) },
    kind: m.kind,
    priority: m.priority,
    sent_at: m.createdAt,
    ...(m.inReplyTo ? { in_reply_to: m.inReplyTo } : {}),
    ...(m.threadId ? { thread_id: m.threadId } : {}),
    body: m.body,
    artifact_refs: m.artifactRefs.map((ref) => ref.artifactId),
    ...(m.droppedRefs > 0 ? { refs_withheld: m.droppedRefs } : {}),
    ...(m.redelivery ? { redelivery: true } : {}),
  };
}

/**
 * The five peer tools over `service`, and the receipt boundary for what `inbox_read` handed out.
 * A tool's answer can be lost between Orrery and the agent (the relay, a dropped connection, a
 * turn that ended), so returning it is not receipt. Knowing a message id is not receipt either:
 * the agent may have it from an earlier answer that carried the same message. So each answer that
 * hands a batch over carries its own unguessable `receipt`, kept for the caller's enrolled
 * generation alone. The batch is confirmed (`received`) only when `inbox_ack` passes that receipt,
 * once. Whatever is still open when the turn ends is released as possibly delivered
 * (`settleReceipts`) and comes back marked as a possible repeat; a claim nobody settles lapses at
 * its deadline, with the same mark.
 */
export interface PeerToolHandlersWithReceipts extends PeerToolHandlers {
  /** The turn of `binding`'s session ended: release its open `inbox_read` batches as possibly delivered. */
  settleReceipts(binding: Pick<PeerToolBinding, "scopeId" | "participantId" | "generation">): Promise<void>;
}

/** The five peer tools over `service`, with the receipt boundary above. */
export function peerToolHandlers(
  service: PeerService,
  options: PeerToolHandlerOptions = {},
): PeerToolHandlersWithReceipts {
  const limits = options.limits ?? PEER_LIMIT_DEFAULTS;
  /** `inbox_read` batches handed out and not yet received, by caller generation: receipt → claim id. */
  const open = new Map<string, Map<string, string>>();
  const keyOf = (c: Pick<PeerCaller, "scopeId" | "participantId" | "generation">) =>
    `${c.scopeId}\u0000${c.participantId}\u0000${c.generation}`;
  /** The verified caller, or the refusal for a call that has none or is outside a live turn. */
  const callerOf = (context: PeerToolCallContext): PeerCaller | PeerToolRefusal => {
    if (!context.binding) return peerRefusal("PEER_NOT_PARTICIPANT");
    if (context.turnId === undefined) return peerRefusal("PEER_NO_TURN");
    const { scopeId, participantId, generation } = context.binding;
    return { scopeId, participantId, generation };
  };
  /** Runs one call, recording its outcome; a throw becomes the fixed refusal for its code. */
  const run = async <T extends keyof PeerToolHandlers>(
    tool: T,
    context: PeerToolCallContext,
    body: (caller: PeerCaller) => Promise<{ value: Awaited<ReturnType<PeerToolHandlers[T]>>; ids?: string[] }>,
  ): Promise<Awaited<ReturnType<PeerToolHandlers[T]>>> => {
    const caller = callerOf(context);
    const participantId = context.binding?.participantId;
    const base = { tool, ...(participantId ? { participantId } : {}) };
    if ("refused" in caller) {
      options.onOutcome?.({ ...base, outcome: "refused", code: caller.code });
      return caller as Awaited<ReturnType<PeerToolHandlers[T]>>;
    }
    try {
      const { value, ids } = await body(caller);
      if (value.refused) options.onOutcome?.({ ...base, outcome: "refused", code: value.code });
      else options.onOutcome?.({ ...base, outcome: "ok", ...(ids?.length ? { messageIds: ids } : {}) });
      return value;
    } catch (error) {
      const refusal = peerToolRefusalFor(error);
      options.onOutcome?.({ ...base, outcome: "refused", code: refusal.code });
      return refusal as Awaited<ReturnType<PeerToolHandlers[T]>>;
    }
  };

  return {
    settleReceipts: async (binding) => {
      const key = keyOf(binding);
      const mine = open.get(key);
      open.delete(key);
      const caller = { scopeId: binding.scopeId, participantId: binding.participantId, generation: binding.generation };
      for (const claimId of mine?.values() ?? [])
        await service.release(caller, claimId, { mayHaveReached: true }).catch(() => undefined);
    },
    peers_list: (args, context) =>
      run("peers_list", context, async (caller) => {
        const page = await service.discover(caller, {
          ...(args.cursor !== undefined ? { cursor: args.cursor } : {}),
          ...(args.limit !== undefined ? { limit: args.limit } : {}),
        });
        const value: PeerToolOutcome<"peers_list"> = ok({
          peers: page.items.map((p) => ({
            id: p.participantId,
            label: p.label,
            ...(p.role ? { role: p.role } : {}),
            receives: p.receives,
            delivery: p.deliveryMode === "pull" ? "none" : p.deliveryMode,
            presence: p.presence,
            accepts_steer: p.steer,
          })),
          ...(page.nextCursor ? { next_cursor: page.nextCursor } : {}),
        });
        return { value };
      }),

    peer_send: (args, context) =>
      run("peer_send", context, async (caller) => {
        const sent = await service.send(caller, {
          to: args.to,
          body: args.body,
          ...(args.kind ? { kind: args.kind } : {}),
          ...(args.priority ? { priority: args.priority } : {}),
          ...(args.steer ? { intent: "steer" as const } : {}),
          ...(args.in_reply_to ? { inReplyTo: args.in_reply_to } : {}),
          ...(args.thread_id ? { threadId: args.thread_id } : {}),
          ...(args.artifact_refs?.length
            ? { artifactRefs: args.artifact_refs.map((artifactId) => ({ artifactId })) }
            : {}),
          idempotencyKey:
            args.idempotency_key ??
            // The turn too: a route's call id may repeat in another turn (#376 integration).
            derivedPeerIdempotencyKey(caller.participantId, caller.generation, context.toolCallId, context.turnId),
        });
        const steer = args.steer
          ? context.binding && options.steerAvailable?.(context.binding)
            ? ("requested" as const)
            : ("not-available" as const)
          : undefined;
        const value: PeerToolOutcome<"peer_send"> = ok({
          message_id: sent.messageId,
          accepted: true as const,
          replayed: sent.replayed,
          recipients: sent.recipients,
          expires_at: sent.expiresAt,
          ...(steer ? { steer } : {}),
        });
        return { value, ids: [sent.messageId] };
      }),

    inbox_read: (args, context) =>
      run("inbox_read", context, async (caller) => {
        let receipt: string | undefined;
        const batch = await service.claim(caller, {
          via: "tools",
          maxMessages: Math.min(args.max ?? limits.maxBatchMessages, limits.maxBatchMessages),
          maxBytes: limits.maxBatchBytes,
        });
        if (batch.claimId) {
          // The call ended before its answer could go back: nothing reached the agent.
          if (context.signal.aborted) {
            await service.release(caller, batch.claimId, { mayHaveReached: false });
            return { value: peerRefusal("PEER_NO_TURN") };
          }
          context.committing?.();
          // Not confirmed here: handing the answer out is not receipt. Its receipt is.
          receipt = randomBytes(18).toString("base64url");
          const mine = open.get(keyOf(caller)) ?? new Map<string, string>();
          mine.set(receipt, batch.claimId);
          open.set(keyOf(caller), mine);
        }
        const value: PeerToolOutcome<"inbox_read"> = ok({
          notice: PEER_MESSAGE_NOTICE,
          messages: batch.messages.map(peerInboxMessage),
          remaining: batch.remaining,
          ...(receipt ? { receipt } : {}),
        });
        return { value, ids: batch.messages.map((m) => m.messageId) };
      }),

    inbox_wait: (args, context) =>
      run("inbox_wait", context, async (caller) => {
        const timeoutMs = Math.min(args.timeout_ms ?? limits.inboxWaitDefaultMs, limits.inboxWaitMaxMs);
        const outcome = await service.wait(caller, { timeoutMs, signal: context.signal });
        const value: PeerToolOutcome<"inbox_wait"> = ok(
          outcome.outcome === "ready"
            ? { outcome: "ready" as const, pending: outcome.pending }
            : { outcome: outcome.outcome },
        );
        return { value };
      }),

    inbox_ack: (args, context) =>
      run("inbox_ack", context, async (caller) => {
        // Only this generation's own, still open receipt confirms a batch, and only once. An id
        // alone confirms nothing: a message still claimed stays not acknowledged.
        const mine = open.get(keyOf(caller));
        const claimId = args.receipt !== undefined ? mine?.get(args.receipt) : undefined;
        if (claimId !== undefined) {
          mine!.delete(args.receipt!);
          // A claim that lapsed already went back as possibly delivered: its messages are then
          // reported not acknowledged, which is true. Any refusal for the caller itself (stale,
          // closed) comes from `acknowledge` below.
          await service.confirm(caller, claimId).catch(() => undefined);
        }
        const acked = await service.acknowledge(caller, args.message_ids);
        const value: PeerToolOutcome<"inbox_ack"> = ok({
          acknowledged: acked.acknowledged,
          not_acknowledged: acked.notAcknowledged,
        });
        return { value, ids: [...acked.acknowledged] };
      }),
  };
}
