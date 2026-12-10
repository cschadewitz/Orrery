/**
 * The intake poller (#451; feedback triggers #1852, incubating flag `feedback-triggers`): the
 * daemon's worker that drives the reconciler (`reconciler.ts`) for every enrolled repository.
 * The daemon constructs it only with the flag on (`packages/cli/src/feedback-intake.ts`).
 *
 * - **One poller per store.** A cycle runs only while this process holds the `feedback-intake`
 *   lease (`lease-store.ts`, kept alive by `keepLease`). A second daemon on the same store stands
 *   by. On taking the lease the poller takes each source's journal fence before it writes, so a
 *   poller that lost the lease is refused at the journal (`REVISION_STALE`) and stands by too.
 * - **Idle** while no binding is enabled or enrolling: it lists the bindings and holds no lease.
 * - **A cycle** (every `intervalMs`, 60 s by default, with jitter) takes the enabled and enrolling
 *   sources that are due, round-robin from where the last cycle stopped, at most
 *   `sourcesPerCycle` of them. An enrolling source gets its baseline (`baselineRepository`) and is
 *   enabled once that is complete; an enabled one is reconciled (`reconcileRepository`). Disabled
 *   and suspended sources are not read.
 * - **The token** is read once per scan through `token(source)`, so every scan checks the grant
 *   again. A refused read blocks the source (`source-secret-unavailable`); nothing is requested.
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
import {
  baselineRepository,
  reconcileRepository,
  type FeedbackSourceReader,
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
  /** The source's token, read once per scan. A rejection blocks the source. */
  token(source: IntakeSource): Promise<string>;
  /** A reader for one scan, with the scan's token and the source's own conditional-request cache. */
  reader(source: IntakeSource, token: () => Promise<string>, etags: GitHubEtagCache): FeedbackSourceReader;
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

export class FeedbackIntakePoller {
  private readonly opts: FeedbackIntakePollerOptions & IntakePollTimings;
  private readonly now: () => number;
  private readonly random: () => number;
  private held: HeldLease | undefined;
  private readonly fences = new Map<number, InboxFence>();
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
      if (this.closed || !this.held?.held) break;
      this.cursor = source.bindingId;
      if ((await this.scan(source)) === "lost") {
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

  /** Hold the lease: keep it, or take it when it is free. A new tenure takes fences afresh. */
  private async hold(): Promise<boolean> {
    if (this.held?.held) return true;
    if (this.held) await this.drop();
    const lease = await this.opts.leases.acquire({
      resource: FEEDBACK_INTAKE_LEASE,
      holder: this.opts.holder,
      ttlMs: this.opts.leaseTtlMs,
      note: "feedback intake poller",
    });
    if (!ownsLease(lease, this.opts.holder)) return false;
    this.fences.clear();
    this.held = keepLease(this.opts.leases, lease, { onLost: () => this.fences.clear() });
    return true;
  }

  private async drop(): Promise<void> {
    const held = this.held;
    this.held = undefined;
    this.fences.clear();
    await held?.release().catch(() => undefined);
  }

  private async fence(repositoryId: number): Promise<InboxFence> {
    const known = this.fences.get(repositoryId);
    if (known) return known;
    const fence = await this.opts.journal.acquireFence(repositoryId, this.opts.holder);
    this.fences.set(repositoryId, fence);
    return fence;
  }

  private async scan(source: IntakeSource): Promise<Settled> {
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
    let token: string;
    try {
      token = await this.opts.token(source);
    } catch {
      this.fail(record, at, { state: "blocked", reason: "source-secret-unavailable" });
      return "scanned";
    }
    try {
      const fence = await this.fence(source.repositoryId);
      const deps = {
        reader: this.opts.reader(source, () => Promise.resolve(token), this.etagsOf(source)),
        journal: this.opts.journal,
        payloads: this.opts.payloads,
      };
      const binding: ReconcileBinding = {
        bindingId: source.bindingId,
        repositoryId: source.repositoryId,
        repositoryName: source.repositoryName,
        reviewerIds: new Set(source.reviewerIds),
      };
      const options: ReconcileOptions = {
        fence,
        signal: this.abort.signal,
        now: () => new Date(this.now()),
        ...(this.opts.limits ? { limits: this.opts.limits } : {}),
        ...(this.opts.issueComments ? { issueComments: true } : {}),
      };
      if (source.state === "enrolling") {
        const outcome = await baselineRepository(deps, binding, options);
        if (outcome.status === "complete") {
          await this.opts.sources.enable(source, outcome.baseline);
          this.succeed(record, at, outcome.counts);
        } else await this.unfinished(source, record, at, outcome, "enrolling");
      } else {
        const outcome = await reconcileRepository(deps, binding, options);
        if (outcome.status === "complete") this.succeed(record, at, outcome.counts);
        else if (outcome.status === "enrolling") {
          // Enabled, but the journal holds no baseline: everything would look new. Fail closed.
          await this.opts.sources.suspend(source, "baseline-incomplete");
          this.fail(record, at, { state: "blocked", reason: "baseline-incomplete" });
        } else await this.unfinished(source, record, at, outcome, "saturated");
      }
      return "scanned";
    } catch (error) {
      if (
        error instanceof OrreryError &&
        error.code === "REVISION_STALE" &&
        /^fence-/.test(String(error.details?.reason))
      )
        return "lost";
      this.opts.logger?.warn("feedback intake scan failed", {
        bindingId: source.bindingId,
        repositoryId: source.repositoryId,
        error: message(error),
      });
      this.fail(record, at, { state: "backoff", errorKind: "internal" });
      return "scanned";
    }
  }

  private async unfinished(
    source: IntakeSource,
    record: SourceRecord,
    at: number,
    outcome: PartialScan | MismatchedScan,
    over: "enrolling" | "saturated",
  ): Promise<void> {
    record.counts = outcome.counts;
    if (outcome.status === "mismatch") {
      await this.opts.sources.suspend(source, "repository-mismatch");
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
