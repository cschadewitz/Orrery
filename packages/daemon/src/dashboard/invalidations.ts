/**
 * The dashboard's invalidations (#2007, protocol 2.152, docs/adr/0015-daemon-dashboard.md): who is
 * told that something they read went stale, and when.
 *
 * A watcher is one caller that asked to hear `dashboard.invalidated`: a bearer connection that
 * called `dashboard.watch` on `/socket`, or a browser session's event stream. This module is the
 * one place that decides what each is sent. It owns no connection: a transport hands it a
 * {@link WatchSubscriber} (how to read the caller's credential now, and where a frame goes) and
 * closes the {@link DashboardWatch} it gets back when its connection ends.
 *
 * The rules it holds:
 *
 * - **An invalidation names what to reread and carries nothing of it.** A frame is built here
 *   from a collection name, a run id and that run's event position, and sealed with the
 *   contract's schema before it is sent. No field of the event that caused it is kept: not its
 *   type, its status, its payload or its time.
 * - **Derived from the notifications a `subscribe` already sends**, and under their check. An
 *   event becomes the same `run.changed`, `step.changed`, `input.opened` or `input.answered`
 *   `notificationsFor` makes of it; a lapsed live ask is `input.invalidated`; an agent's health is
 *   `agent.changed`. Each is put to `Authorizer.allowsNotification` as this watcher, so a change
 *   to a run reaches only a caller whose own reads show that run, and an agent's only one that
 *   holds `agents.read`. {@link DASHBOARD_INVALIDATION_SOURCES} says which collections each names.
 * - **The caller is read again before every frame.** Its credential, then its grants: a
 *   credential that is revoked or expired sends nothing more (the transport closes), and one
 *   whose permissions or scope changed, narrower or wider, gets one `session` invalidation and
 *   the watch ends. The authorization check itself is made when a frame is due, not when the
 *   event arrives, so it is the last thing before the frame. A transport asks the same of an
 *   idle watch on its revalidation interval ({@link DashboardWatch.check}).
 * - **Coalesced, and bounded.** One run's changes are released at most once a second
 *   ({@link ChangeCoalescer}), so a burst costs two checks and two frames for that run. A
 *   collection that takes no run (`overview`, `agents`) is sent at most once a second however
 *   many runs caused it. A watcher holds changes for at most `maxPendingRuns` runs; past that it
 *   gets one `session` invalidation with `overflow` and the watch ends, because a dropped change
 *   cannot be told from one the caller may not see. A watcher whose connection has stopped
 *   reading ends the same way, so its frames do not pile up in memory. Watchers are counted, per
 *   credential and in all, and one past either limit is refused.
 * - **Nothing is replayed and nothing ticks.** A watcher hears what happens while it watches.
 *   A state only the clock changes (a lapsed lease, a stale host metric) is no event, so it is no
 *   invalidation: a timer here only ever releases a change that was already held.
 * - **One listener on each source**, attached while there is a watcher and detached with the
 *   last one. A daemon nobody watches does no work per event.
 */
import type { OrreryEvent } from "@orrery/core";
import {
  AGENT_CHANGED,
  DASHBOARD_INVALIDATION_INTERVAL_MS,
  DASHBOARD_RUN_COLLECTIONS,
  DashboardInvalidatedParamsSchema,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  INPUT_OPENED,
  RUN_CHANGED,
  STEP_CHANGED,
  type DashboardCollection,
  type DashboardInvalidatedParams,
  type DashboardInvalidationReason,
  type DashboardWatchLimitDetails,
  type DashboardWatchResult,
  type LiveDecisionTarget,
} from "@orrery/protocol";
import type { Principal } from "../auth/principal.js";
import { notificationsFor } from "../notifications.js";
import { ChangeCoalescer } from "../read-projections.js";

/**
 * The collections each source notification makes stale. A run's status is counted in the
 * overview, listed in runs, and a failed run is an attention row; a step moves the run's row, the
 * session slots the overview counts and the steps in progress on an agent; an ask is an attention
 * row and the overview's waiting count; an agent's health is its row and the overview's count.
 */
