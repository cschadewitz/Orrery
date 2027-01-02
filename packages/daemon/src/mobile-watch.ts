/**
 * A device's invalidation feed (#472, protocol 2.122; experimental flag `mobile-companion`): what
 * `mobile.watch` starts on a socket. The transport (socket.ts) owns the connection and this owns
 * what travels on it, the way `Subscription` does for a desktop.
 *
 * A device is never sent a run notification. This turns each one into at most a
 * `mobile.invalidated`: a collection to reread, the run, and that run's position. No status, no
 * step, no question, no answer, no error and no event leaves; the phone learns that something
 * moved and reads it through the facade, which decides again what it may see.
 *
 * The rules, in the order a change meets them:
 *
 * 1. **Derived from the existing run notifications** (`notificationsFor`, and the live-input
 *    expiry), so the feed can never report something the desktop's stream would not.
 * 2. **A bounded intake, which no frame reflects.** A source event is turned into its
 *    collections and run at once, synchronously, and folded into at most one intake entry per
 *    collection and run, {@link MOBILE_WATCH_MAX_PENDING} entries at most. Nothing else of the
 *    event is kept. Nothing in the intake has passed the device's check yet, so nothing about it
 *    may reach the device: an entry past the bound is dropped silently ({@link MobileWatch.unheard}
 *    counts them, for diagnostics), with no frame, no `session` resync and no end of the feed.
 *    Otherwise a flood of runs the device may not read could make a run-scoped device see an
 *    overflow, which would tell it that something it cannot see was busy (the #2104 boundary).
 *    What a full intake costs is the change itself, whoever could have read it. Stopping the feed
 *    drops what is in the intake.
 * 3. **Admitted one by one, one at a time.** Each intake entry is put to the Authorizer's
 *    per-notification check for a device (`allowsMobileInvalidation`: `mobile.read`, and the run
 *    within the device's own scope) under the authority last seen, with at most one check in
 *    flight per feed. An entry the check refuses leaves nothing behind: no frame, no held state,
 *    no timer, no count toward any bound, and not even a read of the device's authority, so a
 *    refused run cannot change when a `policy` resync or the end of the feed happens either.
 *    Only admitted work is held after that, and only admitted work can fill a bound the device
 *    can see (rule 5).
 * 4. **Authority is rechecked once an entry is admitted**, and again before a held invalidation
 *    is sent: the window's follow-up waits for the same check again, in its own lane beside the
 *    intake, so a full intake never drops a change the device was already admitted for. A device
 *    that may no longer read ends the feed, and the socket closes. A device whose scope or
 *    policy moved is told to reread its session, and the invalidation decided under the old
 *    scope is dropped.
 * 5. **Coalesced, bounded by admitted work.** At most one invalidation for one collection and run
 *    per `MOBILE_INVALIDATION_INTERVAL_MS`. The first goes at once; what arrives inside the
 *    window is folded into one more, sent when the window closes, carrying the highest position
 *    seen. Past {@link MOBILE_WATCH_MAX_KEYS} admitted runs moving at once, the rest fold into
 *    one invalidation of the whole collection, so memory and frames stay bounded however many
 *    runs are in scope. That is the feed's only coarse signal, and it counts admitted runs only.
 *
 * Which notification invalidates what ({@link invalidationsFor}): a run's or a step's status
 * invalidates `runs`; a run's status also invalidates `attention` (a failed run is listed
 * there, and an ended run stops waiting); an input opened, answered or expired invalidates
 * `attention`; an artifact event invalidates `runs`. Agent output invalidates nothing: none of
 * it is in a mobile packet.
 */
import { publicEvent } from "@orrery/core";
import {
  EVENT_APPENDED,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  INPUT_OPENED,
  MOBILE_INVALIDATED,
  MOBILE_INVALIDATION_INTERVAL_MS,
  RUN_CHANGED,
  STEP_CHANGED,
  parseMobileInvalidated,
  type DaemonNotification,
  type MobileInvalidatedParams,
  type NotificationMessage,
} from "@orrery/protocol";
import { artifactEvent } from "./auth/artifact-projection.js";
import type { Principal } from "./auth/principal.js";
import { liveInputInvalidated, type LiveInputChangeSource } from "./live-input-notifications.js";
import type { MobileReadAuthority, MobileViewer } from "./mobile-facade.js";
import { notificationsFor } from "./notifications.js";
import type { SubscriptionSource } from "./subscriptions.js";

