/**
 * Peer collaboration's operator reads (#377, protocol 2.100; experimental flag `peer-collaboration`,
 * ADR 0013): `peers.participants.list`, `peers.messages.list`, `peers.messages.get`, and the change
 * seam `peers.changed` is pushed from.
 *
 * A thin projection over the one `PeerService` (workstream A's journal-backed service, or
 * `FakePeerService` in tests): the same functions the peer tools call, so an operator sees exactly
 * the state an agent acted on. The guard has already checked `runs.read` on the named run before a
 * call gets here (auth/operations.ts, resource `run`), and a run's access is its root run's, so the
 * scope is found from the root: one root run and every run under it (`peerRunScopeId`).
 *
 * Three rules this layer keeps:
 *
 * - **Hidden equals missing.** A run that does not exist answers `RUN_NOT_FOUND` exactly as the
 *   guard answers a hidden one. A message outside the named run's scope answers `PEER_NOT_FOUND`
 *   exactly as an id that was never issued. A participant filter naming someone outside the scope
 *   answers an empty page, as one naming a participant with no messages does.
 * - **Bodies appear only in `peers.messages.get`.** Summaries carry the body's size, never its text.
 * - **Unknown is not zero.** A queue figure the service cannot know (a run another process drives)
 *   stays `null` on the wire.
 *
 * Constructed only when the daemon has a peer service and the flag is on, so with the flag off the
 * methods are not in the table at all and answer as unknown methods do.
 */
import {
  OrreryError,
  peerBodyBytes,
  peerRunScopeId,
  type PeerMessageRecord,
  type PeerParticipantSnapshot,
  type PeerService,
} from "@orrery/core";
import type {
  PeerDeliveryView,
  PeerMessageSummaryView,
  PeerMessageView,
  PeerParticipantView,
  PeerPrincipalParticipantView,
  PeersMessagesGetParams,
  PeersMessagesGetResult,
  PeersMessagesCancelParams,
  PeersMessagesCancelResult,
  PeersMessagesListParams,
  PeersMessagesListResult,
  PeersParticipantsListParams,
  PeersParticipantsListResult,
} from "@orrery/protocol";
import { runNotFound } from "./auth/errors.js";

/** A run's parent, from its `run.created`; `undefined` when there is no such run. */
export type PeerRunLookup = (runId: string) => Promise<{ parentRunId?: string | undefined } | undefined>;

export interface PeersModelOptions {
  service: PeerService;
  run: PeerRunLookup;
  now?: () => string;
  /**
   * Told when a change cannot be pushed because its scope's root run could not be found (an
   * unreadable log, or a scope with no step participant yet). The next change to that scope tries
   * again; nothing is cached for a failure.
   */
  warn?: (message: string) => void;
  /** The most scope roots remembered; the oldest is forgotten first and found again when needed. */
  maxCachedRoots?: number;
}

/** One `peers.changed`: which root run's scope moved, and the journal sequence behind it. */
export interface PeersChange {
  runId: string;
  seq: number;
  /**
   * Only an open participant's presence may have changed, with nothing written (#2254, 2.166):
   * the frame says `reason: "presence"`, and `seq` may repeat an earlier frame's.
   */
  presence?: true;
}

/** What a subscription needs to push `peers.changed`. */
export interface PeersChangeSource {
  onChange(listener: (change: PeersChange) => void): () => void;
  /**
   * The root of the run tree `runId` is in, or `undefined` when the run is unknown. A run-scoped
   * subscription on a child run uses it to hear its own tree's changes (#377 review).
   */
  rootOf?(runId: string): Promise<string | undefined>;
}

export interface PeersModel {
  participants(params: PeersParticipantsListParams): Promise<PeersParticipantsListResult>;
  messages(params: PeersMessagesListParams): Promise<PeersMessagesListResult>;
  message(params: PeersMessagesGetParams): Promise<PeersMessagesGetResult>;
  /**
   * `peers.messages.cancel` (#377, 2.101): cancel every delivery of the message not yet received,
   * as an operator. `PEER_STATE` when every delivery is already received or ended; a message
   * outside the run's scope is `PEER_NOT_FOUND`. Receipt wins a race: a delivery received first
   * stays received, and the answer shows it.
   */
  cancel(params: PeersMessagesCancelParams, principalId: string): Promise<PeersMessagesCancelResult>;
  /** The scope of the run's root, or `RUN_NOT_FOUND`. For the control methods beside these reads. */
  scopeOf(runId: string): Promise<{ rootRunId: string; scopeId: string }>;
  /** The service's change seam with each scope named by its root run. Unresolvable ones are reported (`warn`). */
  readonly changes: PeersChangeSource;
}

/** The deepest a parent chain is followed before the run is treated as missing. */
const MAX_DEPTH = 64;
/** Scope roots remembered by default, like `RunAccess`'s bound on its own cache. */
const MAX_CACHED_ROOTS = 1024;