export const DASHBOARD_INVALIDATION_SOURCES = {
  [RUN_CHANGED]: ["overview", "runs", "attention"],
  [STEP_CHANGED]: ["overview", "runs", "agents"],
  [INPUT_OPENED]: ["overview", "attention"],
  [INPUT_ANSWERED]: ["overview", "attention"],
  [INPUT_INVALIDATED]: ["overview", "attention"],
  [AGENT_CHANGED]: ["overview", "agents"],
} as const satisfies Record<string, readonly DashboardCollection[]>;
type SourceMethod = keyof typeof DASHBOARD_INVALIDATION_SOURCES;

/** The collections a daemon that reads no member announces: every one but `fleet`. */
export const DASHBOARD_ANNOUNCED_COLLECTIONS = [
  "overview",
  "runs",
  "attention",
  "agents",
  "session",
] as const satisfies readonly DashboardCollection[];

export interface DashboardWatchLimits {
  /** Watchers on this daemon, over every transport. */
  readonly maxWatchers: number;
  /** Watchers made from one credential, over every transport. */
  readonly maxPerCredential: number;
  /** Runs whose changes one watcher holds, or remembers having announced, inside one interval. */
  readonly maxPendingRuns: number;
  /** At most one invalidation for one collection and one run in this long. */
  readonly intervalMs: number;
}

/**
 * 128 watchers a daemon (32 browser sessions of 4 streams each is 128), 16 a credential, and
 * changes for 256 runs held per watcher.
 */
export const DASHBOARD_WATCH_LIMITS: DashboardWatchLimits = {
  maxWatchers: 128,
  maxPerCredential: 16,
  maxPendingRuns: 256,
  intervalMs: DASHBOARD_INVALIDATION_INTERVAL_MS,
};

/** Unsent bytes on a watcher's connection past which its watch ends instead of queueing more. */
export const WATCH_CONGESTED_BYTES = 1024 * 1024;

/** The clock a hub runs on: a monotonic time and one-shot timers. A test passes a fake one. */
export interface WatchClock {
  now(): number;
  setTimeout(run: () => void, ms: number): unknown;
  clearTimeout(timer: unknown): void;
}

const SYSTEM_CLOCK: WatchClock = {
  now: () => performance.now(),
  setTimeout: (run, ms) => {
    const timer = setTimeout(run, ms);
    // A held invalidation must not be what keeps the process alive at shutdown.
    timer.unref?.();
    return timer;
  },
  clearTimeout: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>),
};

/** The event feed, structurally: `Orchestrator.subscribe`, store-wide. */
export interface WatchEventSource {
  subscribe(listener: (event: OrreryEvent) => void): () => void;
}
/** Agent health changes, structurally: `AgentModel.onChange`. Nothing of the change is read. */
export interface WatchAgentSource {
  onChange(listener: (change: unknown) => void): () => void;
}
/** Live asks that lapsed, structurally: `LiveHumanInput.onInvalidated`. Only the run id is read. */
export interface WatchLiveInputSource {
  onInvalidated(listener: (target: LiveDecisionTarget) => void): () => void;
}
/** The per-notification check: `Authorizer.allowsNotification`. */
export interface WatchAuthorizer {
  allowsNotification(principal: Principal, method: string, params: Record<string, unknown>): Promise<boolean>;
}

export interface DashboardInvalidationsOptions {
  /** The engine feed. Without it no run, step or ask is announced. */
  source?: WatchEventSource | undefined;
  agents?: WatchAgentSource | undefined;
  liveInputs?: WatchLiveInputSource | undefined;
  authorizer: WatchAuthorizer;
  clock?: WatchClock | undefined;
  limits?: Partial<DashboardWatchLimits> | undefined;
}