/** Runs (per collection) a feed tracks at once before it invalidates the whole collection. */
export const MOBILE_WATCH_MAX_KEYS = 256;
/**
 * Collection-and-run entries a feed's intake holds while they wait for their first check. An
 * entry past this is dropped silently: nothing in the intake has been admitted, so nothing about
 * it, its overflow included, may reach the device.
 */
export const MOBILE_WATCH_MAX_PENDING = 1024;

type Collection = MobileInvalidatedParams["collection"];

/** What one run notification invalidates. Empty: nothing a phone reads changed. */
export function invalidationsFor(
  notification: Pick<DaemonNotification, "method" | "params">,
): { collection: Collection; reason: string }[] {
  switch (notification.method) {
    case RUN_CHANGED:
      return [
        { collection: "runs", reason: "changed" },
        { collection: "attention", reason: "changed" },
      ];
    case STEP_CHANGED:
      return [{ collection: "runs", reason: "changed" }];
    case INPUT_OPENED:
    case INPUT_ANSWERED:
      return [{ collection: "attention", reason: "changed" }];
    case INPUT_INVALIDATED:
      return [{ collection: "attention", reason: "live-expired" }];
    case EVENT_APPENDED: {
      const type = (notification.params as { event?: { type?: unknown } }).event?.type;
      return typeof type === "string" && artifactEvent(type) ? [{ collection: "runs", reason: "changed" }] : [];
    }
    default:
      return [];
  }
}

export interface MobileWatchOptions {
  /** The engine's live feed. Nothing is replayed: a phone reads its snapshot after it watches. */
  source: Pick<SubscriptionSource, "subscribe">;
  liveInputs?: LiveInputChangeSource | undefined;
  /** The device as it is now. Throws once it may no longer read. */
  authority: MobileReadAuthority;
  /** The Authorizer's per-notification check for a device (`allowsMobileInvalidation`). */
  allows(principal: Principal, method: string, params: Record<string, unknown>): Promise<boolean>;
  /** Where frames go. The socket writes them; a test collects them. */
  send(message: NotificationMessage): void;
  /**
   * Called once, when the feed ended itself: `forbidden` because the device may no longer read,
   * `failed` because a change could not be decided. Either way the socket closes, so the phone
   * reconnects and rereads rather than trusting a feed that dropped something.
   */
  onEnded(reason: "forbidden" | "failed"): void;
  intervalMs?: number | undefined;
}

/** One collection and run waiting for its check, everything for it folded in. */
interface Pending {
  collection: Collection;
  runId: string | undefined;
  seq: number | undefined;
  reason: string;
  /** The check it must pass first. Absent for a whole collection or the session: no run in it. */
  check: { method: string; runId: string } | undefined;
}

interface Held {
  collection: Collection;
  runId: string | undefined;
  /** What arrived inside the window, to send when it closes. */
  pending:
    { seq: number | undefined; reason: string; check: { method: string; runId: string } | undefined } | undefined;
  timer: ReturnType<typeof setTimeout>;
}

export class MobileWatch {
  private readonly intervalMs: number;
  private readonly held = new Map<string, Held>();
  private readonly perCollection = new Map<Collection, number>();
  private detach: (() => void) | undefined;
  private detachLiveInputs: (() => void) | undefined;
  private viewer: MobileViewer | undefined;
  /** Heard and not yet checked, by collection and run, in arrival order. Bounded; never seen. */
  private readonly intake = new Map<string, Pending>();
  /**
   * Follow-ups of windows that closed: admitted once, waiting to be checked again before they are
   * sent. At most one per window that was open, so bounded by {@link MOBILE_WATCH_MAX_KEYS}.
   */
  private readonly rechecks = new Map<string, Pending>();
  /** Intake entries dropped because the intake was full. Diagnostics only; never sent. */
  private dropped = 0;
  /** The one drain deciding pending entries, while it runs: one check in flight at a time. */
  private draining: Promise<void> | undefined;
  private stopped = false;

  constructor(private readonly opts: MobileWatchOptions) {
    this.intervalMs = opts.intervalMs ?? MOBILE_INVALIDATION_INTERVAL_MS;
  }

  /**
   * Attach to the feed. Synchronous: when this returns, every later change is heard, which is
   * what lets `mobile.watch` answer and a snapshot read after it miss nothing.
   */
  start(viewer: MobileViewer): void {
    this.viewer = viewer;
    this.detach = this.opts.source.subscribe((event) => this.hear(() => notificationsFor(publicEvent(event), "")));
    this.detachLiveInputs = this.opts.liveInputs?.onInvalidated((target) =>
      this.hear(() => [liveInputInvalidated(target, "")]),
    );
  }

