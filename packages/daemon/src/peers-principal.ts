/**
 * A coordinator thread as a principal participant in peer collaboration (#1890, protocol 2.104;
 * experimental flags `peer-collaboration` and `coordinator`, ADR 0013 and ADR 0014): `peers.join`,
 * `peers.send`, `peers.inbox` and `peers.ack`.
 *
 * Nothing here is a second peer service. The thread's participant is registered in, and every
 * operation goes through, the one `PeerService` the steps' tools, checkpoint delivery, the bridge
 * and the operator reads use, so its sends are durable, ordered, bounded and acknowledged exactly as
 * a step's are, and the service asks the principal's live `peers.participate` (and that it may still
 * read the scope's root run) before each one (auth/peer-authority.ts).
 *
 * Who participates is never named in the params. The guard binds the caller (`mutationActor`) and
 * the daemon names the coordinator thread the call is made for: the approved action's `via` (join and
 * send, which are made only as approved coordinator actions) or the gateway's read on behalf of the
 * thread (`MethodContext.coordinatorThread`, inbox and acknowledge). The participant's address is
 * derived from the scope, that principal and that thread (`principalPeerParticipantId`). Before
 * anything is read or written, the thread must be open and owned by the caller: a thread that is
 * someone else's, closed or unknown answers `PEER_NOT_FOUND`, exactly as a participant that does not
 * exist. So a coordinator thread may participate only as its owner, and never as another thread.
 *
 * A call with no thread (a person's own client) answers `PEER_UNSUPPORTED`: a principal
 * participating with no coordinator thread stays reserved.
 *
 * An inbox read is replayable until acknowledged, so nothing has to be settled once its answer is
 * delivered. A read first returns this participant's received, unacknowledged messages again (same
 * ids, flagged `redelivery`: possibly seen before; `PeerService.unacknowledged`, which writes nothing
 * and spends no delivery attempt). Only when there are none does it claim its next waiting messages
 * and confirm them (`received`) at once, before it answers: a confirmation that fails gives the claim
 * back unused. So whatever happens to the answer afterwards (a refusal by the gateway's checks, a
 * result the coordinator service withholds at its last turn, session or authority check, a daemon
 * that goes away after journaling it), the batch is not stranded: the same thread's next read
 * returns it, and `peers.ack` retires it. Acknowledging is idempotent (an already acknowledged id is
 * acknowledged again, a no-op), and an id never handed to this participant is not acknowledged. The
 * participant is the scope's, principal's and thread's own (`principalPeerParticipantId`), so no
 * other thread or principal reads or acknowledges its batch. Since a new batch is claimed only once
 * every earlier one is acknowledged, what is held unacknowledged is one claim's batch (or one per
 * concurrent read), and a replay is bounded as a claim is; a coordinator that never acknowledges
 * sees that batch again rather than newer messages, which wait (and expire) as pending. A step
 * participant's receipt is unchanged: exactly once, never replayed.
 *
 * What it reads is data. Its inbox carries the verified sender and the fixed notice
 * (`PEER_PRINCIPAL_CONTENT_NOTICE`); nothing a peer writes reaches the coordinator except as a read's
 * answer, and every change the coordinator makes from it is still an action a person decides.
 */
import { createHash } from "node:crypto";
import {
  OrreryError,
  principalPeerParticipantId,
  type CoordinatorVia,
  type PeerCaller,
  type PeerHandedMessage,
  type PeerService,
} from "@orrery/core";
import {
  PEER_PRINCIPAL_CONTENT_NOTICE,
  PEER_PRINCIPAL_DIRECTORY_MAX,
  type PeerPrincipalDirectoryEntry,
  type PeersAckParams,
  type PeersAckResult,
  type PeersInboxParams,
  type PeersInboxResult,
  type PeersJoinParams,
  type PeersJoinResult,
  type PeersSendParams,
  type PeersSendResult,
} from "@orrery/protocol";
import { peerNotFound, principalParticipantView } from "./peers-model.js";

/** The label every principal participant shows its peers. Which person or thread is never shown to agents. */
export const PRINCIPAL_PARTICIPANT_LABEL = "Coordinator";
/** Its role, as a peer's `peers_list` shows it. */
export const PRINCIPAL_PARTICIPANT_ROLE = "coordinator";