/** One caller that hears invalidations, as its transport describes it. */
export interface WatchSubscriber {
  /** The credential the caller was made from: what the per-credential limit counts. */
  readonly credentialId: string;
  /**
   * The caller as its credential stands now, read again before every frame. `undefined` once the
   * credential (or the session over it) is no longer good: the watch closes and sends nothing,
   * and ending the connection is the transport's own business.
   */
  current(): Principal | undefined;
  /** Write one invalidation. The params are already sealed with the contract's schema. */
  send(params: DashboardInvalidatedParams): void;
  /**
   * Whether the connection already holds more unsent bytes than it may ({@link
   * WATCH_CONGESTED_BYTES}): its reader has stopped reading. Asked before every frame; a watch
   * that is congested gets its last frame (`session`, `overflow`) and ends, so a reader that is
   * gone costs one more frame and no more.
   */
  congested?(): boolean;
  /**
   * The daemon ended the watch and has sent its last frame (`session`, with this reason). Not
   * called when the transport closes the watch itself.
   */
  ended?(reason: Exclude<DashboardInvalidationReason, "changed">): void;
}

/** A watcher's handle: the transport closes it when its connection ends. */
export interface DashboardWatch {
  readonly closed: boolean;
  /**
   * Read the caller now, as before a frame, though none is due: `false` once the watch has ended
   * because the credential is gone or its grants changed. A transport calls it on its own
   * revalidation interval, so an idle watch does not outlive the grants it was opened under.
   */
  check(): boolean;
  /** Stop. Nothing more is sent, and nothing held is flushed. Safe to call twice. */
  close(): void;
}

/** Which limit refused a watch. */
export type WatchRefusal = Exclude<DashboardWatchLimitDetails["limit"], "session">;

/** What a caller is, for telling whether its grants moved: the facade's own definition of authority. */
const grantsOf = (principal: Principal): string =>
  JSON.stringify([principal.id, principal.credentialId, principal.scope, [...principal.permissions].sort()]);

/** One source's changes held for one watcher: which notifications, and the run's latest position for each. */
interface Held {
  /** The run the notifications are about. Absent for the agent registry. */
  readonly runId?: string;
  /** Each source notification seen, and the highest event position it was seen at. */
  readonly methods: Map<SourceMethod, number | undefined>;
}

const AGENTS_KEY = "agents";
const runKey = (runId: string): string => `run:${runId}`;

class Watcher implements DashboardWatch {
  closed = false;
  /** Changes not yet authorized, by source: one entry a run, one for the agent registry. */
  private readonly changes: ChangeCoalescer<Held>;
  /** Authorized invalidations of a collection that takes no run, held to their own interval. */
  private readonly whole: ChangeCoalescer<true>;
  private readonly grants: string;
  private pumping = false;
  private timer: unknown;

  constructor(
    private readonly subscriber: WatchSubscriber,
    initial: Principal,
    private readonly authorizer: WatchAuthorizer,
    private readonly clock: WatchClock,
    limits: DashboardWatchLimits,
    private readonly onClose: (watcher: Watcher) => void,
  ) {
    this.grants = grantsOf(initial);
    this.changes = new ChangeCoalescer<Held>(limits.intervalMs, limits.maxPendingRuns, (held, next) => {
      for (const [method, seq] of next.methods) {
        const had = held.methods.get(method);
        held.methods.set(method, seq === undefined ? had : had === undefined ? seq : Math.max(had, seq));
      }
      return held;
    });
    this.whole = new ChangeCoalescer<true>(limits.intervalMs, DASHBOARD_ANNOUNCED_COLLECTIONS.length, () => true);
  }

  get credentialId(): string {
    return this.subscriber.credentialId;
  }

  /** Hold one source notification about `runId`, or about the agent registry when there is none. */
  offer(method: SourceMethod, runId: string | undefined, seq: number | undefined): void {
    if (this.closed) return;
    const held: Held = { ...(runId === undefined ? {} : { runId }), methods: new Map([[method, seq]]) };
    if (!this.changes.offer(runId === undefined ? AGENTS_KEY : runKey(runId), held, this.clock.now()))
      return this.end("overflow");
    void this.pump();
  }

