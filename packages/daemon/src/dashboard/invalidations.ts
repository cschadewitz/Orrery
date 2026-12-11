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
 * - **Checked before it is held, and again before it is sent.** A change is put to the check
 *   under the grants its watch was opened with before the watcher holds anything of it
 *   (`Watcher.admit`), and a change that check refuses leaves nothing behind for that
 *   watcher: no entry, no count toward a limit, no timer, no read of its credential, no frame. So
 *   what a watcher holds, and what can end its watch, is only ever work its own reads show. The
 *   same check is made again when a frame is due, for the caller as it then stands, so it is
 *   still the last thing before the frame.
 * - **The caller is read again before every frame.** Its credential, then its grants: a
 *   credential that is revoked or expired sends nothing more (the transport closes), and one
 *   whose permissions or scope changed, narrower or wider, gets one `session` invalidation and
 *   the watch ends. A transport asks the same of an idle watch on its revalidation interval
 *   ({@link DashboardWatch.check}); a change the watcher may not hear is never a reason to read
 *   its caller.
 * - **Coalesced, and bounded by what the caller may see.** One run's changes are released at most
 *   once a second ({@link ChangeCoalescer}), so a burst costs two frames for that run. A
 *   collection that takes no run (`overview`, `agents`) is sent at most once a second however
 *   many runs caused it. A watcher holds admitted changes for at most `maxPendingRuns` runs; past
 *   that it gets one `session` invalidation with `overflow` and the watch ends, because a dropped
 *   change the caller may see cannot be made up for. Changes it may not see are never counted. A
 *   watcher whose connection has stopped reading ends the same way, so its frames do not pile up
 *   in memory. Watchers are counted, per credential and in all, and one past either limit is
 *   refused.
 * - **What nobody has been asked about yet is held once, for the daemon.** A change waits in one
 *   intake, by run, until every watcher has been put to the check for it. The intake belongs to
 *   no watcher and is bounded on its own (`maxIntakeRuns`). A run past that bound is put to
 *   nobody: no watcher is sent a frame for it and no watch ends, so no watch shows that the
 *   intake filled or how busy the rest of the daemon is. What that costs is the change itself,
 *   for every watcher alike; {@link DashboardInvalidations.unheard} counts them.
 * - **Only what the caller can reread.** A transport that reaches only some of the dashboard's
 *   reads says which collections those are ({@link WatchSubscriber.collections}); a browser
 *   session's are the ones its rpc allowlist reads. A collection outside them is dropped before
 *   anything is held: a change that names no collection the caller can reread is not checked,
 *   held or counted, and a caller that can reread no collection by run holds nothing by run, so
 *   no number of runs fills its watch. `session` is the watch's own ending and is always sent.
 * - **Nothing is replayed and nothing ticks.** A watcher hears what happens while it watches.
 *   A state only the clock changes (a lapsed lease, a stale host metric) is no event, so it is no
 *   invalidation: a timer here only ever releases a change that was already held.
 * - **One listener on each source**, attached while there is a watcher and detached with the
 *   last one. A daemon nobody watches does no work per event.
 * - **A hub's members (`fleet`, #2012) are announced by what each watcher sees of them.** A hub
 *   tells this module a member's id when anything about it moved ({@link WatchFleetSource}). Each
 *   watcher that can reread `fleet` compares what it sees of that member, under the grants its
 *   watch was opened with and without times, with what it saw before, and is sent
 *   `{ collection: "fleet", daemon }` only when that moved: a change confined to a part it may not
 *   read sends it nothing, and a caller whose scope is restricted, who sees no member, is never
 *   sent one. The same watchers are what the hub counts as someone watching the fleet.
 */
import type { OrreryEvent } from "@orrery/core";
import {
  AGENT_CHANGED,
  DASHBOARD_COLLECTIONS,
  DASHBOARD_FLEET_MAX_MEMBERS,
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
import { isUnrestricted, type Principal } from "../auth/principal.js";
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

/** The collections a daemon that reads no member announces: every one but `fleet`, which a hub adds. */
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
  /**
   * Runs whose admitted changes one watcher holds, or remembers having announced, inside one
   * interval. Only changes that passed this watcher's check are counted.
   */
  readonly maxPendingRuns: number;
  /**
   * Runs whose changes wait, for the whole daemon, to be put to the watchers' checks. A run past
   * it is put to nobody; no watch is told and none ends.
   */
  readonly maxIntakeRuns: number;
  /** At most one invalidation for one collection and one run in this long. */
  readonly intervalMs: number;
}