/** The same answer, word for word, as an id that was never issued (peers/errors.ts). */
export function peerNotFound(): OrreryError {
  return new OrreryError("PEER_NOT_FOUND", "no such peer or message");
}

export function participantView(snapshot: PeerParticipantSnapshot): PeerParticipantView | undefined {
  const { participant } = snapshot;
  // A principal participant (#1890) is not a step visit: `principalParticipantView` shows it.
  if (participant.binding.kind !== "step") return undefined;
  const { binding } = participant;
  return {
    participantId: participant.participantId,
    label: participant.label,
    ...(participant.role !== undefined ? { role: participant.role } : {}),
    groups: [...participant.groups],
    runId: binding.runId,
    nodeId: binding.nodeId,
    ...(binding.branchKey !== undefined ? { branchKey: binding.branchKey } : {}),
    stepRunId: participant.attempt.stepRunId,
    generation: participant.generation,
    deliveryMode: participant.deliveryMode,
    presence: snapshot.presence,
    state: participant.state,
    ...(participant.closeReason !== undefined ? { closeReason: participant.closeReason } : {}),
    steer: participant.steer,
    ...(participant.bridged ? { bridgedFrom: { workspaceId: participant.bridged.workspaceId } } : {}),
    queueDepth: snapshot.queueDepth,
    ...(snapshot.oldestPendingAt !== undefined ? { oldestPendingAt: snapshot.oldestPendingAt } : {}),
    ...(snapshot.lastReceivedAt !== undefined ? { lastReceivedAt: snapshot.lastReceivedAt } : {}),
  };
}

/** A principal participant as an operator sees it; undefined for any other binding. */
export function principalParticipantView(snapshot: PeerParticipantSnapshot): PeerPrincipalParticipantView | undefined {
  const { participant } = snapshot;
  if (participant.binding.kind !== "principal") return undefined;
  return {
    participantId: participant.participantId,
    binding: "principal",
    principalId: participant.binding.principalId,
    label: participant.label,
    ...(participant.role !== undefined ? { role: participant.role } : {}),
    groups: [...participant.groups],
    generation: participant.generation,
    deliveryMode: participant.deliveryMode,
    presence: snapshot.presence,
    state: participant.state,
    ...(participant.closeReason !== undefined ? { closeReason: participant.closeReason } : {}),
    queueDepth: snapshot.queueDepth,
    ...(snapshot.oldestPendingAt !== undefined ? { oldestPendingAt: snapshot.oldestPendingAt } : {}),
    ...(snapshot.lastReceivedAt !== undefined ? { lastReceivedAt: snapshot.lastReceivedAt } : {}),
  };
}

function deliveryViews(record: PeerMessageRecord): PeerDeliveryView[] {
  return Object.values(record.deliveries)
    .map((delivery) => ({
      recipient: delivery.recipient,
      seq: delivery.seq,
      state: delivery.state,
      attempts: delivery.attempts,
      ...(delivery.receivedVia !== undefined ? { receivedVia: delivery.receivedVia } : {}),
      ...(delivery.redelivery ? { redelivery: true } : {}),
      ...(delivery.undeliverableReason !== undefined ? { undeliverableReason: delivery.undeliverableReason } : {}),
      ...(delivery.cancelledBy !== undefined ? { cancelledBy: delivery.cancelledBy } : {}),
      updatedAt: delivery.updatedAt,
    }))
    .sort((a, b) => a.recipient.localeCompare(b.recipient));
}

/** A message's metadata. `bodyBytes` is the stored body's size; the text itself is never copied. */
export function messageSummary(record: PeerMessageRecord, bodyBytes: number): PeerMessageSummaryView {
  const { envelope } = record;
  return {
    messageId: envelope.messageId,
    sender: { participantId: envelope.sender.participantId, generation: envelope.sender.generation },
    kind: envelope.kind,
    priority: envelope.priority,
    intent: envelope.intent,
    ...(envelope.inReplyTo !== undefined ? { inReplyTo: envelope.inReplyTo } : {}),
    ...(envelope.threadId !== undefined ? { threadId: envelope.threadId } : {}),
    createdAt: envelope.createdAt,
    expiresAt: envelope.expiresAt,
    bodyBytes,
    artifactRefCount: envelope.artifactRefs.length,
    group: envelope.provenance.group,
    deliveries: deliveryViews(record),
  };
}

export function messageView(record: PeerMessageRecord): PeerMessageView {
  return {
    ...messageSummary(record, peerBodyBytes(record.envelope.body)),
    body: record.envelope.body,
    artifactRefs: record.envelope.artifactRefs.map((ref) => ({ ...ref })),
  };
}

