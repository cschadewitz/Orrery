/**
 * The peer sweeper and restart recovery (#375; experimental flag `peer-collaboration`).
 *
 * Time decides three things in a mailbox that nothing else writes down: a message outlives its
 * time to live, a claim passes its deadline unconfirmed, and a released delivery's backoff ends.
 * The service already sweeps a scope before every claim, so correctness never waits on this
 * timer; the sweeper makes the journal (and so the operator's view and `peers.changed`) say so
 * on time, and wakes waiters whose backoff ended.
 *
 * Recovery runs once when the daemon starts, before any run is driven again:
 * - every scope is swept, so a claim a crashed process held lapses (marked as a possible
 *   duplicate: the hand-over may have reached the agent) and expired messages are written;
 * - a participant whose run is finished, or no longer exists, is closed (`run-ended`, or
 *   `cancelled` for a cancelled run), so nothing waits on a mailbox no one will read;
 * - a participant of a run that will be driven again stays registered at its generation: the
 *   resumed step registers again, finds it, and advances it, so the old session's calls are stale.
 * Nothing is reopened, re-admitted or re-sent: the journal is replayed as it is.
 *
 * A scope whose sweep fails (its journal unreadable, say) is left as it is, pending, and tried
 * again after a backoff that doubles up to `retryMaxMs`; it never spins. Its failures are reported
 * on the 1st, 2nd, 4th, 8th... in a row, so a persistent failure cannot flood the log, and the
 * retry state clears on the first sweep that succeeds. Other scopes sweep on their own times.
 * While a retry is scheduled, change notifications for that scope read nothing: the retry is its
 * next read, so a burst of changes can neither read a failing journal again before the deadline
 * nor move it. Notifications for a scope whose read is already under way are coalesced into one
 * more read after it.
 */
import type { PeerCloseReason, PeerScopeState } from "@orrery/core";
import { nextPeerSweepAt } from "@orrery/core";
import type { MailboxJournal } from "@orrery/store";
import type { JournalPeerService } from "./service.js";

/** What recovery needs to know about a participant's run. */
export type PeerRunStatus = "live" | "ended" | "cancelled" | "missing";

export interface PeerSweeperOptions {
  readonly service: JournalPeerService;
  readonly journal: MailboxJournal;
  /** Milliseconds since the epoch. Default `Date.now`. */
  readonly clock?: () => number;
  /** A run's status, for recovery. Absent: recovery closes nothing. */
  readonly runStatus?: (runId: string) => Promise<PeerRunStatus>;
  /** The longest the timer sleeps before looking again. Default one minute. */
  readonly maxSleepMs?: number;
  /**
   * Errors are the sweeper's own and never stop it. A scope's consecutive failures are reported on
   * the 1st, 2nd, 4th, 8th... (`attempts` counts them), so a persistent failure is bounded.
   */
  readonly onError?: (error: unknown, scopeId?: string, attempts?: number) => void;
  /** The first retry after a scope's sweep fails. Default one second; it doubles each time. */
  readonly retryBaseMs?: number;
  /** The longest wait between retries of a failing scope. Default `maxSleepMs` (one minute). */
  readonly retryMaxMs?: number;
}

export interface PeerRecoveryReport {
  readonly scopes: number;
  /** Events the sweep wrote: expiries and lapsed claims. */
  readonly swept: number;
  /** Participants closed because their run is over. */
  readonly closed: number;
}

export class PeerSweeper {
  private timer: ReturnType<typeof setTimeout> | undefined;
  private wakeAt: number | undefined;
  /** Each scope's next due time, as last read. */
  private readonly due = new Map<string, number>();
  /** Scopes whose last sweep failed: failures in a row, and when to try again. */
  private readonly failing = new Map<string, { attempts: number; retryAt: number }>();
  /** Scopes a change notification is reading now, and whether another change came meanwhile. */
  private readonly refreshing = new Map<string, { again: boolean }>();
  private unsubscribe: (() => void) | undefined;
  private stopped = true;
  private running: Promise<void> = Promise.resolve();
  private readonly clock: () => number;

  constructor(private readonly options: PeerSweeperOptions) {
    this.clock = options.clock ?? Date.now;
  }

  /** Recover every scope, then keep sweeping until `stop`. */
  async start(): Promise<PeerRecoveryReport> {
    this.stopped = false;
    const report = await this.recover();
    this.unsubscribe = this.options.service.onChange(({ scopeId }) => {
      if (!this.stopped) void this.refresh(scopeId);
    });
    this.schedule();
    return report;
  }

  async stop(): Promise<void> {
    this.stopped = true;
    this.unsubscribe?.();
    this.unsubscribe = undefined;
    if (this.timer) clearTimeout(this.timer);
    this.timer = undefined;
    await this.running;
  }

  /** Restart recovery: sweep every scope and close the participants of finished runs. */
  async recover(): Promise<PeerRecoveryReport> {
    const scopes = await this.options.journal.list();
    let swept = 0;
    let closed = 0;
    for (const scopeId of scopes) {
      try {
        swept += await this.options.service.sweep(scopeId);
        const state = await this.options.journal.state(scopeId);
        closed += await this.closeFinished(scopeId, state);
        this.failing.delete(scopeId);
        this.note(scopeId, await this.options.journal.state(scopeId));
      } catch (error) {
        this.failed(scopeId, error);
      }
    }
    return { scopes: scopes.length, swept, closed };
  }