/**
 * 128 watchers a daemon (32 browser sessions of 4 streams each is 128), 16 a credential,
 * admitted changes for 256 runs held per watcher, and 4096 runs waiting to be checked: 16 times
 * what one watcher holds. A check after a run's first is answered from memory, so the intake
 * holds the runs that changed inside one turn of the loop or one read of a run's log.
 */
export const DASHBOARD_WATCH_LIMITS: DashboardWatchLimits = {
  maxWatchers: 128,
  maxPerCredential: 16,
  maxPendingRuns: 256,
  maxIntakeRuns: 4096,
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
/** A hub's members, structurally: `DashboardHub` with the facade's view of a member (`server.ts`). */
export interface WatchFleetSource {
  /** Hear the id of a member that changed in any way. Nothing of the change is read here. */
  onChange(listener: (id: string) => void): () => void;
  /** The members' ids. */
  ids(): readonly string[];
  /**
   * What `principal` sees of member `id` that a reread could show changed, as a value compared for
   * equality only: its state, why, its release and the parts of its overview it holds the grants
   * for, without times. Never sent anywhere.
   */
  seen(principal: Principal, id: string): string;
  /** Count one watch of the fleet, so members are read at the watched interval. Answers its release. */
  watch(): () => void;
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
  /** A hub's members. Present only on a hub: a standalone daemon never announces `fleet`. */
  fleet?: WatchFleetSource | undefined;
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
  /**
   * The collections this caller can reread, when its transport reaches only some of the
   * dashboard's reads. An invalidation of any other collection is never made for it: nothing of
   * such a change is held, counted or sent. `session` frames, which end the watch, are sent
   * whatever this holds. Absent: every collection, as for a bearer connection, which reaches
   * every read its grants allow.
   */
  readonly collections?: readonly DashboardCollection[] | undefined;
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

/** One source's changes, held: which notifications, and the run's latest position for each. */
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
  /**
   * Changes that passed this caller's check, by source: one entry a run, one for the agent
   * registry. They are checked again when they are due.
   */
  private readonly changes: ChangeCoalescer<Held>;
  /** Authorized invalidations of a collection that takes no run, held to their own interval. */
  private readonly whole: ChangeCoalescer<true>;
  private readonly grants: string;
  /** The collections this caller can reread. Absent: every one. */
  private readonly reads: ReadonlySet<DashboardCollection> | undefined;
  /** Whether the caller can reread any collection by run. Without one, nothing is held by run. */
  private readonly byRun: boolean;
  /** Members whose change this caller may hear, held to their own interval. */
  private readonly members: ChangeCoalescer<true>;
  /** What this caller saw of each member when it last moved, under the grants the watch was opened with. */
  private readonly seen = new Map<string, string>();
  /** The release of this watch's count on the hub, when it hears the fleet. */
  private unwatchFleet: (() => void) | undefined;
  private pumping = false;
  private timer: unknown;

  constructor(
    private readonly subscriber: WatchSubscriber,
    /** The caller as the watch was opened: the grants the watch is held to until it ends. */
    private readonly opened: Principal,
    private readonly authorizer: WatchAuthorizer,
    private readonly clock: WatchClock,
    limits: DashboardWatchLimits,
    private readonly onClose: (watcher: Watcher) => void,
    private readonly fleet?: WatchFleetSource | undefined,
  ) {
    this.grants = grantsOf(opened);
    // Read once: what a watch may be sent does not move while it is open.
    this.reads = subscriber.collections === undefined ? undefined : new Set(subscriber.collections);
    this.byRun = DASHBOARD_RUN_COLLECTIONS.some((collection) => this.sends(collection));
    this.changes = new ChangeCoalescer<Held>(limits.intervalMs, limits.maxPendingRuns, (held, next) => {
      for (const [method, seq] of next.methods) {
        const had = held.methods.get(method);
        held.methods.set(method, seq === undefined ? had : had === undefined ? seq : Math.max(had, seq));
      }
      return held;
    });
    this.whole = new ChangeCoalescer<true>(limits.intervalMs, DASHBOARD_ANNOUNCED_COLLECTIONS.length, () => true);
    this.members = new ChangeCoalescer<true>(limits.intervalMs, DASHBOARD_FLEET_MAX_MEMBERS, () => true);
    // Only a caller that can reread the fleet and sees members at all: a restricted scope sees every
    // member as `forbidden`, always, so nothing about one could be news to it.
    if (fleet && this.sends("fleet") && isUnrestricted(opened.scope)) {
      for (const id of fleet.ids()) this.seen.set(id, this.look(fleet, id));
      this.unwatchFleet = fleet.watch();
    }
  }

  /** What this caller sees of member `id`, under the grants the watch was opened with. */
  private look(fleet: WatchFleetSource, id: string): string {
    try {
      return fleet.seen(this.opened, id);
    } catch {
      return "";
    }
  }

  /**
   * Member `id` changed. Held for this caller only when what it sees of the member moved; the
   * caller is read, as before any frame, only when the frame is due.
   */
  admitMember(id: string): void {
    if (this.closed || !this.fleet || this.unwatchFleet === undefined) return;
    const now = this.look(this.fleet, id);
    if (this.seen.get(id) === now) return;
    this.seen.set(id, now);
    // One entry a member, and at most as many members as a hub reads: never full.
    this.members.offer(id, true, this.clock.now());
    void this.pump();
  }

  get credentialId(): string {
    return this.subscriber.credentialId;
  }

  /**
   * Put one source's changes to this caller, and hold the ones it may hear.
   *
   * Each notification is checked under the grants the watch was opened with, which are the only
   * grants it ever sends under: a caller whose grants have moved since is ended before its next
   * frame. Nothing is read of the caller here, so a change it may not hear costs it one check and
   * leaves no trace: nothing is held, counted, timed or sent. Only a change that passed takes
   * room, so only those can fill the watcher and end it with `overflow`.
   *
   * What the caller cannot reread is dropped first. A notification that names no collection it
   * can reread is not even checked. A caller that can reread none by run is held nothing by run:
   * what passes its check goes straight to the whole collections it names, one entry a
   * collection, so however many runs change there is nothing to fill.
   */
  async admit(source: Held): Promise<void> {
    const key = source.runId === undefined ? AGENTS_KEY : runKey(source.runId);
    let admitted = false;
    for (const [method, seq] of source.methods) {
      if (this.closed) return;
      const named = DASHBOARD_INVALIDATION_SOURCES[method].filter((collection) => this.sends(collection));
      if (!named.length) continue;
      if (!this.byRun) {
        // Each is already due to be sent: this change adds nothing, whoever may see it.
        if (named.every((collection) => this.whole.get(collection))) continue;
        const allowed = await this.allows(this.opened, method, source.runId);
        if (this.closed) return;
        if (!allowed) continue;
        // One entry a collection: never full.
        for (const collection of named) this.whole.offer(collection, true, this.clock.now());
        admitted = true;
        continue;
      }
      // Held already inside this interval, so it passed: more of the same takes no room, and the
      // check before its frame is still to come.
      if (!this.changes.get(key)?.methods.has(method)) {
        const allowed = await this.allows(this.opened, method, source.runId);
        if (this.closed) return;
        if (!allowed) continue;
      }
      const held: Held = {
        ...(source.runId === undefined ? {} : { runId: source.runId }),
        methods: new Map([[method, seq]]),
      };
      if (!this.changes.offer(key, held, this.clock.now())) {
        // The caller is read before this frame as before any other.
        if (this.standing()) this.end("overflow");
        return;
      }
      admitted = true;
    }
    if (admitted) void this.pump();
  }

  check(): boolean {
    return this.standing() !== undefined;
  }

  /** Whether an invalidation of `collection` is one this caller can act on. */
  private sends(collection: DashboardCollection): boolean {
    return this.reads === undefined || this.reads.has(collection);
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    if (this.timer !== undefined) this.clock.clearTimeout(this.timer);
    this.timer = undefined;
    this.changes.clear();
    this.whole.clear();
    this.members.clear();
    this.unwatchFleet?.();
    this.unwatchFleet = undefined;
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
            if (!this.sends(collection)) continue;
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
        const members = this.members.take(this.clock.now());
        if ((whole.length || members.length) && !this.standing()) return;
        for (const [collection] of whole)
          this.write({ collection: collection as DashboardCollection, reason: "changed" });
        for (const [daemon] of members) {
          if (this.closed) return;
          this.write({ collection: "fleet", daemon, reason: "changed" });
        }
        if (!due.length && !whole.length && !members.length) break;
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
      const allowed = await this.allows(principal, method, held.runId);
      if (!this.standing()) return undefined;
      if (!allowed) continue;
      for (const collection of DASHBOARD_INVALIDATION_SOURCES[method]) {
        const had = collections.get(collection);
        collections.set(collection, seq === undefined ? had : had === undefined ? seq : Math.max(had, seq));
      }
    }
    return collections;
  }

  /** The per-notification check, for `principal`. A check that fails is a refusal. */
  private async allows(principal: Principal, method: SourceMethod, runId: string | undefined): Promise<boolean> {
    try {
      return await this.authorizer.allowsNotification(principal, method, runId === undefined ? {} : { runId });
    } catch {
      return false;
    }
  }

  /** One timer, for the earliest held entry. */
  private arm(): void {
    if (this.closed) return;
    if (this.timer !== undefined) this.clock.clearTimeout(this.timer);
    this.timer = undefined;
    const dues = [this.changes.nextDue(), this.whole.nextDue(), this.members.nextDue()].filter(
      (due) => due !== undefined,
    );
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
  /**
   * Changes no watcher has been put to the check for yet, by source: one entry a run, one for
   * the agent registry. It is the daemon's, not a watcher's: what it holds and how full it is
   * decide no frame and end no watch.
   */
  private readonly intake = new Map<string, Held>();
  private sorting = false;
  private passedOver = 0;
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

  /** Changes put to nobody because the intake was full, since this daemon started. For diagnostics. */
  get unheard(): number {
    return this.passedOver;
  }

  /** What `dashboard.watch` answers: what this daemon announces, and how often at most. */
  describe(): DashboardWatchResult {
    const announced: readonly DashboardCollection[] = DASHBOARD_ANNOUNCED_COLLECTIONS;
    // A hub announces its members too, in the contract's order.
    const collections = DASHBOARD_COLLECTIONS.filter(
      (collection) => announced.includes(collection) || (collection === "fleet" && this.opts.fleet !== undefined),
    );
    return { collections, intervalMs: this.limits.intervalMs };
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
    const watcher = new Watcher(
      subscriber,
      opened,
      this.opts.authorizer,
      this.clock,
      this.limits,
      (closed) => {
        this.watchers.delete(closed);
        if (!this.watchers.size) this.detachSources();
      },
      this.opts.fleet,
    );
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
    const { source, agents, liveInputs, fleet } = this.opts;
    if (fleet)
      this.detach.push(
        fleet.onChange((id) => {
          for (const watcher of [...this.watchers]) watcher.admitMember(id);
        }),
      );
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
    this.intake.clear();
  }

  /**
   * Take one source notification into the intake. Nothing is decided for any watcher here: a run
   * the intake has no room for is put to nobody, so a watch never shows that the intake filled.
   * The agent registry is one fixed entry and always has room.
   */
  private offer(method: SourceMethod, runId: string | undefined, seq: number | undefined): void {
    const key = runId === undefined ? AGENTS_KEY : runKey(runId);
    const held = this.intake.get(key);
    if (held) {
      const had = held.methods.get(method);
      held.methods.set(method, seq === undefined ? had : had === undefined ? seq : Math.max(had, seq));
    } else {
      if (runId !== undefined && this.intake.size >= this.limits.maxIntakeRuns) {
        this.passedOver += 1;
        return;
      }
      this.intake.set(key, { ...(runId === undefined ? {} : { runId }), methods: new Map([[method, seq]]) });
    }
    void this.sort();
  }

  /**
   * Put what the intake holds to each watcher, oldest first. One pass runs at a time and one
   * watcher is asked at a time, so changes reach a watcher in the order they were taken and a
   * check that waits on a read is not made by every watcher at once.
   */
  private async sort(): Promise<void> {
    if (this.sorting) return;
    this.sorting = true;
    try {
      for (;;) {
        const next = this.intake.entries().next();
        if (next.done) break;
        const [key, held] = next.value;
        // Out of the intake before anyone is asked: a later change of this run is a new entry.
        this.intake.delete(key);
        for (const watcher of [...this.watchers]) await watcher.admit(held);
      }
    } finally {
      this.sorting = false;
    }
  }
}