  /** Detach and drop whatever is held. Safe to call twice. */
  stop(): void {
    if (this.stopped) return;
    this.stopped = true;
    this.detach?.();
    this.detach = undefined;
    this.detachLiveInputs?.();
    this.detachLiveInputs = undefined;
    for (const entry of this.held.values()) clearTimeout(entry.timer);
    this.held.clear();
    this.perCollection.clear();
    // A check in flight finds the feed stopped when it returns, and sends nothing.
    this.intake.clear();
    this.rechecks.clear();
  }

  /**
   * Re-read the device's authority without waiting for a change: the socket calls this on its
   * revalidation timer, so a revoked enrollment ends an idle feed too, and a changed policy is
   * announced while nothing else moves.
   */
  check(): void {
    this.current();
  }

  /** Everything heard so far has been sent or dropped. For tests. */
  async settled(): Promise<void> {
    while (this.draining) await this.draining;
  }

  /** Intake entries waiting for their first check now. For tests: never above {@link MOBILE_WATCH_MAX_PENDING}. */
  get backlog(): number {
    return this.intake.size;
  }

  /** Admitted follow-ups waiting to be checked again before they are sent. For tests. */
  get rechecking(): number {
    return this.rechecks.size;
  }

  /** Intake entries dropped because the intake was full. For diagnostics; the device never learns it. */
  get unheard(): number {
    return this.dropped;
  }

  // ---------------------------------------------------------------- inside

  /**
   * A source event, synchronously: what it invalidates, folded into the bounded intake.
   * Nothing waits on a check here, so however slow the Authorizer is, one event costs at most
   * one pending entry per collection it touches.
   */
  private hear(notifications: () => readonly DaemonNotification[]): void {
    if (this.stopped) return;
    try {
      for (const notification of notifications()) {
        const targets = invalidationsFor(notification);
        const params = notification.params as Record<string, unknown>;
        const runId = params.runId;
        if (targets.length === 0 || typeof runId !== "string") continue;
        const seq = typeof params.seq === "number" && Number.isSafeInteger(params.seq) ? params.seq : undefined;
        for (const target of targets)
          this.take({
            collection: target.collection,
            runId,
            seq,
            reason: target.reason,
            check: { method: notification.method, runId },
          });
      }
    } catch {
      this.end("failed");
      return;
    }
    this.drain();
  }

  /**
   * Fold one unchecked entry into the intake, or drop it when the intake is full. The drop is
   * silent: whether the device could have read it is not known yet, so it must not be told.
   */
  private take(next: Pending): void {
    const key = `${next.collection}\n${next.runId ?? ""}`;
    const prior = this.intake.get(key);
    if (prior) {
      this.intake.set(key, fold(prior, next));
      return;
    }
    if (this.intake.size >= MOBILE_WATCH_MAX_PENDING) {
      this.dropped += 1;
      return;
    }
    this.intake.set(key, next);
  }

  /** Start the one drain if none runs. Its first entry is taken in this turn. */
  private drain(): void {
    if (this.draining || this.stopped) return;
    let done!: () => void;
    // Marked before the drain starts, so nothing it calls synchronously can start a second.
    this.draining = new Promise<void>((resolve) => (done = resolve));
    void this.decideAll()
      .catch(() => this.end("failed"))
      .finally(() => {
        this.draining = undefined;
        done();
      });
  }

  private async decideAll(): Promise<void> {
    while (!this.stopped) {
      // Admitted work first: a follow-up never waits behind a backlog of unchecked runs.
      const lane = this.rechecks.size > 0 ? this.rechecks : this.intake;
      const next = lane.entries().next();
      if (next.done) return;
      const [key, entry] = next.value;
      lane.delete(key);
      await this.decide(entry);
    }
  }

  /**
   * One entry: put to the check under the authority last seen, then, once admitted, the device
   * is read as it stands now and the entry is sent or folded into its window. A refused entry
   * returns before that read, so it changes nothing the device can observe.
   */
  private async decide(entry: Pending): Promise<void> {
    const before = this.viewer;
    if (this.stopped || !before) return;
    if (entry.check) {
      const allowed = await this.opts.allows(before.principal, entry.check.method, { runId: entry.check.runId });
      if (this.stopped || !allowed) return;
    }
    // Admitted. The device may have been revoked, or its scope moved, since that authority was
    // seen (or while the check ran).
    const after = this.current();
    if (!after) return;
    // Decided under a scope that no longer holds: the session invalidation `current` offered
    // (now or earlier) makes the phone reread everything, and this one is not sent.
    if (after !== before) return;
    this.offer(entry.collection, entry.runId, entry.seq, entry.reason, entry.check);
  }

