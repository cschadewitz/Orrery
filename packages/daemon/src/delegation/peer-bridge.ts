/**
 * The delegation bridge for peer collaboration (#376, plan §2.7; experimental flag
 * `peer-collaboration`): agents of a delegated remote run (#883) join the parent's collaboration
 * group. Each scope keeps its one home (the daemon that owns its root run); the bridge only moves
 * messages between the two.
 *
 * - **Mirrors.** Every participant of the bridged group on one side gets a mirror on the other: a
 *   participant registered with `bridged: { workspaceId, remoteParticipantId }`, whose id is
 *   derived from that origin (so registering it again returns the same one, and a reconnect or a
 *   delegating session recovered from its receipt finds it). A mirror carries the real participant's label, role and grant.
 *   Each pass reads both ends' recorded mirrors (matched by the other end's workspace and the
 *   origin participant), never a map kept in memory, so a recovered delegating session reconciles
 *   them too. A mirror whose participant went away or no longer has the same grant is retired
 *   (closed) before that pass forwards anything, so nothing goes through it under a grant its
 *   origin no longer holds. Only a mirror whose participant closed normally, with the same grant,
 *   drains first: the messages that participant sent before it closed (already admitted on its own
 *   side) still go out as its mirror in that pass, and the mirror closes after the forwarding.
 * - **Each delegated run's mirrors are its own.** One scope may hold the mirrors of several
 *   delegated runs, on the same remote too. An end lists only the mirrors registered under its own
 *   binding, so one run's bridge never reads another's as mirrors whose origin went away.
 * - **The end.** Once the delegated run ended and its last pass ran, `close` closes every mirror
 *   still open on both ends: nobody pumps them again. Each end is closed whatever the other does.
 * - **Forwarding is delivery to a mirror.** A message sent to a mirror waits in the mirror's
 *   mailbox like any other. The bridge claims it there, sends it on the other side as the
 *   sender's mirror to the real recipient, and confirms the claim. Each end admits it under its
 *   own rules and grants, so authority is checked at both ends (the remote under its enrolled
 *   principal, the home under the parent run owner).
 * - **Idempotent both ways.** The forwarded copy's idempotency key is the original message's id and
 *   the recipient's, and the far end's journal says who has one (`counterparts`). So a pass that
 *   forwarded and then lost its confirmation (a dropped connection, a delegating session recovered
 *   from its receipt) is a replay: one message for each recipient, never two. A claim that is never
 *   confirmed lapses and comes back by the service's own rules.
 * - **Its bounds.** A release before 0.12 put only the original's id in the key. `counterparts` reads a
 *   scope's first 10,000 messages and one answer holds 10,000 entries, so a copy that is not listed may
 *   still exist: before a message that came back is sent under the key of today, the far end is asked
 *   whether it holds the older one. If it does and nothing says whose copy that is, only a replay under
 *   the older key passes; anything else is refused and its sender told, rather than delivered twice. A
 *   key is held as long as the service keeps it (`idempotencyRetentionMs` after its message ended).
 * - **Refusals come back.** When the far end refuses a forward (the recipient closed, a limit,
 *   a grant), the sender gets a `status` message from the recipient's mirror saying so. That
 *   message is the refusal's durable record: the original is settled only once it is written,
 *   and a write that fails leaves the claim to be tried again (a repeat write is a replay). A failure that is not a refusal releases the claim
 *   as possibly delivered and ends the pass, to be tried again at the next.
 * - **What does not cross.** Artifact references do not cross daemons in this release: they are
 *   dropped and the body says how many. `inReplyTo` and `threadId` are translated to the other
 *   side's ids when this bridge forwarded the message they name; otherwise they are left out.
 *   The translation is read back from the journals when memory does not have it (a forwarded
 *   copy's key names its original, `counterparts`), so it survives a recovered delegating session.
 *   Only what a bridge's own mirrors sent is a copy: every other participant chooses its keys itself.
 *
 * Transport: a `PeerBridgeEnd` is what one side offers the pump. `localPeerBridgeEnd` serves it
 * over a `PeerService`; the remote end over the delegation connection is the protocol's (the
 * bridge methods, reserved minor 2.102), and the parent's `DaemonSession` runs `pump` on its poll.
 */
