/**
 * The delegation bridge for peer collaboration (#376, plan §2.7; incubating flag
 * `peer-collaboration`): agents of a delegated remote run (#883) join the parent's collaboration
 * group. Each scope keeps its one home (the daemon that owns its root run); the bridge only moves
 * messages between the two.
 *
 * - **Mirrors.** Every participant of the bridged group on one side gets a mirror on the other: a
 *   participant registered with `bridged: { workspaceId, remoteParticipantId }`, whose id is
 *   derived from that origin (so registering it again returns the same one, and a reconnect or a
 *   restarted parent finds it). A mirror carries the real participant's label, role and grant.
 *   Each pass reads both ends' recorded mirrors (matched by the other end's workspace and the
 *   origin participant), never a map kept in memory, so a restarted parent reconciles them too:
 *   a mirror whose participant closed, went away or no longer has the same grant is closed. It is
 *   closed after that pass's forwarding, so what the participant sent before it closed still goes.
 * - **Forwarding is delivery to a mirror.** A message sent to a mirror waits in the mirror's
 *   mailbox like any other. The bridge claims it there, sends it on the other side as the
 *   sender's mirror to the real recipient, and confirms the claim. Each end admits it under its
 *   own rules and grants, so authority is checked at both ends (the remote under its enrolled
 *   principal, the home under the parent run owner).
 * - **Idempotent both ways.** The forwarded copy's idempotency key is the original message's id,
 *   so a pass that forwarded and then lost its confirmation (a dropped connection, a restarted
 *   parent) sends it again and is answered `replayed`: one message, never two. A claim that is
 *   never confirmed lapses and comes back by the service's own rules.
 * - **Refusals come back.** When the far end refuses a forward (the recipient closed, a limit,
 *   a grant), the sender gets a `status` message from the recipient's mirror saying so. That
 *   message is the refusal's durable record: the original is settled only once it is written,
 *   and a write that fails leaves the claim to be tried again (a repeat write is a replay). A failure that is not a refusal releases the claim
 *   as possibly delivered and ends the pass, to be tried again at the next.
 * - **What does not cross.** Artifact references do not cross daemons in this release: they are
 *   dropped and the body says how many. `inReplyTo` and `threadId` are translated to the other
 *   side's ids when this bridge forwarded the message they name; otherwise they are left out.
 *   The translation is read back from the journals when memory does not have it (a forwarded
 *   copy's key names its original, `counterparts`), so it survives a restarted parent.
 *
 * Transport: a `PeerBridgeEnd` is what one side offers the pump. `localPeerBridgeEnd` serves it
 * over a `PeerService`; the remote end over the delegation connection is the protocol's (the
 * bridge methods, reserved minor 2.102), and the parent's `DaemonSession` runs `pump` on its poll.
 */
import {
  OrreryError,
  RunCollaborationSchema,
  type RunCollaboration,
  isPeerErrorCode,
  type PeerAction,
  type PeerAttempt,
  type PeerBinding,
  type PeerCaller,
  type PeerClaimBatch,
  type PeerParticipant,
  type PeerScope,
  type PeerSendInput,
  type PeerSendResult,
  type PeerService,
} from "@orrery/core";
import { authForbidden } from "../auth/errors.js";

/**
 * The `collaboration` admit field (`hello.admitFields` lists it): admission of a delegated run
 * names the parent's group, so the remote records it on the run (`run.created.collaboration`) and
 * serves its bridge for that run, that group and mirrors from that workspace only. The schema is
 * core's `RunCollaborationSchema`: `{ group, workspaceId, scopeId }`.
 */
export const PeerCollaborationAdmitSchema = RunCollaborationSchema;
export type PeerCollaborationAdmit = RunCollaboration;

/**
 * The `collaboration` to record for one admission, from the field the caller sent. Refused
 * (`NOT_SUPPORTED`) by a daemon that does not take it; refused like any other forbidden statement
 * when it names this daemon's own workspace (a bridge never mirrors a daemon into itself) or a
 * workspace other than the admission's own `origin`. Only the three fields are kept.
 */