  /**
   * The device as it is now, or `undefined` once the feed has ended. A device whose scope,
   * policy or credential expiry moved since the last look is told to reread its session.
   */
  private current(): MobileViewer | undefined {
    if (this.stopped) return undefined;
    let latest: MobileViewer;
    try {
      latest = this.opts.authority.current();
    } catch {
      this.end("forbidden");
      return undefined;
    }
    const held = this.viewer;
    if (held && sameAuthority(held, latest)) return held;
    this.viewer = latest;
    if (held) this.offer("session", undefined, undefined, "policy", undefined);
    return latest;
  }

  private end(reason: "forbidden" | "failed"): void {
    if (this.stopped) return;
    this.stop();
    this.opts.onEnded(reason);
  }

  /** Send now when this collection and run have no open window; otherwise fold into it. */
  private offer(
    collection: Collection,
    runId: string | undefined,
    seq: number | undefined,
    reason: string,
    check: { method: string; runId: string } | undefined,
  ): void {
    if (this.stopped) return;
    let key = `${collection}\n${runId ?? ""}`;
    let entry = this.held.get(key);
    if (!entry && runId !== undefined && (this.perCollection.get(collection) ?? 0) >= MOBILE_WATCH_MAX_KEYS) {
      // Too many runs moving at once to track each: reread the collection instead.
      [key, runId, seq, check] = [`${collection}\n`, undefined, undefined, undefined];
      entry = this.held.get(key);
    }
    if (entry) {
      const pending = entry.pending;
      entry.pending = {
        seq: mergeSeq(pending?.seq, seq),
        reason: pending ? mergeReason(pending.reason, reason) : reason,
        check,
      };
      return;
    }
    this.emit(collection, runId, seq, reason);
    const timer = setTimeout(() => this.close(key), this.intervalMs);
    // A window must not be what keeps the process alive at shutdown.
    timer.unref?.();
    this.held.set(key, { collection, runId, pending: undefined, timer });
    if (runId !== undefined) this.perCollection.set(collection, (this.perCollection.get(collection) ?? 0) + 1);
  }

  /** A window closed: forget it, and send what was folded into it, authorized again. */
  private close(key: string): void {
    const entry = this.held.get(key);
    if (!entry) return;
    this.held.delete(key);
    if (entry.runId !== undefined)
      this.perCollection.set(entry.collection, Math.max(0, (this.perCollection.get(entry.collection) ?? 1) - 1));
    const pending = entry.pending;
    if (!pending || this.stopped) return;
    // Up to a window old: the run may have left the device's scope since it was decided, so it
    // waits for its check again. It was admitted once, so it waits in its own lane, which the
    // intake's bound (and so unrelated activity) never touches.
    const next: Pending = { collection: entry.collection, runId: entry.runId, ...pending };
    const prior = this.rechecks.get(key);
    this.rechecks.set(key, prior ? fold(prior, next) : next);
    this.drain();
  }

  private emit(collection: Collection, runId: string | undefined, seq: number | undefined, reason: string): void {
    // The contract's own schema is the last word, as it is for a packet.
    const parsed = parseMobileInvalidated({
      collection,
      ...(runId !== undefined ? { runId } : {}),
      ...(runId !== undefined && seq !== undefined ? { seq } : {}),
      reason,
    });
    if (parsed.ok) this.opts.send({ kind: "notification", method: MOBILE_INVALIDATED, params: parsed.value });
  }
}

/** Two pending entries for one collection and run, as one. */
function fold(prior: Pending, next: Pending): Pending {
  return {
    ...next,
    seq: mergeSeq(prior.seq, next.seq),
    reason: mergeReason(prior.reason, next.reason),
    check: next.check ?? prior.check,
  };
}

/** The highest position seen. */
function mergeSeq(a: number | undefined, b: number | undefined): number | undefined {
  return a === undefined ? b : b === undefined ? a : Math.max(a, b);
}

/** The first reason held is kept, unless a plain change joins a narrower one. */
function mergeReason(a: string, b: string): string {
  return a === b ? a : "changed";
}

/** Whether two looks at a device show the same authority: who, which credential, what it may see. */
function sameAuthority(a: MobileViewer, b: MobileViewer): boolean {
  return (
    a.principal.id === b.principal.id &&
    a.principal.credentialId === b.principal.credentialId &&
    a.enrollmentId === b.enrollmentId &&
    a.policyRevision === b.policyRevision &&
    a.artifactBodies === b.artifactBodies &&
    a.credentialExpiresAt === b.credentialExpiresAt &&
    JSON.stringify(a.principal.scope) === JSON.stringify(b.principal.scope)
  );
}
