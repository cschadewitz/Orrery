/**
 * The intake poller (#451; feedback triggers #1852, experimental flag `feedback-triggers`): the
 * daemon's worker that drives the reconciler (`reconciler.ts`) for every enrolled repository.
 * The daemon constructs it only with the flag on (`packages/cli/src/feedback-intake.ts`).
 *
 * - **One poller per store.** A cycle runs only while this process holds the `feedback-intake`
 *   lease (`lease-store.ts`, kept alive by `keepLease`). A second daemon on the same store stands
 *   by. Each holding of the lease is a **tenure**, captured when a scan starts and checked again
 *   wherever the scan acts. Every journal write (a fence, an observation, a cursor, a checkpoint,
 *   a baseline) and every binding change runs inside `LeaseStore.withOwnership` of that tenure:
 *   the proof that it is still the store's current holding and the durable write (the journal's
 *   append and sync) happen under one exclusion, held from before the proof until the write is
 *   acknowledged, so no other poller can take the lease in between. The lock order is always the
 *   lease store's exclusion, then the journal's lock; the journal's guard, which runs under the
 *   journal's lock, checks only this process's view of the tenure and never takes the lease
 *   store's. So a worker whose tenure ended while it awaited something (a token lookup, a request)
 *   can neither replace the current worker's fence nor commit a write or a binding change; the
 *   fence the new tenure takes refuses its stale one at the journal too. A lost tenure aborts its
 *   requests in flight. Each cycle proves its tenure again before it scans;
 *   one the store no longer shows as current (its heartbeat missed the TTL) is dropped and a new
 *   one taken, with fresh fences.
 * - **Idle** while no binding is enabled or enrolling: it lists the bindings and holds no lease.
 * - **A cycle** (every `intervalMs`, 60 s by default, with jitter) takes the enabled and enrolling
 *   sources that are due, round-robin from where the last cycle stopped, at most
 *   `sourcesPerCycle` of them. An enrolling source gets its baseline (`baselineRepository`) and is
 *   enabled once that is complete; an enabled one is reconciled (`reconcileRepository`). Disabled
 *   and suspended sources are not read.
 * - **The token.** `token(source)` resolves, once per scan, the reader the transport calls for
 *   every request (`feedbackSecretToken` in the daemon's wiring), so the grant and the destination
 *   are checked again per request. A refusal, at either step, blocks the source
 *   (`source-secret-unavailable`): the transport reads the token before it sends, so nothing is
 *   requested with it.
 * - **Routing.** `route(source)` is the router the reconciler applies before it journals anything
 *   as `accepted`.
 * - **Backoff.** A rate limit waits for the provider's `retryAt` (at least one interval). Other
 *   failures back off exponentially from the interval, up to `maxBackoffMs`. A scan over a bound
 *   is `saturated` and comes back at the next interval. A renamed repository suspends the binding
 *   (`repository-mismatch`); so does an enabled binding whose journal has no baseline
 *   (`baseline-incomplete`), which fails closed rather than treating everything as new.
 * - **Health** is one record per source, kept in memory and read with `health()`: state, reason,
 *   last scan and last complete scan, next scan, consecutive failures, counts and saturation.
 *   No reviewer text, token or secret name.
 */
import type { FeedbackBindingState, FeedbackReasonCode, Logger } from "@orrery/core";
import { OrreryError } from "@orrery/core";
import {
  keepLease,
  ownsLease,
  type HeldLease,
  type InboxFence,
  type IntakeBaselineView,
  type IntakeJournal,
  type IntakePayloadStore,
  type LeaseStore,
} from "@orrery/store";
import { MemoryEtagCache, type GitHubEtagCache } from "./read-client.js";
import type { GitHubToken } from "./transport.js";
import {
  baselineRepository,
  reconcileRepository,
  type FeedbackSourceReader,
  type IntakeRouter,
  type MismatchedScan,
  type PartialScan,
  type ReconcileBinding,
  type ReconcileCounts,
  type ReconcileLimits,
  type ReconcileOptions,
} from "./reconciler.js";
import type { GitHubErrorKind } from "./transport.js";