  /** Sweep every scope that is due now. Returns the events written. */
  async tick(): Promise<number> {
    const now = this.clock();
    let written = 0;
    for (const [scopeId, at] of [...this.due]) {
      if (at > now) continue;
      try {
        written += await this.options.service.sweep(scopeId);
        // A backoff that ended writes nothing: its waiters look again.
        this.options.service.nudge(scopeId);
        const state = await this.options.journal.state(scopeId);
        this.failing.delete(scopeId);
        this.note(scopeId, state);
      } catch (error) {
        this.failed(scopeId, error);
      }
    }
    return written;
  }

  /** How many sweeps of `scopeId` have failed in a row (0 when its last one succeeded). */
  failures(scopeId: string): number {
    return this.failing.get(scopeId)?.attempts ?? 0;
  }

  /** When a failing scope's sweep is tried again (undefined when it is not failing). */
  retryAt(scopeId: string): number | undefined {
    return this.failing.get(scopeId)?.retryAt;
  }

  /** A scope's sweep failed: leave it pending, try again after a bounded backoff, report sparingly. */
  private failed(scopeId: string, error: unknown): void {
    const attempts = (this.failing.get(scopeId)?.attempts ?? 0) + 1;
    const base = this.options.retryBaseMs ?? 1_000;
    const max = this.options.retryMaxMs ?? this.options.maxSleepMs ?? 60_000;
    const retryAt = this.clock() + Math.min(base * 2 ** Math.min(attempts - 1, 30), max);
    this.failing.set(scopeId, { attempts, retryAt });
    this.due.set(scopeId, retryAt);
    // 1, 2, 4, 8...: a power of two.
    if ((attempts & (attempts - 1)) === 0) this.options.onError?.(error, scopeId, attempts);
  }

  private async closeFinished(scopeId: string, state: PeerScopeState): Promise<number> {
    if (!this.options.runStatus) return 0;
    let closed = 0;
    const statuses = new Map<string, PeerRunStatus>();
    for (const participant of Object.values(state.participants)) {
      if (participant.state === "closed") continue;
      // A principal participant (#1890) has no run of its own: it stays while the scope's root does.
      const runId =
        participant.binding.kind === "step"
          ? participant.binding.runId
          : state.scope?.kind === "run"
            ? state.scope.rootRunId
            : undefined;
      if (runId === undefined) continue;
      if (!statuses.has(runId)) statuses.set(runId, await this.options.runStatus(runId));
      const status = statuses.get(runId)!;
      if (status === "live") continue;
      const reason: PeerCloseReason = status === "cancelled" ? "cancelled" : "run-ended";
      await this.options.service.close({ scopeId, participantId: participant.participantId, reason });
      closed++;
    }
    return closed;
  }

  /**
   * A change in `scopeId`: read its next due time. Deferred while a retry is scheduled (the timer's
   * retry is its next read, and its deadline stays put), and coalesced while a read is under way.
   */
  private async refresh(scopeId: string): Promise<void> {
    if (this.failing.has(scopeId)) return;
    const busy = this.refreshing.get(scopeId);
    if (busy) {
      busy.again = true;
      return;
    }
    const mine = { again: false };
    this.refreshing.set(scopeId, mine);
    try {
      do {
        mine.again = false;
        try {
          this.note(scopeId, await this.options.journal.state(scopeId));
        } catch (error) {
          // A retry the timer scheduled while this read was under way already counts the failure.
          if (!this.failing.has(scopeId)) this.failed(scopeId, error);
        }
      } while (mine.again && !this.stopped && !this.failing.has(scopeId));
    } finally {
      this.refreshing.delete(scopeId);
    }
    this.schedule();
  }

  /** The scope's next due time from its state, never earlier than a pending retry. */
  private note(scopeId: string, state: PeerScopeState): void {
    const next = nextPeerSweepAt(state, this.clock());
    const retry = this.failing.get(scopeId)?.retryAt;
    const at = retry === undefined ? next : next === undefined ? retry : Math.max(next, retry);
    if (at === undefined) this.due.delete(scopeId);
    else this.due.set(scopeId, at);
  }

  private schedule(): void {
    if (this.stopped) return;
    const now = this.clock();
    const earliest = Math.min(...this.due.values(), now + (this.options.maxSleepMs ?? 60_000));
    if (this.timer && this.wakeAt !== undefined && this.wakeAt <= earliest) return;
    if (this.timer) clearTimeout(this.timer);
    this.wakeAt = earliest;
    this.timer = setTimeout(
      () => {
        this.timer = undefined;
        this.wakeAt = undefined;
        this.running = this.tick()
          .catch((error: unknown) => this.options.onError?.(error))
          .then(() => this.schedule());
      },
      Math.max(0, earliest - now),
    );
    this.timer.unref?.();
  }
}