export interface PrincipalPeersOptions {
  service: Pick<
    PeerService,
    | "register"
    | "participants"
    | "discover"
    | "send"
    | "claim"
    | "confirm"
    | "release"
    | "unacknowledged"
    | "acknowledge"
  >;
  /** The scope of a run's root, or `RUN_NOT_FOUND` (`PeersModel.scopeOf`). */
  scopeOf(runId: string): Promise<{ rootRunId: string; scopeId: string }>;
  /** The owner of an open coordinator thread; undefined for one that is closed, purged or unknown. */
  threadOwner(threadId: string): Promise<string | undefined>;
  /** A group's participant bound (`collaboration.groups.<name>.maxParticipants`), when it has one. */
  groupBound?(group: string): number | undefined;
}

/** Who a call is for: the guard-bound caller, and the thread the daemon made it for. */
export interface PrincipalPeersCaller {
  readonly principalId: string | undefined;
  /** The approved action's route; set only by the daemon's coordinator execution path. */
  readonly via?: CoordinatorVia | undefined;
  /** The thread a coordinator read is made for; set only by the daemon's coordinator read path. */
  readonly thread?: string | undefined;
}

export interface PrincipalPeersModel {
  join(params: PeersJoinParams, caller: PrincipalPeersCaller): Promise<PeersJoinResult>;
  send(params: PeersSendParams, caller: PrincipalPeersCaller): Promise<PeersSendResult>;
  inbox(params: PeersInboxParams, caller: PrincipalPeersCaller): Promise<PeersInboxResult>;
  ack(params: PeersAckParams, caller: PrincipalPeersCaller): Promise<PeersAckResult>;
}

const unsupported = (message: string) => new OrreryError("PEER_UNSUPPORTED", message);

/** A peer send's idempotency key: the approved action's, so a repeated execution is one message. */
export function principalSendKey(action: string): string {
  return `coordinator:${createHash("sha256").update(action).digest("hex")}`;
}

