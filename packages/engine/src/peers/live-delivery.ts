/**
 * Live delivery into a running turn (#1854; experimental flag `peer-collaboration`): the one engine
 * module through which text reaches a step's turn while it runs, for a peer's steer request and for
 * an operator's guidance alike (plan §7: one module, two sources).
 *
 * - **Sources.** `{ kind: "peer" }`: messages waiting for the step's participant whose sender asked
 *   for `intent: "steer"`; they are claimed `via: "steer"`, framed as a checkpoint block (the same
 *   frame and notice), and handed to the turn. `{ kind: "operator", ... }`: a person's guidance, for
 *   any agent step, in a collaboration group or not.
 * - **Outcomes.** `steered`: the running turn took it. `queued-for-checkpoint`: it goes with the
 *   step's next prompt instead (a peer message stays `pending` in its mailbox, an operator's words
 *   are held by the session or here, `takeQueued`). `refused`: it goes nowhere, and the caller
 *   says why.
 * - **Never a second prompt.** Nothing here calls `prompt`. Text reaches a turn only through the
 *   session's native steer (`AgentSession.steer`): Codex app-server's `turn/steer`, the Claude
 *   Agent SDK's PostToolUse hook (`liveSteer`; the spike in the plan's notes says why that and not
 *   a queued user message). A route with none (ACP, the stdio shim) falls back to the checkpoint.
 * - **Opt-in, bounded, audited.** Only a node that opted in (`collaboration.steer`, or the step's
 *   own opt-in outside a group) takes steers; at most `steersPerStep` per visit and
 *   `steersPerMinute` per recipient. A peer steer over the bounds is delivered at the checkpoint
 *   as an inbox message; an operator's is refused. Every attempt is audited: ids, counts and
 *   outcomes, never the text.
 * - **One admission budget for a person's words.** An operator's guidance takes a share of the
 *   same bounds whether the turn took it or it is held for the next prompt (queued here, or held
 *   by the session itself, `next-prompt`): accepted guidance is admitted text either way, so a
 *   route with no native steer cannot pile more into the next prompt than a steering route could
 *   send into the turn. Only guidance that surely went nowhere (a refusal, or a send that failed
 *   before it could have reached the session) gives its share back. A peer steer request that
 *   falls back to the checkpoint stays an inbox message, bounded by the mailbox, not here.
 * - **Confirmation order.** A peer batch is claimed first (`via: "steer"`, which the service limits
 *   to steer requests; a batch that holds anything else goes back untouched), then handed to the
 *   turn, then confirmed only when the session says it was steered. A turn that ends before it
 *   could take the batch releases it untouched (`not-steered`); an unknown answer (always, on the
 *   Claude Agent SDK's hook, which Claude Code never confirms) or an error after the words may
 *   have gone releases it as possibly delivered, so it comes back marked as a possible repeat.
 * - **Shares of the bounds** are taken before the first await and given back by identity whenever
 *   nothing was handed off: no steer request, a turn that ended, a mailbox read or claim that
 *   failed, a refusal before the send. A person's guidance held for the next prompt was handed
 *   off, so it keeps its share.
 */
import { OrreryError, type PeerCaller, type PeerHandedMessage, type PeerLimits, type RunActor } from "@orrery/core";
import { personGuidance, type AgentSession, type SteerResult } from "@orrery/agents";
import { peerCheckpointBlock, promptMayHaveReached, type StepPeerDelivery } from "./checkpoint.js";

/** Who is sending into the running turn. */
export type LiveSource =
  | { readonly kind: "peer" }
  | {
      readonly kind: "operator";
      readonly principalId: string;
      readonly text: string;
      /**
       * Who approved the words and the route they came by (#1888), kept with them while they wait
       * here for the step's next prompt, so the run's log can say of each whether it went with that
       * prompt or was dropped. Never the words.
       */
      readonly actor?: RunActor;
      readonly route?: "operator" | "coordinator";
    };

/**
 * A person's guidance held here for the step's next prompt (#1888): the framed text that prompt
 * sends, and who approved it and how it came, for the run's log.
 */
export interface QueuedGuidance {
  readonly text: string;
  readonly actor?: RunActor;
  readonly route?: "operator" | "coordinator";
}