/** The lease that makes one poller per store. */
export const FEEDBACK_INTAKE_LEASE = "feedback-intake";

export interface IntakePollTimings {
  intervalMs: number;
  /** Each wait is the interval times a factor in `1 ± jitter`. */
  jitter: number;
  /** At most this many sources are scanned in one cycle; the next cycle goes on from there. */
  sourcesPerCycle: number;
  maxBackoffMs: number;
  leaseTtlMs: number;
}

export const INTAKE_POLL_DEFAULTS: Readonly<IntakePollTimings> = {
  intervalMs: 60_000,
  jitter: 0.1,
  sourcesPerCycle: 10,
  maxBackoffMs: 30 * 60_000,
  leaseTtlMs: 180_000,
};

/** What the poller needs of a binding. The adapter maps the binding store's records onto it. */
export interface IntakeSource {
  bindingId: string;
  /** The binding's revision when listed; `enable` and `suspend` name it. */
  revision: number;
  repositoryId: number;
  /** `owner/name` as enrolled. */
  repositoryName: string;
  state: FeedbackBindingState;
  reviewerIds: readonly number[];
}

/** The binding store, as the poller uses it. */
export interface IntakeSources {
  list(): Promise<IntakeSource[]>;
  /** The baseline is complete: enable the binding, if it is still enrolling at this revision. */
  enable(source: IntakeSource, baseline: IntakeBaselineView): Promise<void>;
  /** Fail closed: suspend the binding with `reason`, if it is still at this revision. */
  suspend(source: IntakeSource, reason: FeedbackReasonCode): Promise<void>;
}

export type IntakeHealthState = "ok" | "enrolling" | "saturated" | "backoff" | "blocked";

export interface IntakeHealth {
  bindingId: string;
  repositoryId: number;
  state: IntakeHealthState;
  reason?: FeedbackReasonCode;
  /** The last failure's kind: a provider error's, or `internal` for anything else. */
  errorKind?: GitHubErrorKind | "internal";
  lastScanAt?: string;
  lastCompleteAt?: string;
  nextScanAt: string;
  /** Consecutive failed scans. */
  failures: number;
  /** The last scan's. */
  counts?: ReconcileCounts;
  saturated?: PartialScan["saturated"];
}

export interface FeedbackIntakePollerOptions {
  sources: IntakeSources;
  journal: IntakeJournal;
  payloads: IntakePayloadStore;
  /**
   * The source's token reader for one scan, resolved once per scan; the transport calls it per
   * request. A rejection here or from the reader blocks the source.
   */
  token(source: IntakeSource): Promise<GitHubToken>;
  /** A reader for one scan, with the scan's token reader and the source's own conditional-request cache. */
  reader(source: IntakeSource, token: GitHubToken, etags: GitHubEtagCache): FeedbackSourceReader;
  /** The router for one source's observations (see `reconcileRepository`). Must fail closed. */
  route(source: IntakeSource): IntakeRouter;
  leases: LeaseStore;
  /** This process, to the lease store and the journal fences. */
  holder: string;
  logger?: Logger;
  timings?: Partial<IntakePollTimings>;
  limits?: Partial<ReconcileLimits>;
  issueComments?: boolean;
  now?: () => number;
  random?: () => number;
}

export type IntakeTick =
  | { status: "ran"; scanned: string[] }
  /** No enabled or enrolling source: no lease is held. */
  | { status: "idle" }
  /** Another process holds the lease, or this one lost it during the cycle. */
  | { status: "standby" }
  | { status: "closed" };

interface SourceRecord extends Omit<IntakeHealth, "nextScanAt"> {
  nextAt: number;
}

type Settled = "scanned" | "lost";

/** One holding of the lease: what a scan captures and proves again before it acts. */
interface Tenure {
  held: HeldLease;
  /** Aborted when this tenure ends: its requests in flight stop. */
  abort: AbortController;
  /** The journal fences taken in this tenure, by repository: one acquisition each, shared. */
  fences: Map<number, Promise<InboxFence>>;
}