export function collaborationToRecord(
  field: RunCollaboration | undefined,
  context: {
    readonly takes: boolean;
    readonly workspaceId: string | undefined;
    readonly origin?: { readonly workspaceId: string } | undefined;
  },
): RunCollaboration | undefined {
  if (!field) return undefined;
  if (!context.takes) throw new OrreryError("NOT_SUPPORTED", "this daemon does not take the collaboration admit field");
  if (context.workspaceId !== undefined && field.workspaceId === context.workspaceId) throw authForbidden();
  if (context.origin && context.origin.workspaceId !== field.workspaceId) throw authForbidden();
  return { group: field.group, workspaceId: field.workspaceId, scopeId: field.scopeId };
}

/** The remote takes the `collaboration` admit field: by `admitFields`, never by protocol minor. */
export function takesCollaboration(hello: { admitFields?: readonly string[] | undefined }): boolean {
  return hello.admitFields?.includes("collaboration") ?? false;
}

/** What one side of the bridge offers the pump. */
export interface PeerBridgeEnd {
  /** The daemon workspace this side runs in. */
  readonly workspaceId: string;
  /** Every participant of the bridged group on this side, mirrors included. */
  participants(): Promise<readonly PeerParticipant[]>;
  /** The mirror of `of` (a participant of the other side), registered once; its caller. */
  mirror(of: PeerParticipant, fromWorkspaceId: string): Promise<PeerCaller>;
  /** Close the mirror of a participant that closed on the other side. */
  closeMirror(mirror: PeerCaller): Promise<void>;
  claim(as: PeerCaller, options: { maxMessages: number; maxBytes: number }): Promise<PeerClaimBatch>;
  confirm(as: PeerCaller, claimId: string): Promise<void>;
  release(as: PeerCaller, claimId: string, mayHaveReached: boolean): Promise<void>;
  send(as: PeerCaller, input: PeerSendInput): Promise<PeerSendResult>;
  /**
   * Every forwarded copy this side admitted, as `[copy id, original id]`, read from its journal
   * (the copy's key is `bridgedIdempotencyKey(original)`). Absent: the translation is in memory only.
   */
  counterparts?(): Promise<readonly (readonly [string, string])[]>;
}

/** The prefix of a forwarded copy's idempotency key; `refused:` follows it for a refusal's status. */
const BRIDGE_KEY_PREFIX = "bridge:";

/** The original a forwarded copy's key names, or undefined for any other key (a refusal's included). */
export function bridgedOriginal(idempotencyKey: string): string | undefined {
  if (!idempotencyKey.startsWith(BRIDGE_KEY_PREFIX)) return undefined;
  const original = idempotencyKey.slice(BRIDGE_KEY_PREFIX.length);
  return original.startsWith("refused:") ? undefined : original;
}

export interface LocalPeerBridgeEndOptions {
  readonly service: PeerService;
  readonly scope: PeerScope;
  readonly workspaceId: string;
  /** The bridged group. */
  readonly group: string;
  /** The binding mirrors register under: the delegated step's on the parent, the remote run's on the remote. */
  readonly binding: Extract<PeerBinding, { kind: "step" }>;
  readonly attempt: PeerAttempt;
  /** Whose `peers.use` the mirrors run under on this side. */
  readonly ownerPrincipalId: string;
  /**
   * Only the copies sent by these participants count as `counterparts`: on a remote end served to
   * one bridge among several, that bridge's own mirrors. Absent: every copy in the scope.
   */
  readonly copiesFrom?: () => Promise<ReadonlySet<string>>;
}