export type LiveOutcome =
  | {
      readonly outcome: "steered";
      /** The peer messages the turn took; empty for an operator's words. */
      readonly messageIds: readonly string[];
      /** Set when the session could not say whether the words reached the turn (`unknown`). */
      readonly uncertain?: string;
    }
  | {
      readonly outcome: "queued-for-checkpoint";
      readonly reason: string;
      readonly messageIds: readonly string[];
      /**
       * An operator's words held here (`takeQueued`), not by the session (#1888): the step's next
       * prompt takes them, or the step's let-go drops them, and either is told in the run's log.
       */
      readonly heldHere?: true;
    }
  | {
      readonly outcome: "refused";
      readonly code: "NOT_SUPPORTED" | "PEER_LIMIT" | "RUN_STATE" | "PEER_UNSUPPORTED";
      readonly reason: string;
    };

/** One attempt, for the audit trail. Never the text. */
export interface LiveAuditEntry {
  readonly stepRunId: string;
  readonly nodeId: string;
  readonly source: LiveSource["kind"];
  readonly principalId?: string;
  readonly participantId?: string;
  readonly turnId?: string;
  readonly outcome: LiveOutcome["outcome"];
  readonly reason?: string;
  readonly messageIds: readonly string[];
  /** Of `messageIds`, those handed over before by a claim that may have reached the agent. */
  readonly redeliveries?: number;
  /** UTF-8 bytes handed to the session (0 when nothing was). */
  readonly bytes: number;
}

/** The step a live delivery serves. */
export interface LiveTarget {
  readonly stepRunId: string;
  readonly nodeId: string;
  /** The node opted in to in-turn steering. Default off everywhere. */
  readonly steer: boolean;
  /** The step's participant, when it joined a collaboration group. Peer sources need it. */
  readonly peers?: StepPeerDelivery;
}

export interface LiveDeliveryOptions {
  readonly limits: Pick<PeerLimits, "steersPerStep" | "steersPerMinute">;
  /** Milliseconds since the epoch. Default `Date.now`. */
  readonly now?: () => number;
  /** Every attempt, after it settled. Must not throw. */
  readonly audit?: (entry: LiveAuditEntry) => void;
}

/** The session as live delivery uses it. */
export type LiveSession = Pick<AgentSession, "steer">;

export interface LiveDelivery {
  /**
   * The step's session runs a turn (the executor calls this as it sends the prompt). Peer steer
   * requests that arrive while it runs are tried as they arrive. The returned `end` is called when
   * the turn is over: it waits for any steer in flight to settle, so the checkpoint that follows
   * sees every message the turn did not take.
   */
  turn(session: LiveSession, turnId: string, onSteered?: (entry: LiveAuditEntry) => void): () => Promise<void>;
  /** Try to reach the running turn now. */
  deliver(source: LiveSource, signal?: AbortSignal): Promise<LiveOutcome>;
  /** Operator guidance queued here for the next prompt (a session with no native steer). Taken once. */
  takeQueued(): QueuedGuidance[];
  /**
   * Put back guidance a prompt took but never handed to the session (a `prompt.pre` block, a
   * failure before the send), ahead of anything queued since, so the step's let-go tells it dropped.
   */
  requeue(items: readonly QueuedGuidance[]): void;
  /**
   * Steers taken this visit (`steered` and uncertain). A person's guidance held for the next prompt
   * is not a steer, though it holds a share of the same bounds.
   */
  steers(): number;
}

const MINUTE = 60_000;
const PEEK_PAGES = 10;

function bytes(text: string): number {
  return Buffer.byteLength(text, "utf8");
}

/**
 * What the audit says of a failure: Orrery's error code when there is one, else a fixed phrase.
 * Never an error's own message, which can carry anything (a path, a provider's or a store's text),
 * and never a reason a session wrote: the audit is durable, so it holds only this module's words.
 */
function failureCode(error: unknown): string {
  return error instanceof OrreryError ? error.code : "an unexpected error";
}

/** The audit's fixed words for what a session answered, whatever reason it gave with it. */
const SESSION_SAID = {
  "not-steered": "the session could not take it",
  "next-prompt": "the session held it for its next prompt",
  unknown: "whether the turn took it is unknown",
} as const;

/** A share of the steering bounds, held from the check until it is spent or given back. */
interface BudgetShare {
  readonly at: number;
}

