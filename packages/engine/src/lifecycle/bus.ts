/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): one typed, replayable stream
 * of lifecycle events, read by hooks and by anything else that wants Orrery's lifecycle (the
 * coordinator's watches, peer collaboration, feedback triggers), so nobody builds a second one.
 *
 * Where events come from:
 * - **Run logs**, through `EventStore.subscribe`, which tells the bus of a record only after it is
 *   durable. Each run is folded from its first record (`run-events.ts`); a run the bus first hears
 *   of part-way through is folded from its log up to that record without delivering the earlier
 *   ones, which happened before the bus was listening. The fold is kept for at most
 *   `runFolds` runs and rebuilt from the log when an evicted run appends again.
 * - **Plan journals**, through `PlanJournal.subscribe`, also after the append (`plan-records.ts`).
 * - **Memory journals**, read by cursor whenever project memory says it changed (`attachMemory`;
 *   `memory-records.ts`).
 * - **The daemon's own records** (`publishDaemon`; `daemon-records.ts`), which are not durable.
 *
 * What a consumer gets: every delivery of every log once, in that log's order, with a cursor
 * (`cursor.ts`); a bounded queue per consumer (`subscription.ts`); and `replay` from a cursor, so
 * a consumer that keeps its last cursor durably resumes after a restart. Events of different logs
 * are not ordered against each other.
 *
 * Only observe events travel on the bus. Gates are decision points in code (`gates.ts`): a gate's
 * answer is needed before the record exists. The names reserved for peer collaboration, the
 * coordinator and feedback triggers (`RESERVED_LIFECYCLE_EVENT_NAMES`) are published here, observe
 * only, once their owners add them to the catalogue with a mapper and a source kind
 * (`LifecycleSourceKind`).
 *
 * A record the bus cannot map, or an event that fails its schema, is reported (`problem`) and not
 * delivered; it never stops the stream. Nothing here waits for time to pass.
 */
import type { OrreryEvent, PlanEvent } from "@orrery/core";
import type { EventStore, MemoryJournal, PlanJournal } from "@orrery/store";
import type { LifecycleDelivery, LifecycleCursor, LifecycleLog } from "./cursor.js";
import { mapDaemonRecord, type DaemonLifecycleRecord } from "./daemon-records.js";
import { recordDeliveries, type LifecycleRefusal } from "./deliveries.js";
import { LIFECYCLE_LIMITS, type LifecycleLimits } from "./limits.js";
import { mapMemoryEvent, MemoryLifecycleFold } from "./memory-records.js";
import { mapPlanEvent } from "./plan-records.js";
import { replayLifecycle } from "./replay.js";
import { mapRunEvent, RunLifecycleFold } from "./run-events.js";
import { LifecycleSubscription, type LifecycleConsumer } from "./subscription.js";

/** Something the bus could not do: a record it could not map or read, an event its schema refused. */
export interface LifecycleProblem {
  readonly message: string;
  readonly log?: { readonly source: string; readonly key: string } | undefined;
  readonly cursor?: LifecycleCursor | undefined;
  readonly cause?: unknown;
}

export interface LifecycleBusOptions {
  readonly events: Pick<EventStore, "subscribe" | "read" | "readRange">;
  readonly plans?: Pick<PlanJournal, "subscribe" | "read"> | undefined;
  readonly limits?: Partial<LifecycleLimits> | undefined;
  /** Told of every problem; the daemon logs them. */
  readonly problem?: ((problem: LifecycleProblem) => void) | undefined;
}

/** Project memory, as the bus reads it: its journals, and a signal that one of them changed. */
export interface LifecycleMemorySource {
  readonly journal: Pick<MemoryJournal, "read" | "list">;
  /** Calls `listener` after each change; returns how to stop. `MemoryService.onChange` is one. */
  onChange(listener: () => void): () => void;
}

interface RunFoldState {
  fold?: RunLifecycleFold;
  /** The first record the bus was told of: earlier records are folded, not delivered. */
  readonly firstLive: number;
  /** The newest record the bus was told of. */
  latest: number;
  loading: boolean;
}

interface MemoryState {
  readonly source: LifecycleMemorySource;
  readonly folds: Map<string, MemoryLifecycleFold>;
  scanning: boolean;
  again: boolean;
  stop: () => void;
}

export class LifecycleBus {
  private readonly limits: LifecycleLimits;
  private readonly runs = new Map<string, RunFoldState>();
  private readonly subscriptions = new Set<LifecycleSubscription>();
  private readonly stops: (() => void)[] = [];
  private memory: MemoryState | undefined;
  private daemonSeq = -1;
  private pending = 0;
  private waiters: (() => void)[] = [];
  private started = false;
  private closed = false;