import {
  OrreryError,
  PeerMessageIdSchema,
  PeerParticipantIdSchema,
  RunCollaborationSchema,
  type RunCollaboration,
  isPeerErrorCode,
  type PeerAction,
  type PeerAttempt,
  type PeerBinding,
  type PeerCaller,
  type PeerClaimBatch,
  type PeerHandedMessage,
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
  /** Every participant of the bridged group on this side, with this bridge's own mirrors and no other's. */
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
   * Every forwarded copy this bridge's mirrors sent on this side, as `[copy id, what it copies]`, read
   * from its journal's first 10,000 messages (`bridgedCopy`, `bridgedOrigin`). A copy whose key names no
   * recipient is listed with the one it went to, then as its key has it: a release before 0.12 reads
   * only the latter, and lists nothing else. Absent: the translation is in memory only.
   */
  counterparts?(): Promise<readonly (readonly [string, string])[]>;
}

/** The prefix of a forwarded copy's idempotency key; `refused:` follows it for a refusal's status. */
const BRIDGE_KEY_PREFIX = "bridge:";

/** What a forwarded copy copies: the original message, for one of its recipients. */
export interface BridgedOrigin {
  readonly messageId: string;
  /** Absent from a copy that a release before 0.12 sent: its key names the message only. */
  readonly recipientId?: string;
}

/**
 * What a forwarded copy's key says it copies, `<message id>:<recipient id>`, or undefined for any
 * other key (a refusal's included). Says nothing of who sent it: only a bridge's own mirror sends copies.
 */
export function bridgedCopy(idempotencyKey: string): string | undefined {
  if (!idempotencyKey.startsWith(BRIDGE_KEY_PREFIX)) return undefined;
  const copied = idempotencyKey.slice(BRIDGE_KEY_PREFIX.length);
  return bridgedOrigin(copied) && copied;
}

/** `copied`, as `counterparts` gives it, read; undefined when it names no message. */
export function bridgedOrigin(copied: string): BridgedOrigin | undefined {
  const [messageId = "", recipientId, ...rest] = copied.split(":");
  if (rest.length > 0 || !PeerMessageIdSchema.safeParse(messageId).success) return undefined;
  if (recipientId === undefined) return { messageId };
  return PeerParticipantIdSchema.safeParse(recipientId).success ? { messageId, recipientId } : undefined;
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
}

/** `p` is a mirror this end registered: under its own binding and owner, not another bridge's. */
function registeredBy(p: PeerParticipant, options: LocalPeerBridgeEndOptions): boolean {
  return p.bridged !== undefined && p.ownerPrincipalId === options.ownerPrincipalId && ownMirror(p, options.binding);
}

/** `mirror` was registered under `binding`: by the bridge of that delegated step, not another's. */
function ownMirror(mirror: PeerParticipant, binding: LocalPeerBridgeEndOptions["binding"]): boolean {
  return (
    mirror.binding.kind === "step" &&
    mirror.binding.runId === binding.runId &&
    mirror.binding.delegationId === binding.delegationId
  );
}