/** A live delivery for one step visit. */
export function createLiveDelivery(target: LiveTarget, options: LiveDeliveryOptions): LiveDelivery {
  const now = options.now ?? Date.now;
  type Live = { session: LiveSession; turnId: string; onSteered?: (entry: LiveAuditEntry) => void };
  let live: Live | undefined;
  /**
   * Every share of the bounds taken this visit and not given back, by identity, peer and operator
   * alike: reserved before anything asynchronous, so two attempts can never pass on one check.
   */
  const shares = new Set<BudgetShare>();
  /** Of `shares`, those of a person's guidance held for the next prompt rather than steered. */
  const heldShares = new Set<BudgetShare>();
  const queued: QueuedGuidance[] = [];
  /**
   * The peer steer under way, reserved synchronously before its first await, so there is never
   * more than one and `end` waits for it. Only its owner clears it.
   */
  let inFlight: { readonly done: Promise<void> } | undefined;
  let again = false;
  /** Messages a turn could not take: not tried again in the same turn (the checkpoint has them). */
  const tried = new Set<string>();
  let unsubscribe: (() => void) | undefined;

  const audit = (entry: LiveAuditEntry) => {
    try {
      options.audit?.(entry);
    } catch {
      // An audit sink that throws never changes the outcome.
    }
  };

  /**
   * Takes one share of the bounds now, synchronously, or says why none may go. A share is spent
   * when words may have reached a turn, and given back (`release`) when they surely did not.
   */
  const reserve = (): { share: BudgetShare } | { bound: string } => {
    if (options.limits.steersPerStep <= 0 || options.limits.steersPerMinute <= 0)
      return { bound: "steering is turned off" };
    if (shares.size >= options.limits.steersPerStep)
      return { bound: `this step visit took its ${options.limits.steersPerStep} steer(s) (steersPerStep)` };
    const since = now() - MINUTE;
    let lastMinute = 0;
    for (const s of shares) if (s.at > since) lastMinute++;
    if (lastMinute >= options.limits.steersPerMinute)
      return {
        bound: `this step took ${options.limits.steersPerMinute} steer(s) in the last minute (steersPerMinute)`,
      };
    const share = { at: now() };
    shares.add(share);
    return { share };
  };
  const giveBack = (share: BudgetShare) => void shares.delete(share);

  /** Is a steer request from another participant waiting for `caller`, not tried this turn? */
  const steerWaiting = async (caller: PeerCaller): Promise<boolean> => {
    const service = target.peers!.service;
    let cursor: string | undefined;
    for (let page = 0; page < PEEK_PAGES; page++) {
      const found = await service.messages(caller.scopeId, {
        participantId: caller.participantId,
        state: "pending",
        limit: 200,
        ...(cursor ? { cursor } : {}),
      });
      for (const m of found.items)
        if (
          m.envelope.intent === "steer" &&
          m.deliveries[caller.participantId]?.state === "pending" &&
          !tried.has(m.envelope.messageId)
        )
          return true;
      if (!found.nextCursor) return false;
      cursor = found.nextCursor;
    }
    return false;
  };

  const queuedPeer = (reason: string, messageIds: readonly string[] = []): LiveOutcome => ({
    outcome: "queued-for-checkpoint",
    reason,
    messageIds,
  });

  const deliverPeer = (signal?: AbortSignal): Promise<LiveOutcome> => {
    // Everything up to the reservation is synchronous: no await between the checks and taking
    // the slot and the share, so overlapping calls cannot pass on the same checks.
    const peers = target.peers;
    if (!peers)
      return Promise.resolve({
        outcome: "refused",
        code: "PEER_UNSUPPORTED",
        reason: "the step is not in a collaboration group",
      });
    const caller = peers.caller();
    if (!caller)
      return Promise.resolve({ outcome: "refused", code: "RUN_STATE", reason: "the step let go of its participant" });
    if (!target.steer) return Promise.resolve(queuedPeer("the node did not opt in to steering (collaboration.steer)"));
    const turn = live;
    if (!turn) return Promise.resolve(queuedPeer("no turn is running"));
    if (!turn.session.steer) return Promise.resolve(queuedPeer("the agent's route has no native steer"));
    if (inFlight) {
      again = true;
      return Promise.resolve(queuedPeer("a steer is already in flight; tried again when it settles"));
    }
    const reserved = reserve();
    let settle!: () => void;
    const mine = { done: new Promise<void>((resolve) => (settle = resolve)) };
    inFlight = mine;
    const run = async (): Promise<LiveOutcome> => {
      const base = {
        stepRunId: target.stepRunId,
        nodeId: target.nodeId,
        source: "peer" as const,
        participantId: caller.participantId,
        turnId: turn.turnId,
      };
      if ("bound" in reserved) {
        // Nothing claimed: the messages stay pending for the checkpoint, as inbox messages.
        if (await steerWaiting(caller))
          audit({ ...base, outcome: "queued-for-checkpoint", reason: reserved.bound, messageIds: [], bytes: 0 });
        return queuedPeer(reserved.bound);
      }
      const share = reserved.share;
      let batch: Awaited<ReturnType<typeof peers.service.claim>>;
      try {
        // A cheap look first, so a change that brought no steer request claims nothing. Never the
        // gate: what the claim hands over is checked below, and the service's `via: "steer"`
        // claim is what takes only steer requests.
        if (!(await steerWaiting(caller))) {
          giveBack(share);
          return queuedPeer("no steer request is waiting");
        }
        if (live !== turn) {
          giveBack(share);
          return queuedPeer("the turn ended");
        }
        batch = await peers.service.claim(caller, {
          via: "steer",
          maxMessages: peers.limits.maxBatchMessages,
          maxBytes: peers.limits.maxBatchBytes,
        });
      } catch (error) {
        // The mailbox could not be read or claimed: nothing was handed off, so no steer was
        // taken and the share goes back. The messages stay where they were (a claim that may have
        // been written lapses back to pending), so the checkpoint delivers them.
        giveBack(share);
        const reason = `the mailbox could not be read (${failureCode(error)}); the checkpoint delivers it`;
        audit({ ...base, outcome: "queued-for-checkpoint", reason, messageIds: [], bytes: 0 });
        return queuedPeer(reason);
      }
      if (!batch.claimId || batch.messages.length === 0) {
        giveBack(share);
        return queuedPeer("no steer request is waiting");
      }
      const claimId = batch.claimId;
      const ids = batch.messages.map((m: PeerHandedMessage) => m.messageId);
      const entry = (outcome: LiveOutcome["outcome"], reason: string | undefined, sent: number): LiveAuditEntry => ({
        ...base,
        outcome,
        ...(reason ? { reason } : {}),
        messageIds: ids,
        redeliveries: batch.messages.filter((m) => m.redelivery).length,
        bytes: sent,
      });
      /** `reason` is this module's own words, for the audit; `told` is what the caller hears. */
      const back = async (
        reason: string,
        mayHaveReached: boolean,
        sent: number,
        told = reason,
      ): Promise<LiveOutcome> => {
        for (const id of ids) tried.add(id);
        if (!mayHaveReached) giveBack(share);
        // A release that fails leaves the claim to lapse at its deadline, marked as a possible repeat.
        await peers.service.release(caller, claimId, { mayHaveReached }).catch(() => undefined);
        audit(entry("queued-for-checkpoint", reason, sent));
        return queuedPeer(told, ids);
      };
      // Only steer requests go into a running turn, and none this turn could not take already:
      // anything else in the batch sends the whole batch back untouched, to the checkpoint.
      if (batch.messages.some((m) => m.intent !== "steer"))
        return back("the claim held messages that did not ask to steer", false, 0);
      if (batch.messages.some((m) => tried.has(m.messageId)))
        return back("this turn could not take these already", false, 0);
      // The turn is checked again last thing before the words go: one that ended takes nothing.
      if (live !== turn || !turn.session.steer) return back("the turn ended", false, 0);
      const block = peerCheckpointBlock(batch.messages, (peers.now ?? Date.now)());
      let result: SteerResult;
      try {
        result = await turn.session.steer(block, {
          from: "peer",
          holdForNext: false,
          ...(signal ? { signal } : {}),
        });
      } catch (error) {
        const may = promptMayHaveReached(error);
        return back(`the steer failed (${failureCode(error)})`, may, may ? bytes(block) : 0);
      }
      switch (result.outcome) {
        case "steered": {
          // The words reached the turn whatever the mailbox says now. A confirm that fails leaves
          // the claim to lapse, so the batch comes back marked as a possible repeat.
          const confirmed = await peers.service.confirm(caller, claimId).then(
            () => true,
            () => false,
          );
          const uncertain = confirmed ? undefined : "steered, but its receipt could not be recorded";
          const done = entry("steered", uncertain, bytes(block));
          audit(done);
          turn.onSteered?.(done);
          return { outcome: "steered", messageIds: ids, ...(uncertain ? { uncertain } : {}) };
        }
        case "not-steered":
          return back(SESSION_SAID["not-steered"], false, 0, result.reason ?? SESSION_SAID["not-steered"]);
        default:
          // `unknown` (it may have reached the turn), or a session that held it for its next
          // prompt despite `holdForNext: false`: back as a possible repeat.
          return back(SESSION_SAID[result.outcome], true, bytes(block), result.reason ?? SESSION_SAID[result.outcome]);
      }
    };
    return run().finally(() => {
      if (inFlight === mine) inFlight = undefined;
      settle();
      const retry = again && live === turn;
      again = false;
      if (retry) void deliverPeer().catch(() => undefined);
    });
  };

  const deliverOperator = async (
    source: Extract<LiveSource, { kind: "operator" }>,
    signal?: AbortSignal,
  ): Promise<LiveOutcome> => {
    const turn = live;
    const base = {
      stepRunId: target.stepRunId,
      nodeId: target.nodeId,
      source: "operator" as const,
      principalId: source.principalId,
      ...(turn ? { turnId: turn.turnId } : {}),
      messageIds: [] as string[],
    };
    const refuse = (code: Extract<LiveOutcome, { outcome: "refused" }>["code"], reason: string): LiveOutcome => {
      audit({ ...base, outcome: "refused", reason, bytes: 0 });
      return { outcome: "refused", code, reason };
    };
    const words = source.text.trim();
    if (!words) return refuse("NOT_SUPPORTED", "there is nothing to send: the guidance is empty");
    if (!target.steer) return refuse("NOT_SUPPORTED", "the node did not opt in to steering");
    const reserved = reserve();
    if ("bound" in reserved) return refuse("PEER_LIMIT", reserved.bound);
    const share = reserved.share;
    // Held for the next prompt, here or by the session: accepted, so it keeps its share (the bounds
    // are one budget for every word a person sends this visit, whichever way it travels).
    const hold = (reason: string, told = reason): LiveOutcome => {
      heldShares.add(share);
      queued.push({
        text: personGuidance(words),
        ...(source.actor ? { actor: source.actor } : {}),
        ...(source.route ? { route: source.route } : {}),
      });
      audit({ ...base, outcome: "queued-for-checkpoint", reason, bytes: 0 });
      return { outcome: "queued-for-checkpoint", reason: told, messageIds: [], heldHere: true };
    };
    if (!turn) return hold("no turn is running");
    if (!turn.session.steer) return hold("the agent's route has no native steer");
    let result: SteerResult;
    try {
      result = await turn.session.steer(words, { from: "person", ...(signal ? { signal } : {}) });
    } catch (error) {
      if (!promptMayHaveReached(error)) giveBack(share);
      if (error instanceof OrreryError && error.code === "RUN_STATE")
        return refuse("RUN_STATE", "the session could not take it (RUN_STATE)");
      throw error;
    }
    switch (result.outcome) {
      case "steered":
        audit({ ...base, outcome: "steered", bytes: bytes(words) });
        return { outcome: "steered", messageIds: [] };
      case "unknown": {
        const uncertain = result.reason ?? SESSION_SAID.unknown;
        audit({ ...base, outcome: "steered", reason: SESSION_SAID.unknown, bytes: bytes(words) });
        return { outcome: "steered", messageIds: [], uncertain };
      }
      case "next-prompt": {
        // The session holds it for its next prompt itself: accepted, so it keeps its share.
        heldShares.add(share);
        audit({ ...base, outcome: "queued-for-checkpoint", reason: SESSION_SAID["next-prompt"], bytes: 0 });
        return {
          outcome: "queued-for-checkpoint",
          reason: result.reason ?? SESSION_SAID["next-prompt"],
          messageIds: [],
        };
      }
      case "not-steered":
        return hold(SESSION_SAID["not-steered"], result.reason ?? SESSION_SAID["not-steered"]);
    }
  };

  return {
    turn(session, turnId, onSteered) {
      const mine: Live = { session, turnId, ...(onSteered ? { onSteered } : {}) };
      live = mine;
      tried.clear();
      const peers = target.peers;
      if (peers && target.steer && session.steer) {
        const caller = peers.caller();
        unsubscribe?.();
        unsubscribe = caller
          ? peers.service.onChange((change) => {
              if (change.scopeId === caller.scopeId && live === mine) void deliverPeer().catch(() => undefined);
            })
          : undefined;
        // What arrived between the prompt's checkpoint and now.
        void deliverPeer().catch(() => undefined);
      }
      return async () => {
        if (live === mine) {
          live = undefined;
          unsubscribe?.();
          unsubscribe = undefined;
        }
        again = false;
        while (inFlight) await inFlight.done;
      };
    },
    deliver: (source, signal) => (source.kind === "peer" ? deliverPeer(signal) : deliverOperator(source, signal)),
    takeQueued: () => queued.splice(0),
    requeue: (items) => void queued.unshift(...items),
    steers: () => shares.size - heldShares.size,
  };
}