  constructor(private readonly options: LifecycleBusOptions) {
    this.limits = { ...LIFECYCLE_LIMITS, ...options.limits };
  }

  /** Start listening to the run logs and plan journals. Records appended before this are not delivered live. */
  start(): this {
    if (this.started || this.closed) return this;
    this.started = true;
    this.stops.push(this.options.events.subscribe((event) => this.runRecord(event)));
    if (this.options.plans) this.stops.push(this.options.plans.subscribe((event) => this.planRecord(event)));
    return this;
  }

  /**
   * Read project memory's journals from now on. Resolves once every journal that exists is folded
   * (its records so far are not delivered). Records appended before it resolves may be folded
   * without being delivered; replay has them. Only the workspace's journals: a person's own
   * memory home is not a journal of this store.
   */
  async attachMemory(source: LifecycleMemorySource): Promise<void> {
    if (this.memory) throw new Error("the lifecycle bus already reads project memory");
    if (this.closed) return;
    const state: MemoryState = { source, folds: new Map(), scanning: false, again: false, stop: () => {} };
    this.memory = state;
    state.stop = source.onChange(() => void this.scanMemory(state, false));
    await this.scanMemory(state, true);
  }

  /** Publish one of the daemon's own records. */
  publishDaemon(record: DaemonLifecycleRecord): void {
    if (this.closed) return;
    const seq = ++this.daemonSeq;
    this.fanOut(this.deliveries("daemon", "daemon", seq, () => mapDaemonRecord(record)));
  }

  /** Every delivery of a durable log after `after`, as `replayLifecycle` makes it. */
  replay(log: LifecycleLog, after?: LifecycleCursor): Promise<LifecycleDelivery[]> {
    return replayLifecycle(
      { events: this.options.events, plans: this.options.plans, memory: this.memory?.source.journal },
      log,
      after,
      (refusal) => this.refused(refusal),
    );
  }

  /** Deliver to `consumer` from now on. */
  subscribe(consumer: LifecycleConsumer, options: { capacity?: number } = {}): LifecycleSubscription {
    if (this.closed) throw new Error("the lifecycle bus is closed");
    if (this.subscriptions.size >= this.limits.subscriptions)
      throw new Error(`the lifecycle bus takes at most ${this.limits.subscriptions} subscriptions`);
    const subscription: LifecycleSubscription = new LifecycleSubscription(
      consumer,
      {
        capacity: Math.min(options.capacity ?? this.limits.queue, this.limits.queue),
        replay: (log) => this.replay(log),
        problem: (message, cause) => this.problem({ message, cause }),
        changed: () => this.wake(),
      },
      () => {
        this.subscriptions.delete(subscription);
      },
    );
    this.subscriptions.add(subscription);
    return subscription;
  }

  /**
   * Resolves once every record the bus has been told of is mapped and every subscription has
   * handed on all it holds. For tests and orderly shutdown; it waits on work, never on a clock.
   */
  async settled(): Promise<void> {
    while (this.pending > 0 || [...this.subscriptions].some((subscription) => !subscription.idle))
      await new Promise<void>((resolve) => this.waiters.push(resolve));
  }

  /** Stop listening and close every subscription. */
  close(): void {
    if (this.closed) return;
    this.closed = true;
    for (const stop of this.stops.splice(0)) stop();
    this.memory?.stop();
    for (const subscription of [...this.subscriptions]) subscription.close();
    this.runs.clear();
    this.wake();
  }

  private runRecord(event: OrreryEvent): void {
    if (this.closed) return;
    const runId = event.runId;
    let state = this.runs.get(runId);
    if (!state) {
      state = { firstLive: event.seq, latest: event.seq, loading: false };
      this.runs.set(runId, state);
      this.evictRuns();
      this.loadRun(runId, state);
      return;
    }
    // Most recently used last, so eviction takes the least recently used.
    this.runs.delete(runId);
    this.runs.set(runId, state);
    state.latest = Math.max(state.latest, event.seq);
    if (state.loading) return;
    const fold = state.fold!;
    if (event.seq <= fold.seq) return;
    if (event.seq === fold.seq + 1) this.applyRun(runId, state, event);
    else this.loadRun(runId, state);
  }