/** Thrown by a tenure guard: the tenure is no longer the store's current one. */
class TenureLost extends Error {
  constructor() {
    super("the feedback intake lease tenure ended");
    this.name = "TenureLost";
  }
}
export class FeedbackIntakePoller {
  private readonly opts: FeedbackIntakePollerOptions & IntakePollTimings;
  private readonly now: () => number;
  private readonly random: () => number;
  private tenure: Tenure | undefined;
  private readonly etags = new Map<string, GitHubEtagCache>();
  private readonly records = new Map<string, SourceRecord>();
  /** The last source a cycle took, for round-robin. */
  private cursor = "";
  private timer: ReturnType<typeof setTimeout> | undefined;
  private running: Promise<unknown> | undefined;
  private readonly abort = new AbortController();
  private closed = false;

  constructor(options: FeedbackIntakePollerOptions) {
    this.opts = { ...options, ...INTAKE_POLL_DEFAULTS, ...options.timings };
    this.now = options.now ?? Date.now;
    this.random = options.random ?? Math.random;
  }

  /** Run a cycle now and then one every jittered interval, until `close()`. */
  start(): void {
    if (this.timer || this.closed) return;
    this.schedule(0);
  }

  /** Stop the cycles, abort the requests in flight, and release the lease. */
  async close(): Promise<void> {
    this.closed = true;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    this.abort.abort();
    await this.running?.catch(() => undefined);
    await this.drop();
  }

  /** Every source's health, by binding id. */
  health(): IntakeHealth[] {
    return [...this.records.values()]
      .sort((a, b) => (a.bindingId < b.bindingId ? -1 : a.bindingId > b.bindingId ? 1 : 0))
      .map(({ nextAt, ...rest }) => ({ ...rest, nextScanAt: new Date(nextAt).toISOString() }));
  }

  /** One cycle. `start()` runs them; a test calls this directly. */
  async tick(): Promise<IntakeTick> {
    if (this.closed) return { status: "closed" };
    const listed = (await this.opts.sources.list()).filter((s) => s.state === "enabled" || s.state === "enrolling");
    const ids = new Set(listed.map((s) => s.bindingId));
    for (const id of this.records.keys()) if (!ids.has(id)) this.records.delete(id);
    for (const id of this.etags.keys()) if (!ids.has(id)) this.etags.delete(id);
    // Nothing to poll: hold no lease, so a daemon without bindings leaves no trace in the store.
    if (listed.length === 0) {
      await this.drop();
      return { status: "idle" };
    }
    if (!(await this.hold())) return { status: "standby" };
    const now = this.now();
    const due = listed
      .filter((s) => (this.records.get(s.bindingId)?.nextAt ?? 0) <= now)
      .sort((a, b) => (a.bindingId < b.bindingId ? -1 : a.bindingId > b.bindingId ? 1 : 0));
    const after = due.findIndex((s) => s.bindingId > this.cursor);
    const ordered = after <= 0 ? due : [...due.slice(after), ...due.slice(0, after)];
    const scanned: string[] = [];
    for (const source of ordered.slice(0, this.opts.sourcesPerCycle)) {
      const tenure = this.tenure;
      if (this.closed || !tenure?.held.held) break;
      this.cursor = source.bindingId;
      if ((await this.scan(source, tenure)) === "lost") {
        await this.drop();
        return { status: "standby" };
      }
      scanned.push(source.bindingId);
    }
    return { status: "ran", scanned };
  }

  private schedule(delay: number): void {
    this.timer = setTimeout(() => {
      this.running = this.tick()
        .catch((error: unknown) => this.opts.logger?.warn("feedback intake cycle failed", { error: message(error) }))
        .finally(() => {
          this.running = undefined;
          if (!this.closed) this.schedule(this.jittered(this.opts.intervalMs));
        });
    }, delay);
    this.timer.unref?.();
  }

  private jittered(ms: number): number {
    return Math.max(1, Math.round(ms * (1 + this.opts.jitter * (2 * this.random() - 1))));
  }