  check(): boolean {
    return this.standing() !== undefined;
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.timer !== undefined) this.clock.clearTimeout(this.timer);
    this.timer = undefined;
    this.changes.clear();
    this.whole.clear();
    this.onClose(this);
  }

  /**
   * The caller as it stands now, with the grants the watch was opened under; otherwise
   * `undefined`, and the watch has ended.
   */
  private standing(): Principal | undefined {
    if (this.closed) return undefined;
    let principal: Principal | undefined;
    try {
      principal = this.subscriber.current();
    } catch {
      principal = undefined;
    }
    // Reading the credential can end the connection, which closes this watch.
    if (this.closed) return undefined;
    if (!principal) {
      this.close();
      return undefined;
    }
    if (grantsOf(principal) !== this.grants) {
      this.end("grant-changed");
      return undefined;
    }
    return principal;
  }

  /** The last frame: `session`, saying why, and then nothing more. */
  private end(reason: Exclude<DashboardInvalidationReason, "changed">): void {
    if (this.closed) return;
    this.write({ collection: "session", reason });
    this.close();
    try {
      this.subscriber.ended?.(reason);
    } catch {
      // The transport's own teardown failing is not this watch's to report.
    }
  }

  private write(params: DashboardInvalidatedParams): void {
    if (params.collection !== "session" && this.unread()) return this.end("overflow");
    try {
      this.subscriber.send(DashboardInvalidatedParamsSchema.parse(params));
    } catch {
      // A connection that cannot be written to is closing; its transport ends the watch.
    }
  }

  private unread(): boolean {
    try {
      return this.subscriber.congested?.() === true;
    } catch {
      return false;
    }
  }

  /**
   * Release what is due. One pump runs at a time, so frames leave in the order their changes were
   * taken; anything offered meanwhile is picked up by the loop or by the timer set at its end.
   */
  private async pump(): Promise<void> {
    if (this.pumping || this.closed) return;
    this.pumping = true;
    try {
      for (;;) {
        const due = this.changes.take(this.clock.now());
        for (const [, held] of due) {
          const collections = await this.authorized(held);
          if (!collections) return;
          for (const [collection, seq] of collections) {
            if (held.runId !== undefined && (DASHBOARD_RUN_COLLECTIONS as readonly string[]).includes(collection)) {
              this.write({
                collection,
                runId: held.runId,
                ...(seq === undefined ? {} : { seq }),
                reason: "changed",
              });
            } else {
              // Whole collections share one interval across every run that names them.
              this.whole.offer(collection, true, this.clock.now());
            }
          }
        }
        const whole = this.whole.take(this.clock.now());
        if (whole.length && !this.standing()) return;
        for (const [collection] of whole)
          this.write({ collection: collection as DashboardCollection, reason: "changed" });
        if (!due.length && !whole.length) break;
      }
    } finally {
      this.pumping = false;
    }
    this.arm();
  }

  /**
   * The collections `held` makes stale for this caller, each with the event position to send, or
   * `undefined` once the watch has ended. The caller is read before the check and again after it,
   * since the check can wait on a read.
   */
  private async authorized(held: Held): Promise<Map<DashboardCollection, number | undefined> | undefined> {
    const collections = new Map<DashboardCollection, number | undefined>();
    for (const [method, seq] of held.methods) {
      const principal = this.standing();
      if (!principal) return undefined;
      let allowed: boolean;
      try {
        allowed = await this.authorizer.allowsNotification(
          principal,
          method,
          held.runId === undefined ? {} : { runId: held.runId },
        );
      } catch {
        // A check that fails is a refusal.
        allowed = false;
      }
      if (!this.standing()) return undefined;
      if (!allowed) continue;
      for (const collection of DASHBOARD_INVALIDATION_SOURCES[method]) {
        const had = collections.get(collection);
        collections.set(collection, seq === undefined ? had : had === undefined ? seq : Math.max(had, seq));
      }
    }
    return collections;
  }

  /** One timer, for the earliest held entry. */
  private arm(): void {
    if (this.closed) return;
    if (this.timer !== undefined) this.clock.clearTimeout(this.timer);
    this.timer = undefined;
    const dues = [this.changes.nextDue(), this.whole.nextDue()].filter((due) => due !== undefined);
    if (!dues.length) return;
    this.timer = this.clock.setTimeout(
      () => {
        this.timer = undefined;
        void this.pump();
      },
      Math.max(0, Math.min(...dues) - this.clock.now()),
    );
  }
}