  /** Read `runId`'s log from where its fold stands up to the newest record the bus was told of. */
  private loadRun(runId: string, state: RunFoldState): void {
    state.loading = true;
    this.pending++;
    void (async () => {
      try {
        for (;;) {
          const before = state.fold?.seq ?? -1;
          const records = state.fold
            ? await this.options.events.readRange(runId, { after: state.fold.seq })
            : await this.options.events.read(runId);
          state.fold ??= new RunLifecycleFold(runId);
          for (const record of records) {
            if (record.seq <= state.fold.seq) continue;
            if (!this.applyRun(runId, state, record)) return;
          }
          if (state.fold.seq >= state.latest) return;
          if (state.fold.seq === before)
            throw new Error(`run ${runId} does not hold record ${before + 1}, which was published`);
        }
      } catch (error) {
        this.runs.delete(runId);
        this.problem({
          message: `run ${runId}: its log could not be read`,
          log: { source: "run", key: runId },
          cause: error,
        });
      } finally {
        state.loading = false;
        this.pending--;
        this.wake();
      }
    })();
  }

  /** Fold `record` and deliver what it yields, unless it came before the bus was listening. */
  private applyRun(runId: string, state: RunFoldState, record: OrreryEvent): boolean {
    const fold = state.fold!;
    let events;
    try {
      events = mapRunEvent(fold, record);
    } catch (error) {
      this.runs.delete(runId);
      this.problem({
        message: `run ${runId}: record ${record.seq} could not be mapped`,
        log: { source: "run", key: runId },
        cause: error,
      });
      return false;
    }
    if (record.seq >= state.firstLive) this.fanOut(this.deliveries("run", runId, record.seq, () => events));
    return true;
  }

  private evictRuns(): void {
    if (this.runs.size <= this.limits.runFolds) return;
    for (const [runId, state] of this.runs)
      if (!state.loading) {
        this.runs.delete(runId);
        if (this.runs.size <= this.limits.runFolds) return;
      }
  }

  private planRecord(event: PlanEvent): void {
    if (this.closed) return;
    this.fanOut(this.deliveries("plan", event.planId, event.seq, () => mapPlanEvent(event)));
  }

  /** Read every memory journal past its fold; `initial` folds without delivering. One scan at a time. */
  private async scanMemory(state: MemoryState, initial: boolean): Promise<void> {
    if (state.scanning) {
      state.again = true;
      return;
    }
    state.scanning = true;
    this.pending++;
    try {
      for (let silent = initial; ; silent = false) {
        state.again = false;
        for (const journalId of await state.source.journal.list()) {
          if (this.closed) return;
          const fold = state.folds.get(journalId) ?? new MemoryLifecycleFold(journalId);
          state.folds.set(journalId, fold);
          try {
            for (const record of await state.source.journal.read(journalId)) {
              if (record.seq <= fold.seq) continue;
              const events = mapMemoryEvent(fold, record);
              if (!silent) this.fanOut(this.deliveries("memory", journalId, record.seq, () => events));
            }
          } catch (error) {
            state.folds.delete(journalId);
            this.problem({
              message: `memory journal ${journalId} could not be read`,
              log: { source: "memory", key: journalId },
              cause: error,
            });
          }
        }
        if (!state.again) return;
      }
    } catch (error) {
      this.problem({ message: "memory journals could not be listed", cause: error });
    } finally {
      state.scanning = false;
      this.pending--;
      this.wake();
    }
  }

  private deliveries(
    source: LifecycleCursor["source"],
    key: string,
    seq: number,
    map: () => ReturnType<typeof mapPlanEvent>,
  ): LifecycleDelivery[] {
    try {
      return recordDeliveries(source, key, seq, map(), (refusal) => this.refused(refusal));
    } catch (error) {
      this.problem({
        message: `${source} ${key}: record ${seq} could not be mapped`,
        log: { source, key },
        cause: error,
      });
      return [];
    }
  }

  private fanOut(deliveries: readonly LifecycleDelivery[]): void {
    for (const delivery of deliveries) for (const subscription of this.subscriptions) subscription.offer(delivery);
  }

  private refused(refusal: LifecycleRefusal): void {
    this.problem({
      message: `${refusal.name} from ${refusal.cursor.source} ${refusal.cursor.key} seq ${refusal.cursor.seq} is not a valid lifecycle event`,
      log: { source: refusal.cursor.source, key: refusal.cursor.key },
      cursor: refusal.cursor,
    });
  }

  private problem(problem: LifecycleProblem): void {
    try {
      this.options.problem?.(problem);
    } catch {
      // A reporter's failure is its own; the stream goes on.
    }
  }

  private wake(): void {
    for (const resolve of this.waiters.splice(0)) resolve();
  }
}