  /**
   * Hold the lease: keep it, or take it when it is free. A tenure is kept only while the store
   * still proves it current (its heartbeat may have missed the TTL, and another poller may have
   * taken over since); otherwise it is dropped and a new one taken, which takes fences afresh.
   */
  private async hold(): Promise<boolean> {
    if (this.tenure && (await this.current(this.tenure))) return true;
    if (this.tenure) await this.drop();
    const lease = await this.opts.leases.acquire({
      resource: FEEDBACK_INTAKE_LEASE,
      holder: this.opts.holder,
      ttlMs: this.opts.leaseTtlMs,
      note: "feedback intake poller",
    });
    if (!ownsLease(lease, this.opts.holder)) return false;
    const abort = new AbortController();
    const fences = new Map<number, Promise<InboxFence>>();
    const held = keepLease(this.opts.leases, lease, {
      onLost: () => {
        fences.clear();
        abort.abort();
      },
    });
    this.tenure = { held, abort, fences };
    return true;
  }

  private async drop(): Promise<void> {
    const tenure = this.tenure;
    this.tenure = undefined;
    if (!tenure) return;
    tenure.fences.clear();
    tenure.abort.abort();
    await tenure.held.release().catch(() => undefined);
  }

  /** Proves `tenure` is still the store's current holding of the lease, or throws `TenureLost`. */
  private async proveTenure(tenure: Tenure): Promise<void> {
    if (!tenure.held.held || tenure.abort.signal.aborted || this.tenure !== tenure) throw new TenureLost();
    try {
      await this.opts.leases.withOwnership(tenure.held.lease, async () => undefined);
    } catch {
      throw new TenureLost();
    }
  }

  /**
   * This process's view of `tenure`, without the lease store: the journal's guard, which runs under
   * the journal's lock inside `underTenure`'s exclusion (taking the lease store's there would
   * invert the lock order).
   */
  private checkTenure(tenure: Tenure): void {
    if (!tenure.held.held || tenure.abort.signal.aborted || this.tenure !== tenure) throw new TenureLost();
  }

  /**
   * Run `commit` only while `tenure` is the current holding, under the lease store's exclusion
   * from the proof until `commit` settles: a durable write inside it lands while the tenure is
   * proven current, and no takeover can come between the proof and the write.
   */
  private async underTenure<T>(tenure: Tenure, commit: () => Promise<T>): Promise<T> {
    this.checkTenure(tenure);
    try {
      return await this.opts.leases.withOwnership(tenure.held.lease, commit);
    } catch (error) {
      if (error instanceof OrreryError && error.code === "RUN_LEASED") throw new TenureLost();
      throw error;
    }
  }

  /**
   * The journal fence for `repositoryId` in this tenure, taken only while the tenure is current.
   * Taken once per tenure: a scan and a cursor write that ask together share one acquisition, so
   * neither replaces the other's fence. A failed acquisition is forgotten, to be tried again.
   */
  private fence(tenure: Tenure, repositoryId: number): Promise<InboxFence> {
    const known = tenure.fences.get(repositoryId);
    if (known) return known;
    const taken = this.journalOf(tenure).acquireFence(repositoryId, this.opts.holder, {
      guard: () => this.checkTenure(tenure),
    });
    tenure.fences.set(repositoryId, taken);
    taken.catch(() => {
      if (tenure.fences.get(repositoryId) === taken) tenure.fences.delete(repositoryId);
    });
    return taken;
  }

  /**
   * Move `consumer`'s cursor on `repositoryId`'s journal to `seq` (#2152): the write the batcher's
   * cursor takes, made the way this poller makes its own journal writes. It runs only in this
   * poller's current tenure of the lease, proven under the lease store's exclusion with the write,
   * and presents this tenure's journal fence for the repository (taken now if this tenure has none
   * yet). So only the daemon that polls the source moves a cursor on it, and a process that holds
   * no tenure, or whose tenure ended or was taken over, moves nothing: `REVISION_STALE`, reason
   * `fenced`. The journal refuses a stale fence the same way under its own lock.
   */
  async advanceCursor(repositoryId: number, consumer: string, seq: number): Promise<void> {
    const tenure = this.tenure;
    try {
      if (this.closed || !tenure) throw new TenureLost();
      const fence = await this.fence(tenure, repositoryId);
      await this.journalOf(tenure).advance(repositoryId, consumer, seq, {
        fence,
        guard: () => this.checkTenure(tenure),
      });
    } catch (error) {
      if (error instanceof TenureLost)
        throw new OrreryError("REVISION_STALE", "this process does not hold the feedback intake lease", {
          reason: "fenced",
        });
      throw error;
    }
  }