/** A bridge end over this daemon's own `PeerService`. */
export function localPeerBridgeEnd(options: LocalPeerBridgeEndOptions): PeerBridgeEnd {
  const { service, scope } = options;
  return {
    workspaceId: options.workspaceId,
    participants: async () =>
      (await service.participants(scope.scopeId))
        .map((s) => s.participant)
        .filter((p) => p.groups.includes(options.group)),
    mirror: async (of, fromWorkspaceId) => {
      const can: PeerAction[] = [...of.can];
      const p = await service.register({
        scope,
        binding: options.binding,
        groups: [options.group],
        ...(of.role ? { role: of.role } : {}),
        label: of.label,
        ownerPrincipalId: options.ownerPrincipalId,
        attempt: { ...options.attempt, workspaceId: fromWorkspaceId },
        can,
        // A mirror receives by the bridge's claims, which the tools mode allows.
        deliveryMode: can.includes("receive") ? "tools" : "none",
        steer: false,
        inboxTurns: 0,
        bridged: { workspaceId: fromWorkspaceId, remoteParticipantId: of.participantId },
      });
      return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
    },
    closeMirror: (mirror) =>
      service.close({ scopeId: mirror.scopeId, participantId: mirror.participantId, reason: "run-ended" }),
    claim: (as, o) => service.claim(as, { via: "tools", maxMessages: o.maxMessages, maxBytes: o.maxBytes }),
    confirm: (as, claimId) => service.confirm(as, claimId),
    release: (as, claimId, mayHaveReached) => service.release(as, claimId, { mayHaveReached }),
    send: (as, input) => service.send(as, input),
    counterparts: async () => {
      const pairs: (readonly [string, string])[] = [];
      const from = await options.copiesFrom?.();
      let cursor: string | undefined;
      for (let page = 0; page < 50; page++) {
        const found = await service.messages(scope.scopeId, { limit: 200, ...(cursor ? { cursor } : {}) });
        for (const m of found.items) {
          if (from && !from.has(m.envelope.sender.participantId)) continue;
          const original = bridgedOriginal(m.envelope.idempotencyKey);
          if (original) pairs.push([m.envelope.messageId, original]);
        }
        if (!found.nextCursor) break;
        cursor = found.nextCursor;
      }
      return pairs;
    },
  };
}

/** What one pass did, for the session's log. Ids and counts only. */
export interface PeerBridgePass {
  readonly mirrored: number;
  readonly closed: number;
  readonly forwarded: number;
  readonly replayed: number;
  readonly refused: number;
  /** The pass stopped at a failure that is not a refusal; the rest waits for the next pass. */
  readonly interrupted?: string;
}

export interface PeerBridgeOptions {
  /** The parent's side: the scope's home. */
  readonly home: PeerBridgeEnd;
  /** The delegated run's side. */
  readonly remote: PeerBridgeEnd;
  readonly limits: { readonly maxBatchMessages: number; readonly maxBatchBytes: number };
}

export interface PeerBridge {
  /** Mirror both ways, then forward what waits for mirrors on each side. Never two at once. */
  pump(): Promise<PeerBridgePass>;
}

/** The key a forwarded copy is admitted under: the original's id, so a repeat is a replay. */
export function bridgedIdempotencyKey(messageId: string): string {
  return `${BRIDGE_KEY_PREFIX}${messageId}`;
}

function dropNote(dropped: number): string {
  return `\n\n(${dropped} artifact reference(s) not forwarded: references do not cross daemons)`;
}