/** A bridge end over this daemon's own `PeerService`. */
export function localPeerBridgeEnd(options: LocalPeerBridgeEndOptions): PeerBridgeEnd {
  const { service, scope } = options;
  return {
    workspaceId: options.workspaceId,
    participants: async () =>
      (await service.participants(scope.scopeId))
        .map((s) => s.participant)
        .filter((p) => p.groups.includes(options.group) && (!p.bridged || ownMirror(p, options.binding))),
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
      // Only what this bridge's own mirrors sent is a copy: any other participant chooses its keys
      // itself, so one that looks like a copy's says nothing.
      const mirrors = new Set(
        (await service.participants(scope.scopeId))
          .map((s) => s.participant)
          .filter((p) => registeredBy(p, options))
          .map((p) => p.participantId),
      );
      let cursor: string | undefined;
      for (let page = 0; page < 50; page++) {
        const found = await service.messages(scope.scopeId, { limit: 200, ...(cursor ? { cursor } : {}) });
        for (const m of found.items) {
          if (!mirrors.has(m.envelope.sender.participantId)) continue;
          const { messageId, idempotencyKey, recipients } = m.envelope;
          const copied = bridgedCopy(idempotencyKey);
          if (!copied) continue;
          if (!bridgedOrigin(copied)!.recipientId && recipients.length === 1)
            pairs.push([messageId, `${copied}:${recipients[0]}`]);
          pairs.push([messageId, copied]);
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

/**
 * `end`, held to `signal()` as read at each operation: once it aborts, the operation under way is no
 * longer waited for and no other starts, so a pass or a close over it stops there. An operation
 * already handed to the journal or the remote may still take effect; every one is safe to repeat.
 */
export function boundedPeerBridgeEnd(end: PeerBridgeEnd, signal: () => AbortSignal): PeerBridgeEnd {
  const within = async <T>(work: () => Promise<T>): Promise<T> => {
    const bound = signal();
    let stop: (() => void) | undefined;
    const stopped = new Promise<never>((_, reject) => {
      stop = () => reject(new Error("out of time"));
      if (bound.aborted) stop();
      else bound.addEventListener("abort", stop, { once: true });
    });
    try {
      return await (bound.aborted ? stopped : Promise.race([work(), stopped]));
    } finally {
      bound.removeEventListener("abort", stop!);
    }
  };
  const counterparts = end.counterparts?.bind(end);
  return {
    workspaceId: end.workspaceId,
    participants: () => within(() => end.participants()),
    mirror: (of, from) => within(() => end.mirror(of, from)),
    closeMirror: (mirror) => within(() => end.closeMirror(mirror)),
    claim: (as, limits) => within(() => end.claim(as, limits)),
    confirm: (as, claimId) => within(() => end.confirm(as, claimId)),
    release: (as, claimId, mayHaveReached) => within(() => end.release(as, claimId, mayHaveReached)),
    send: (as, message) => within(() => end.send(as, message)),
    ...(counterparts ? { counterparts: () => within(counterparts) } : {}),
  };
}

/** What closing the bridge did. */
export interface PeerBridgeClosing {
  /** Mirrors closed, on both ends. */
  readonly closed: number;
  /** The first failure of each end that could not be closed; closing again takes up what is left. */
  readonly failed: readonly string[];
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
  /**
   * The delegated run ended: close every mirror still open on both ends, whatever their origins'
   * state. What still waits for one becomes undeliverable. Never throws; safe to call again.
   */
  close(): Promise<PeerBridgeClosing>;
}

/**
 * The key a forwarded copy is admitted under: the original and the recipient, so a repeat is a
 * replay, and a message to several agents of the far end is copied for each of them.
 */
export function bridgedIdempotencyKey(messageId: string, recipientId: string): string {
  return `${BRIDGE_KEY_PREFIX}${messageId}:${recipientId}`;
}

/** The key of the `status` that tells a sender what was refused; the refused recipient's mirror sends it. */
function refusalKey(messageId: string): string {
  return `${BRIDGE_KEY_PREFIX}refused:${messageId}`;
}

function dropNote(dropped: number): string {
  return `\n\n(${dropped} artifact reference(s) not forwarded: references do not cross daemons)`;
}

export function createPeerBridge(options: PeerBridgeOptions): PeerBridge {
  /** What crossed the bridge, either way: a copy's id → its original's. */
  const originals = new Map<string, string>();
  /** The same from the other end: an original's id → its copies' ids, by recipient ("" when the key named none). */
  const copies = new Map<string, Map<string, string>>();
  const crossed = (copyId: string, { messageId, recipientId = "" }: BridgedOrigin) => {
    originals.set(copyId, messageId);
    copies.set(messageId, (copies.get(messageId) ?? new Map<string, string>()).set(recipientId, copyId));
  };
  /** Whether this pass already read the journals' copies (once per pass, only when memory misses). */
  let recalled = false;
  const recall = async (): Promise<void> => {
    if (recalled) return;
    recalled = true;
    for (const end of [options.home, options.remote])
      for (const [copyId, copied] of (await end.counterparts?.()) ?? []) {
        // Read here again: a remote of an older release lists any key that looks like a copy's.
        const origin = bridgedOrigin(copied);
        if (origin) crossed(copyId, origin);
      }
  };
  /**
   * The other side's id for `messageId`, in a message to `recipientId`: from memory, else from what
   * the journals record. Of several copies the recipient's own, else the latest.
   */
  const translate = async (messageId: string | undefined, recipientId: string): Promise<string | undefined> => {
    if (!messageId) return undefined;
    const exact = () => originals.get(messageId) ?? copies.get(messageId)?.get(recipientId);
    if (!exact()) await recall();
    return exact() ?? [...(copies.get(messageId)?.values() ?? [])].at(-1);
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
   * Where a recorded mirror stands against its origin as this pass read it:
   * - `live`: the origin is open with the same grant; the mirror carries messages both ways.
   * - `draining`: the origin closed with the same grant (its step ended). For the rest of this pass
   *   its mirror sends only what the origin had sent before it closed (already admitted on the
   *   origin's side), and what waits for it is refused by the far end; then it closes.
   * - `retired`: the mirror is closed, or its origin is gone or no longer has the same grant.
   *   Nothing is delivered through it.
   */
  const standing = (origin: PeerParticipant | undefined, mirror: PeerParticipant): "live" | "draining" | "retired" => {
    if (mirror.state === "closed" || !origin || !sameGrant(origin, mirror)) return "retired";
    return origin.state === "closed" ? "draining" : "live";
  };

  /**
   * Mirror `from`'s real participants on `to` that `to` does not record a mirror of yet (a
   * recovered delegating session starts from the recorded mirrors, not from memory).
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
   * Close the mirrors `to` records whose standing against their origin on `from` is `which`: the
   * `retired` ones before any forwarding (an origin gone or with another grant), the `draining`
   * ones after it (an origin that closed normally). A mirror never reopens.
   */
  const closeMirrors = async (
    from: Side,
    real: Map<string, PeerParticipant>,
    recorded: MirrorMap,
    which: "retired" | "draining",
  ): Promise<number> => {
    const to = other(from);
    let closed = 0;
    for (const [originId, mirror] of recorded) {
      if (mirror.state === "closed" || standing(real.get(originId), mirror) !== which) continue;
      await ends[to].closeMirror(callerOf(mirror));
      recorded.set(originId, { ...mirror, state: "closed" });
      closed++;
    }
    return closed;
  };

  /**
   * Whether `recipientId` has a copy of `m` already, from a pass whose confirmation was lost. The
   * journals say so, whatever the copy holds: a reference in it may be translated in another way by
   * now, and sending it again would then be refused for its content. `copy` sends it under a key, to
   * `recipientId` unless another is given.
   */
  const alreadyCopied = async (
    m: PeerHandedMessage,
    recipientId: string,
    sender: PeerCaller,
    copy: (idempotencyKey: string, to?: string) => Promise<PeerSendResult>,
  ): Promise<boolean> => {
    if (!m.redelivery) return false;
    await recall();
    const known = copies.get(m.messageId) ?? new Map<string, string>();
    if (known.has(recipientId)) return true;
    const unnamed = known.get("");
    // It went to another recipient: a release before 0.12 sent no more than one.
    if (unnamed && [...known].some(([to, copyId]) => to !== "" && copyId === unnamed)) return false;
    const older = `${BRIDGE_KEY_PREFIX}${m.messageId}`;
    // None is listed, but a list has an end: the far end says whether it holds the key. Asked with a
    // message from the sender to itself, which no release admits: a key that is held is a conflict, and
    // only then is the recipient looked at.
    if (!unnamed) {
      const held = await copy(older, sender.participantId).then(
        () => true,
        (error: unknown) => {
          if (error instanceof OrreryError && error.code === "PEER_IDEMPOTENCY_CONFLICT") return true;
          if (error instanceof OrreryError && error.code === "PEER_NOT_FOUND") return false;
          throw error;
        },
      );
      if (!held) return false;
    }
    // Nothing says whose it is. Sent again under its own key it is a replay, and this recipient's, or
    // refused. A refusal stands: it may be this recipient's all the same, who must not get it twice.
    const { messageId: copyId } = await copy(older);
    crossed(copyId, { messageId: m.messageId, recipientId });
    return true;
  };

  /** Forward what waits in `side`'s mirrors to the other side's real participants. */
  const forward = async (
    side: Side,
    real: Map<string, PeerParticipant>,
    farReal: Map<string, PeerParticipant>,
    held: MirrorMap,
    farHeld: MirrorMap,
    tally: Tally,
  ): Promise<void> => {
    const far = other(side);
    // `held`: real participant on `far` → its mirror on `side`. A retired one is never claimed
    // from (it is closed already). A draining one is: what waits for it goes to its closed origin,
    // where the far end refuses it and its sender hears why, as for any closed recipient.
    for (const [recipientId, record] of held) {
      if (standing(farReal.get(recipientId), record) === "retired") continue;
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
            // Checked against the sender's grant as this pass read it, not only the mirror's
            // record: a mirror whose origin is gone or has another grant sends nothing. A draining
            // one sends: its origin sent this before it closed, under the same grant.
            if (senderMirror && standing(real.get(m.sender.participantId), senderMirror) === "retired") {
              // Its sender's mirror is retired: settled, never delivered under the old grant.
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
            const inReplyTo = await translate(m.inReplyTo, recipientId);
            const threadId = await translate(m.threadId, recipientId);
            const dropped = m.artifactRefs.length + m.droppedRefs;
            const body = dropped > 0 ? `${m.body}${dropNote(dropped)}` : m.body;
            const copy = (idempotencyKey: string, to = recipientId) =>
              ends[far].send(as, {
                to: [to],
                body,
                kind: m.kind,
                priority: m.priority,
                intent: m.intent,
                ...(inReplyTo ? { inReplyTo } : {}),
                ...(threadId ? { threadId } : {}),
                idempotencyKey,
              });
            try {
              if (await alreadyCopied(m, recipientId, as, copy)) {
                tally.replayed++;
                continue;
              }
              const sent = await copy(bridgedIdempotencyKey(m.messageId, recipientId));
              crossed(sent.messageId, { messageId: m.messageId, recipientId });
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
                idempotencyKey: refusalKey(m.messageId),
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
      const real = { home: realOf(homeNow), remote: realOf(remoteNow) };
      // Retire first, from the same read forwarding uses: a mirror whose origin is gone or no longer
      // has the same grant is closed before anything is delivered through it, so a forwarding
      // failure below cannot keep it open either.
      tally.closed += await closeMirrors("remote", real.remote, now.home, "retired");
      tally.closed += await closeMirrors("home", real.home, now.remote, "retired");
      await forward("home", real.home, real.remote, now.home, now.remote, tally);
      await forward("remote", real.remote, real.home, now.remote, now.home, tally);
      // Only then do the mirrors of participants that closed normally close: what those sent before
      // they closed has gone. A pass that stopped part way leaves them open for the next pass.
      tally.closed += await closeMirrors("remote", real.remote, now.home, "draining");
      tally.closed += await closeMirrors("home", real.home, now.remote, "draining");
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
    close: async () => {
      let closed = 0;
      const failed: string[] = [];
      // Side by side: an end that is slow or gone takes none of the other's time.
      await Promise.all(
        (["home", "remote"] as const).map(async (side) => {
          try {
            for (const mirror of recordedMirrors(side, await ends[side].participants()).values()) {
              if (mirror.state === "closed") continue;
              await ends[side].closeMirror(callerOf(mirror));
              closed++;
            }
          } catch (error) {
            failed.push(`${side}: ${error instanceof Error ? error.message : String(error)}`);
          }
        }),
      );
      return { closed, failed };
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