  /**
   * The journal as `tenure` writes it: each write inside `underTenure`, so it is proven and made
   * durable under one exclusion. Reads go straight through; they take no lock.
   */
  private journalOf(tenure: Tenure): IntakeJournal {
    const journal = this.opts.journal;
    const under = <T>(write: () => Promise<T>) => this.underTenure(tenure, write);
    return {
      observe: (observation, options) => under(() => journal.observe(observation, options)),
      tombstone: (target, options) => under(() => journal.tombstone(target, options)),
      advance: (repositoryId, consumer, seq, options) =>
        under(() => journal.advance(repositoryId, consumer, seq, options)),
      writeCheckpoint: (checkpoint, expectedGeneration, options) =>
        under(() => journal.writeCheckpoint(checkpoint, expectedGeneration, options)),
      writeBaseline: (baseline, options) => under(() => journal.writeBaseline(baseline, options)),
      adopt: (target, options) => under(() => journal.adopt(target, options)),
      acquireFence: (repositoryId, holder, options) => under(() => journal.acquireFence(repositoryId, holder, options)),
      events: (repositoryId, query) => journal.events(repositoryId, query),
      pending: (repositoryId, consumer, query) => journal.pending(repositoryId, consumer, query),
      history: (repositoryId, kind, nativeId, bindingId) => journal.history(repositoryId, kind, nativeId, bindingId),
      checkpoint: (repositoryId) => journal.checkpoint(repositoryId),
      baseline: (repositoryId, bindingId) => journal.baseline(repositoryId, bindingId),
      state: (repositoryId) => journal.state(repositoryId),
      sources: () => journal.sources(),
    };
  }

  private async scan(source: IntakeSource, tenure: Tenure): Promise<Settled> {
    const record: SourceRecord = this.records.get(source.bindingId) ?? {
      bindingId: source.bindingId,
      repositoryId: source.repositoryId,
      state: source.state === "enrolling" ? "enrolling" : "ok",
      failures: 0,
      nextAt: 0,
    };
    this.records.set(source.bindingId, record);
    const at = this.now();
    record.lastScanAt = new Date(at).toISOString();
    let resolved: GitHubToken;
    try {
      resolved = await this.opts.token(source);
    } catch {
      if (!(await this.current(tenure))) return "lost";
      this.fail(record, at, { state: "blocked", reason: "source-secret-unavailable" });
      return "scanned";
    }
    // A refusal at any request: remembered, so the scan's failure is read as a blocked source.
    let refused = false;
    const token: GitHubToken = async (use) => {
      try {
        return await resolved(use);
      } catch (error) {
        refused = true;
        throw error;
      }
    };
    try {
      const fence = await this.fence(tenure, source.repositoryId);
      const deps = {
        reader: this.opts.reader(source, token, this.etagsOf(source)),
        journal: this.journalOf(tenure),
        payloads: this.opts.payloads,
        route: this.opts.route(source),
      };
      const binding: ReconcileBinding = {
        bindingId: source.bindingId,
        repositoryId: source.repositoryId,
        repositoryName: source.repositoryName,
        reviewerIds: new Set(source.reviewerIds),
      };
      const options: ReconcileOptions = {
        fence,
        guard: () => this.checkTenure(tenure),
        signal: AbortSignal.any([this.abort.signal, tenure.abort.signal]),
        now: () => new Date(this.now()),
        ...(this.opts.limits ? { limits: this.opts.limits } : {}),
        ...(this.opts.issueComments ? { issueComments: true } : {}),
      };
      if (source.state === "enrolling") {
        const outcome = await baselineRepository(deps, binding, options);
        if (outcome.status === "complete") {
          await this.underTenure(tenure, () => this.opts.sources.enable(source, outcome.baseline));
          this.succeed(record, at, outcome.counts);
        } else await this.unfinished(tenure, source, record, at, outcome, "enrolling");
      } else {
        const outcome = await reconcileRepository(deps, binding, options);
        if (outcome.status === "complete") this.succeed(record, at, outcome.counts);
        else if (outcome.status === "enrolling") {
          // Enabled, but the journal holds no baseline: everything would look new. Fail closed.
          await this.underTenure(tenure, () => this.opts.sources.suspend(source, "baseline-incomplete"));
          this.fail(record, at, { state: "blocked", reason: "baseline-incomplete" });
        } else await this.unfinished(tenure, source, record, at, outcome, "saturated");
      }
      return "scanned";
    } catch (error) {
      if (
        error instanceof TenureLost ||
        (error instanceof OrreryError &&
          error.code === "REVISION_STALE" &&
          /^fence-/.test(String(error.details?.reason))) ||
        !(await this.current(tenure))
      )
        return "lost";
      if (refused) {
        this.fail(record, at, { state: "blocked", reason: "source-secret-unavailable" });
        return "scanned";
      }
      this.opts.logger?.warn("feedback intake scan failed", {
        bindingId: source.bindingId,
        repositoryId: source.repositoryId,
        error: message(error),
      });
      this.fail(record, at, { state: "backoff", errorKind: "internal" });
      return "scanned";
    }
  }