export function principalPeersModel(options: PrincipalPeersOptions): PrincipalPeersModel {
  const { service } = options;

  /**
   * The verified principal and thread, refusing a thread that is not the caller's own open one. An
   * action's `via` must name the thread a read named, if both are present.
   */
  const who = async (
    caller: PrincipalPeersCaller,
    action: boolean,
  ): Promise<{ principalId: string; thread: string; via?: CoordinatorVia }> => {
    if (action && !caller.via)
      throw unsupported("a principal participant joins and sends only as an approved coordinator action");
    const thread = caller.via?.coordinator ?? caller.thread;
    if (caller.principalId === undefined || thread === undefined)
      throw unsupported("a principal participant is a coordinator thread; a call with no thread is reserved");
    if (caller.via && caller.thread !== undefined && caller.thread !== caller.via.coordinator) throw peerNotFound();
    // Cross-principal refusal: only the thread's owner participates as it, and only while it is open.
    if ((await options.threadOwner(thread)) !== caller.principalId) throw peerNotFound();
    return { principalId: caller.principalId, thread, ...(caller.via ? { via: caller.via } : {}) };
  };

  /** The thread's participant in the run's scope as its current generation, or the refusal. */
  const participantOf = async (runId: string, caller: PrincipalPeersCaller, action: boolean) => {
    const { principalId, thread, via } = await who(caller, action);
    const { scopeId } = await options.scopeOf(runId);
    const participantId = principalPeerParticipantId(scopeId, principalId, thread);
    const found = (await service.participants(scopeId)).find((s) => s.participant.participantId === participantId);
    if (!found) throw peerNotFound();
    if (found.participant.state === "closed")
      throw new OrreryError("PEER_CLOSED", "this thread's participation is closed; join again from a new thread");
    const self: PeerCaller = { scopeId, participantId, generation: found.participant.generation };
    return { self, via };
  };

  const directory = async (self: PeerCaller): Promise<PeerPrincipalDirectoryEntry[]> => {
    const page = await service.discover(self, { limit: PEER_PRINCIPAL_DIRECTORY_MAX });
    return page.items.map((entry) => ({
      participantId: entry.participantId,
      label: entry.label,
      ...(entry.role !== undefined ? { role: entry.role } : {}),
      ...(entry.nodeId !== undefined ? { nodeId: entry.nodeId } : {}),
      groups: [...entry.groups],
      deliveryMode: entry.deliveryMode,
      presence: entry.presence,
      steer: entry.steer,
      receives: entry.receives,
    }));
  };

  return {
    async join(params, caller) {
      const { principalId, thread } = await who(caller, true);
      const { scopeId, rootRunId } = await options.scopeOf(params.runId);
      // Only groups the scope's own participants already use: a thread joins a collaboration that
      // exists, never opens one. A group nobody is in answers as one that does not exist.
      const open = (await service.participants(scopeId)).filter(
        (s) => s.participant.state === "registered" && s.participant.binding.kind === "step",
      );
      for (const group of params.groups)
        if (!open.some((s) => s.participant.groups.includes(group))) throw peerNotFound();
      const bounds = Object.fromEntries(
        params.groups.flatMap((group) => {
          const bound = options.groupBound?.(group);
          return bound === undefined ? [] : [[group, bound] as const];
        }),
      );
      const registered = await service.register({
        scope: { kind: "run", scopeId, rootRunId },
        binding: { kind: "principal", principalId, threadId: thread },
        groups: [...params.groups],
        role: PRINCIPAL_PARTICIPANT_ROLE,
        label: PRINCIPAL_PARTICIPANT_LABEL,
        ownerPrincipalId: principalId,
        attempt: { stepRunId: thread },
        can: ["discover", "send", "receive"],
        deliveryMode: "pull",
        steer: false,
        inboxTurns: 0,
        ...(Object.keys(bounds).length ? { maxParticipants: bounds } : {}),
      });
      const snapshot = (await service.participants(scopeId)).find(
        (s) => s.participant.participantId === registered.participantId,
      ) ?? { participant: registered, presence: "unknown" as const, queueDepth: null };
      const self = { scopeId, participantId: registered.participantId, generation: registered.generation };
      return { participant: principalParticipantView(snapshot)!, peers: await directory(self) };
    },

    async send(params, caller) {
      const { self, via } = await participantOf(params.runId, caller, true);
      return service.send(self, {
        to: [...params.to],
        body: params.body,
        ...(params.kind !== undefined ? { kind: params.kind } : {}),
        ...(params.priority !== undefined ? { priority: params.priority } : {}),
        // Never `steer`: putting words into a running turn is `message_agent`'s, with its own card.
        intent: "inbox",
        ...(params.inReplyTo !== undefined ? { inReplyTo: params.inReplyTo } : {}),
        ...(params.threadId !== undefined ? { threadId: params.threadId } : {}),
        idempotencyKey: principalSendKey(via!.action),
      });
    },

    async inbox(params, caller) {
      const { self } = await participantOf(params.runId, caller, false);
      const max = params.maxMessages !== undefined ? { maxMessages: params.maxMessages } : {};
      const peers = await directory(self);
      // What this thread was handed and has not acknowledged comes back first, flagged `redelivery`.
      let batch: { messages: readonly PeerHandedMessage[]; remaining: number } = await service.unacknowledged(
        self,
        max,
      );
      if (batch.messages.length === 0) {
        // Nothing outstanding: the next waiting messages, received before the read answers. From
        // here on a lost answer leaves them unacknowledged, so the next read returns them again.
        const claimed = await service.claim(self, { via: "tools", ...max });
        if (claimed.claimId !== undefined) {
          const claimId = claimed.claimId;
          try {
            await service.confirm(self, claimId);
          } catch (error) {
            // Not received: given back unused, claimable again at once and unmarked.
            await service.release(self, claimId, { mayHaveReached: false, unused: true }).catch(() => undefined);
            throw error;
          }
        }
        batch = claimed;
      }
      return {
        notice: PEER_PRINCIPAL_CONTENT_NOTICE,
        messages: batch.messages.map((m) => ({
          messageId: m.messageId,
          sender: { ...m.sender },
          kind: m.kind,
          priority: m.priority,
          intent: m.intent,
          createdAt: m.createdAt,
          ...(m.inReplyTo !== undefined ? { inReplyTo: m.inReplyTo } : {}),
          ...(m.threadId !== undefined ? { threadId: m.threadId } : {}),
          body: m.body,
          artifactRefs: m.artifactRefs.map((ref) => ({ ...ref })),
          droppedRefs: m.droppedRefs,
          redelivery: m.redelivery,
        })),
        remaining: batch.remaining,
        peers,
      };
    },

    async ack(params, caller) {
      const { self } = await participantOf(params.runId, caller, false);
      const result = await service.acknowledge(self, params.messageIds);
      return { acknowledged: [...result.acknowledged], notAcknowledged: [...result.notAcknowledged] };
    },
  };
}