export function createPeerBridge(options: PeerBridgeOptions): PeerBridge {
  /** Message ids across the bridge, both ways: a copy's id → its original's, and back. */
  const counterpart = new Map<string, string>();
  /** Whether this pass already read the journals' copies (once per pass, only when memory misses). */
  let recalled = false;
  /** The other side's id for `messageId`: from memory, else from what the journals record. */
  const translate = async (messageId: string | undefined): Promise<string | undefined> => {
    if (!messageId) return undefined;
    const known = counterpart.get(messageId);
    if (known || recalled) return known;
    recalled = true;
    for (const end of [options.home, options.remote])
      for (const [copy, original] of (await end.counterparts?.()) ?? []) {
        counterpart.set(copy, original);
        counterpart.set(original, copy);
      }
    return counterpart.get(messageId);
  };
  let running: Promise<PeerBridgePass> | undefined;

  const ends = { home: options.home, remote: options.remote } as const;
  type Side = keyof typeof ends;
  const other = (side: Side): Side => (side === "home" ? "remote" : "home");
  /** Mirrors, by side, read from that side's own records each pass: real id on the other side → mirror. */
  type MirrorMap = Map<string, PeerParticipant>;
  const callerOf = (p: PeerParticipant): PeerCaller => ({
    scopeId: p.scopeId,
    participantId: p.participantId,
    generation: p.generation,
  });
  /** The mirrors `side` holds of the other side's participants: by the verified workspace and origin. */
  const recordedMirrors = (side: Side, all: readonly PeerParticipant[]): MirrorMap =>
    new Map(
      all
        .filter((p) => p.bridged?.workspaceId === ends[other(side)].workspaceId)
        .map((p) => [p.bridged!.remoteParticipantId, p]),
    );
  const sameGrant = (a: PeerParticipant, b: PeerParticipant) =>
    a.can.length === b.can.length && a.can.every((c) => b.can.includes(c));

  /**
   * Mirror `from`'s real participants on `to` that `to` does not record a mirror of yet (a
   * restarted parent starts from the recorded mirrors, not from memory).
   */
  const register = async (from: Side, real: readonly PeerParticipant[], recorded: MirrorMap): Promise<number> => {
    const to = other(from);
    let mirrored = 0;
    for (const p of real) {
      if (p.bridged || p.state === "closed" || recorded.has(p.participantId)) continue;
      try {
        await ends[to].mirror(p, ends[from].workspaceId);
        mirrored++;
      } catch (error) {
        // A mirror closed earlier stays closed; anything else is retried at the next pass.
        if (!(error instanceof OrreryError && error.code === "PEER_CLOSED")) throw error;
      }
    }
    return mirrored;
  };

  /**
   * Close the mirrors `to` records whose participant on `from` closed, went away or no longer has
   * the same grant (a mirror never reopens). Done after forwarding, so what a participant sent
   * before it closed (a delegated agent's last words as its run ends) still goes out as its mirror.
   */
  const reconcile = async (from: Side, real: readonly PeerParticipant[], recorded: MirrorMap): Promise<number> => {
    const to = other(from);
    let closed = 0;
    const live = new Map(real.filter((p) => !p.bridged).map((p) => [p.participantId, p]));
    for (const [originId, mirror] of recorded) {
      if (mirror.state === "closed") continue;
      const origin = live.get(originId);
      if (!origin || origin.state === "closed" || !sameGrant(origin, mirror)) {
        await ends[to].closeMirror(callerOf(mirror));
        recorded.set(originId, { ...mirror, state: "closed" });
        closed++;
      }
    }
    return closed;
  };

  /** Forward what waits in `side`'s mirrors to the other side's real participants. */
  const forward = async (
    side: Side,
    real: Map<string, PeerParticipant>,
    held: MirrorMap,
    farHeld: MirrorMap,
    tally: Tally,
  ): Promise<void> => {
    const far = other(side);
    // `held`: real participant on `far` → its mirror on `side`.
    for (const [recipientId, record] of held) {
      if (record.state === "closed") continue;
      const mirror = callerOf(record);
      for (;;) {
        const batch = await ends[side].claim(mirror, {
          maxMessages: options.limits.maxBatchMessages,
          maxBytes: options.limits.maxBatchBytes,
        });
        if (!batch.claimId || batch.messages.length === 0) break;
        const claimId = batch.claimId;
        try {
          for (const m of batch.messages) {
            // The sender's mirror on the far side: the far end checks its grant there.
            const senderMirror = farHeld.get(m.sender.participantId);
            if (senderMirror?.state === "closed") {
              // Its sender closed (on this side) before this went: there is nobody to tell.
              tally.refused++;
              continue;
            }
            const as = senderMirror ? callerOf(senderMirror) : undefined;
            if (!as) {
              // Its sender is itself a mirror (never mirrored back) or not mirrored yet.
              const sender = real.get(m.sender.participantId);
              if (!sender) continue;
              // It closed before it was ever mirrored: never will be, so, as for a closed mirror,
              // there is nobody on the far side to send it as. Settled, not retried forever.
              if (sender.state === "closed") {
                tally.refused++;
                continue;
              }
              throw new BridgeRetry(`participant ${m.sender.participantId} is not mirrored yet`);
            }
            const inReplyTo = await translate(m.inReplyTo);
            const threadId = await translate(m.threadId);
            const dropped = m.artifactRefs.length + m.droppedRefs;
            try {
              const sent = await ends[far].send(as, {
                to: [recipientId],
                body: dropped > 0 ? `${m.body}${dropNote(dropped)}` : m.body,
                kind: m.kind,
                priority: m.priority,
                intent: m.intent,
                ...(inReplyTo ? { inReplyTo } : {}),
                ...(threadId ? { threadId } : {}),
                idempotencyKey: bridgedIdempotencyKey(m.messageId),
              });
              counterpart.set(sent.messageId, m.messageId);
              counterpart.set(m.messageId, sent.messageId);
              if (sent.replayed) tally.replayed++;
              else tally.forwarded++;
            } catch (error) {
              if (!(error instanceof OrreryError && isPeerErrorCode(error.code))) throw error;
              // Refused at the far end: the sender hears it from the recipient's mirror. That
              // status message is the refusal's durable record, so the original is settled only
              // once it is written; a write that fails leaves the claim to be tried again (its
              // key makes a second write a replay).
              await ends[side].send(mirror, {
                to: [m.sender.participantId],
                kind: "status",
                body: `Message ${m.messageId} was not delivered across the delegation bridge: ${error.code}.`,
                inReplyTo: m.messageId,
                idempotencyKey: bridgedIdempotencyKey(`refused:${m.messageId}`),
              });
              tally.refused++;
            }
          }
          await ends[side].confirm(mirror, claimId);
        } catch (error) {
          // Some of the batch may have gone: back as possibly delivered; the keys make it a replay.
          // Never confirmed here: the journal says received only after every forward or refusal
          // in the batch was written.
          await ends[side].release(mirror, claimId, true).catch(() => undefined);
          throw error;
        }
      }
    }
  };

  const pass = async (): Promise<PeerBridgePass> => {
    recalled = false;
    const tally: Tally = { mirrored: 0, closed: 0, forwarded: 0, replayed: 0, refused: 0 };
    try {
      const [homeAll, remoteAll] = await Promise.all([options.home.participants(), options.remote.participants()]);
      const held = { home: recordedMirrors("home", homeAll), remote: recordedMirrors("remote", remoteAll) };
      const realOf = (all: readonly PeerParticipant[]) =>
        new Map(all.filter((p) => !p.bridged).map((p) => [p.participantId, p]));
      tally.mirrored += await register("remote", remoteAll, held.home);
      tally.mirrored += await register("home", homeAll, held.remote);
      // Read again: the mirrors registered just now are the ones forwarding goes through.
      const [homeNow, remoteNow] = await Promise.all([options.home.participants(), options.remote.participants()]);
      const now = { home: recordedMirrors("home", homeNow), remote: recordedMirrors("remote", remoteNow) };
      await forward("home", realOf(homeNow), now.home, now.remote, tally);
      await forward("remote", realOf(remoteNow), now.remote, now.home, tally);
      // Only then are the mirrors of participants that closed (or changed grant) closed.
      tally.closed += await reconcile("remote", remoteNow, now.home);
      tally.closed += await reconcile("home", homeNow, now.remote);
      return tally;
    } catch (error) {
      return { ...tally, interrupted: error instanceof Error ? error.message : String(error) };
    }
  };

  return {
    pump: () => {
      running ??= pass().finally(() => {
        running = undefined;
      });
      return running;
    },
  };
}

interface Tally {
  mirrored: number;
  closed: number;
  forwarded: number;
  replayed: number;
  refused: number;
}

/** A message that cannot go yet (its sender is not mirrored): the batch waits for the next pass. */
class BridgeRetry extends Error {}
