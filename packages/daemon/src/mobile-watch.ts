/**
 * A device's invalidation feed (#472, protocol 2.122; incubating flag `mobile-companion`): what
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
 * 2. **Authorized one by one.** Each notification passes the Authorizer's per-notification check
 *    for a device (`allowsMobileInvalidation`: `mobile.read`, and the run within the device's own
 *    scope) before it counts. A run outside the scope produces nothing: no frame, no held state
 *    and no timer.
 * 3. **Authority is rechecked after the await** that check takes, and again before a held
 *    invalidation is sent. A device that may no longer read ends the feed, and the socket
 *    closes. A device whose scope or policy moved is told to reread its session, and the
 *    invalidation that was being decided under the old scope is dropped.
 * 4. **Coalesced.** At most one invalidation for one collection and run per
 *    `MOBILE_INVALIDATION_INTERVAL_MS`. The first goes at once; what arrives inside the window
 *    is folded into one more, sent when the window closes, carrying the highest position seen.
 *    Past {@link MOBILE_WATCH_MAX_KEYS} runs moving at once, the rest fold into one invalidation
 *    of the whole collection, so memory and frames stay bounded however many runs are in scope.
 *
 * Which notification invalidates what ({@link invalidationsFor}): a run's or a step's status
 * invalidates `runs`; a run's status also invalidates `attention` (a failed run is listed
 * there, and an ended run stops waiting); an input opened, answered or expired invalidates
 * `attention`; an artifact event invalidates `runs`. Agent output invalidates nothing: none of
 * it is in a mobile packet.
 */
import { publicEvent, type OrreryEvent } from "@orrery/core";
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
  /** Changes are decided one after another: the check awaits, and frames must not race it. */
  private queue: Promise<void> = Promise.resolve();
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
    this.detach = this.opts.source.subscribe((event) => this.enqueue(() => this.onEvent(event)));
    this.detachLiveInputs = this.opts.liveInputs?.onInvalidated((target) =>
      this.enqueue(() => this.decide([liveInputInvalidated(target, "")])),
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
  }

  /**
   * Re-read the device's authority without waiting for a change: the socket calls this on its
   * revalidation timer, so a revoked enrollment ends an idle feed too, and a changed policy is
   * announced while nothing else moves.
   */
  check(): void {
    this.current();
  }

  /** Everything decided so far has been sent or dropped. For tests. */
  settled(): Promise<void> {
    return this.queue;
  }

  // ---------------------------------------------------------------- inside

  private enqueue(work: () => Promise<void>): void {
    if (this.stopped) return;
    this.queue = this.queue.then(work).catch(() => this.end("failed"));
  }

  private onEvent(raw: OrreryEvent): Promise<void> {
    return this.decide(notificationsFor(publicEvent(raw), ""));
  }

  private async decide(notifications: readonly DaemonNotification[]): Promise<void> {
    for (const notification of notifications) {
      const targets = invalidationsFor(notification);
      if (targets.length === 0) continue;
      const params = notification.params as Record<string, unknown>;
      const runId = params.runId;
      if (typeof runId !== "string") continue;
      const before = this.current();
      if (!before) return;
      const allowed = await this.opts.allows(before.principal, notification.method, params);
      // After the await: the device may have been revoked, or its scope moved, while it ran.
      const after = this.current();
      if (!after) return;
      // Decided under a scope that no longer holds: the session invalidation `current` just
      // offered makes the phone reread everything, and this one is not sent.
      if (after !== before || !allowed) continue;
      const seq = typeof params.seq === "number" && Number.isSafeInteger(params.seq) ? params.seq : undefined;
      for (const target of targets)
        this.offer(target.collection, runId, seq, target.reason, { method: notification.method, runId });
    }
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
        seq: pending?.seq === undefined ? seq : seq === undefined ? pending.seq : Math.max(pending.seq, seq),
        // The first reason held is kept, unless a plain change joins a narrower one.
        reason: pending && pending.reason !== reason ? "changed" : reason,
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
    if (!pending) return;
    this.enqueue(async () => {
      const before = this.current();
      if (!before) return;
      if (pending.check) {
        // Up to a window old: the run may have left the device's scope since it was decided.
        const allowed = await this.opts.allows(before.principal, pending.check.method, { runId: pending.check.runId });
        if (this.current() !== before || !allowed) return;
      }
      this.offer(entry.collection, entry.runId, pending.seq, pending.reason, pending.check);
    });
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

/** Whether two looks at a device show the same authority: who, which credential, what it may see. */
function sameAuthority(a: MobileViewer, b: MobileViewer): boolean {
  return (
    a.principal.id === b.principal.id &&
    a.principal.credentialId === b.principal.credentialId &&
    a.enrollmentId === b.enrollmentId &&
    a.policyRevision === b.policyRevision &&
    a.credentialExpiresAt === b.credentialExpiresAt &&
    JSON.stringify(a.principal.scope) === JSON.stringify(b.principal.scope)
  );
}