  /** Whether `tenure` is still the current holding (a refusal of the proof is read as no). */
  private async current(tenure: Tenure): Promise<boolean> {
    try {
      await this.proveTenure(tenure);
      return true;
    } catch {
      return false;
    }
  }

  private async unfinished(
    tenure: Tenure,
    source: IntakeSource,
    record: SourceRecord,
    at: number,
    outcome: PartialScan | MismatchedScan,
    over: "enrolling" | "saturated",
  ): Promise<void> {
    record.counts = outcome.counts;
    if (outcome.status === "mismatch") {
      await this.underTenure(tenure, () => this.opts.sources.suspend(source, "repository-mismatch"));
      this.fail(record, at, { state: "blocked", reason: "repository-mismatch" });
      return;
    }
    const error = outcome.error;
    if (!error) {
      // Over a bound: visible, and read again at the next interval.
      delete record.errorKind;
      record.failures = 0;
      record.state = over;
      record.reason = over === "enrolling" ? "baseline-incomplete" : "scan-saturated";
      record.saturated = outcome.saturated;
      record.nextAt = at + this.jittered(this.opts.intervalMs);
      return;
    }
    const denied = error.kind === "unauthorized" || error.kind === "forbidden";
    this.fail(
      record,
      at,
      denied
        ? { state: "blocked", reason: "source-secret-unavailable", errorKind: error.kind }
        : { state: "backoff", errorKind: error.kind },
      error.kind === "rate-limited" ? error.retryAt : undefined,
    );
  }

  private succeed(record: SourceRecord, at: number, counts: ReconcileCounts): void {
    record.state = "ok";
    delete record.reason;
    delete record.errorKind;
    delete record.saturated;
    record.failures = 0;
    record.counts = counts;
    record.lastCompleteAt = new Date(at).toISOString();
    record.nextAt = at + this.jittered(this.opts.intervalMs);
  }

  private fail(
    record: SourceRecord,
    at: number,
    what: { state: IntakeHealthState; reason?: FeedbackReasonCode; errorKind?: IntakeHealth["errorKind"] },
    retryAt?: number,
  ): void {
    record.failures += 1;
    record.state = what.state;
    if (what.reason) record.reason = what.reason;
    else delete record.reason;
    if (what.errorKind) record.errorKind = what.errorKind;
    else delete record.errorKind;
    delete record.saturated;
    const backoff = Math.min(this.opts.maxBackoffMs, this.opts.intervalMs * 2 ** (record.failures - 1));
    // The provider's guidance, but never sooner than one interval.
    record.nextAt = retryAt !== undefined ? Math.max(retryAt, at + this.opts.intervalMs) : at + this.jittered(backoff);
  }

  private etagsOf(source: IntakeSource): GitHubEtagCache {
    let cache = this.etags.get(source.bindingId);
    if (!cache) {
      cache = new MemoryEtagCache();
      this.etags.set(source.bindingId, cache);
    }
    return cache;
  }
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