export function peersModel(options: PeersModelOptions): PeersModel {
  const { service } = options;
  const now = options.now ?? (() => new Date().toISOString());
  /** Scope id to root run, learned from reads and resolved for changes; a root never changes. */
  const roots = new Map<string, string>();
  const maxRoots = Math.max(1, options.maxCachedRoots ?? MAX_CACHED_ROOTS);
  const remember = (scopeId: string, rootRunId: string) => {
    roots.delete(scopeId);
    roots.set(scopeId, rootRunId);
    // Insertion order is age: the first key is the one least recently learned or used.
    while (roots.size > maxRoots) roots.delete(roots.keys().next().value!);
  };

  const rootOf = async (runId: string): Promise<string> => {
    let current = runId;
    for (let depth = 0; depth < MAX_DEPTH; depth++) {
      const facts = await options.run(current);
      if (!facts) throw runNotFound(runId);
      if (facts.parentRunId === undefined) return current;
      current = facts.parentRunId;
    }
    throw runNotFound(runId);
  };
  const scopeOf = async (runId: string) => {
    const rootRunId = await rootOf(runId);
    const scopeId = peerRunScopeId(rootRunId);
    remember(scopeId, rootRunId);
    return { rootRunId, scopeId };
  };
  /** The root run of a scope no read has named yet: from any of its step participants. */
  const rootOfScope = async (scopeId: string): Promise<string | undefined> => {
    const known = roots.get(scopeId);
    if (known) {
      remember(scopeId, known);
      return known;
    }
    for (const { participant } of await service.participants(scopeId)) {
      if (participant.binding.kind !== "step") continue;
      const root = await rootOf(participant.binding.runId).catch(() => undefined);
      if (root !== undefined && peerRunScopeId(root) === scopeId) {
        remember(scopeId, root);
        return root;
      }
    }
    return undefined;
  };

  return {
    scopeOf,
    async participants(params) {
      const { scopeId } = await scopeOf(params.runId);
      const observedAt = now();
      const snapshots = await service.participants(scopeId);
      const participants = snapshots
        .map(participantView)
        .filter((view): view is PeerParticipantView => view !== undefined)
        .sort((a, b) => a.label.localeCompare(b.label) || a.participantId.localeCompare(b.participantId));
      // 2.104 (#1890): principal participants apart, and the key only when there is one, so the
      // answer is the one a client always read while no coordinator thread participates.
      const principals = snapshots
        .map(principalParticipantView)
        .filter((view): view is PeerPrincipalParticipantView => view !== undefined)
        .sort((a, b) => a.participantId.localeCompare(b.participantId));
      return { participants, ...(principals.length ? { principals } : {}), observedAt };
    },
    async messages(params) {
      const { scopeId } = await scopeOf(params.runId);
      const page = await service.messages(scopeId, {
        ...(params.participantId !== undefined ? { participantId: params.participantId } : {}),
        ...(params.state !== undefined ? { state: params.state } : {}),
        ...(params.cursor !== undefined ? { cursor: params.cursor } : {}),
        limit: params.limit ?? 50,
      });
      const messages: PeerMessageSummaryView[] = [];
      for (const record of page.items) {
        // The service leaves bodies out of a page; one lookup per row (at most 200) gives the size.
        // A message gone between the page and the lookup is left out, as a moment later it would
        // be: its size is unknown, and unknown is never reported as 0.
        const full = await service.message(scopeId, record.envelope.messageId);
        if (full) messages.push(messageSummary(record, peerBodyBytes(full.envelope.body)));
      }
      return { messages, ...(page.nextCursor !== undefined ? { nextCursor: page.nextCursor } : {}) };
    },
    async message(params) {
      const { scopeId } = await scopeOf(params.runId);
      const record = await service.message(scopeId, params.messageId);
      if (!record) throw peerNotFound();
      return { message: messageView(record) };
    },
    async cancel(params, principalId) {
      const { scopeId } = await scopeOf(params.runId);
      await service.cancel(scopeId, params.messageId, { kind: "operator", principalId });
      const record = await service.message(scopeId, params.messageId);
      if (!record) throw peerNotFound();
      return { message: messageSummary(record, peerBodyBytes(record.envelope.body)) };
    },
    changes: {
      rootOf: (runId) => rootOf(runId).catch(() => undefined),
      onChange(listener) {
        // A change whose root cannot be found is not pushed, but never silently: it is reported,
        // and the next change to that scope looks again.
        const dropped = (scopeId: string, why: string) =>
          options.warn?.(`peers.changed for scope ${scopeId} not sent: ${why}`);
        const push = (change: { scopeId: string; seq: number }, presence: boolean) => {
          void rootOfScope(change.scopeId).then(
            (runId) => {
              if (runId !== undefined) listener({ runId, seq: change.seq, ...(presence ? { presence: true } : {}) });
              else dropped(change.scopeId, "no root run found yet");
            },
            (error: unknown) => dropped(change.scopeId, error instanceof Error ? error.message : String(error)),
          );
        };
        const offJournal = service.onChange((change) => push(change, false));
        // Presence-only changes (#2254), already coalesced per scope by the service.
        const offPresence = service.onPresenceChange?.((change) => push(change, true));
        return () => {
          offJournal();
          offPresence?.();
        };
      },
    },
  };
}