/** Every watcher of one daemon, and the one listener on each source that feeds them. */
export class DashboardInvalidations {
  private readonly watchers = new Set<Watcher>();
  private readonly limits: DashboardWatchLimits;
  private readonly clock: WatchClock;
  private detach: (() => void)[] = [];
  private stopped = false;

  constructor(private readonly opts: DashboardInvalidationsOptions) {
    this.limits = { ...DASHBOARD_WATCH_LIMITS, ...opts.limits };
    this.clock = opts.clock ?? SYSTEM_CLOCK;
  }

  /** Watchers open now. */
  get size(): number {
    return this.watchers.size;
  }

  /** What `dashboard.watch` answers: what this daemon announces, and how often at most. */
  describe(): DashboardWatchResult {
    return { collections: [...DASHBOARD_ANNOUNCED_COLLECTIONS], intervalMs: this.limits.intervalMs };
  }

  /**
   * Start a watch for `subscriber`, or say which limit refused it. `opened` is the caller as its
   * transport just read it: the grants the watch is held to until it ends.
   */
  watch(
    subscriber: WatchSubscriber,
    opened: Principal,
  ): { ok: true; watch: DashboardWatch } | { ok: false; limit: WatchRefusal } {
    if (this.stopped || this.watchers.size >= this.limits.maxWatchers) return { ok: false, limit: "daemon" };
    let mine = 0;
    for (const watcher of this.watchers) if (watcher.credentialId === subscriber.credentialId) mine += 1;
    if (mine >= this.limits.maxPerCredential) return { ok: false, limit: "credential" };
    const watcher = new Watcher(subscriber, opened, this.opts.authorizer, this.clock, this.limits, (closed) => {
      this.watchers.delete(closed);
      if (!this.watchers.size) this.detachSources();
    });
    this.watchers.add(watcher);
    if (this.watchers.size === 1) this.attachSources();
    return { ok: true, watch: watcher };
  }

  /** Close every watch and refuse new ones: the daemon is closing. No frame is sent. */
  close(): void {
    this.stopped = true;
    for (const watcher of [...this.watchers]) watcher.close();
  }

  private attachSources(): void {
    const { source, agents, liveInputs } = this.opts;
    if (source)
      this.detach.push(
        source.subscribe((event) => {
          // Agent output is the one event that arrives hundreds a second and announces nothing.
          if (event.type === "agent.update") return;
          for (const notification of notificationsFor(event, "")) {
            if (!Object.hasOwn(DASHBOARD_INVALIDATION_SOURCES, notification.method)) continue;
            // Only where it happened is kept: the run and its position. Nothing it says.
            this.offer(notification.method as SourceMethod, event.runId, event.seq);
          }
        }),
      );
    if (agents) this.detach.push(agents.onChange(() => this.offer(AGENT_CHANGED, undefined, undefined)));
    if (liveInputs)
      this.detach.push(liveInputs.onInvalidated((target) => this.offer(INPUT_INVALIDATED, target.runId, undefined)));
  }

  private detachSources(): void {
    for (const detach of this.detach.splice(0)) detach();
  }

  private offer(method: SourceMethod, runId: string | undefined, seq: number | undefined): void {
    for (const watcher of [...this.watchers]) watcher.offer(method, runId, seq);
  }
}
