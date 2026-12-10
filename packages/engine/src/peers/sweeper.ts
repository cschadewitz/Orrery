/**
 * The peer sweeper and restart recovery (#375; incubating flag `peer-collaboration`).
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
  /** Errors are the sweeper's own and never stop it. */
  readonly onError?: (error: unknown, scopeId?: string) => void;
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
        this.note(scopeId, await this.options.journal.state(scopeId));
      } catch (error) {
        this.options.onError?.(error, scopeId);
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
        this.note(scopeId, await this.options.journal.state(scopeId));
      } catch (error) {
        this.options.onError?.(error, scopeId);
      }
    }
    return written;
  }

  private async closeFinished(scopeId: string, state: PeerScopeState): Promise<number> {
    if (!this.options.runStatus) return 0;
    let closed = 0;
    const statuses = new Map<string, PeerRunStatus>();
    for (const participant of Object.values(state.participants)) {
      if (participant.state === "closed" || participant.binding.kind !== "step") continue;
      const runId = participant.binding.runId;
      if (!statuses.has(runId)) statuses.set(runId, await this.options.runStatus(runId));
      const status = statuses.get(runId)!;
      if (status === "live") continue;
      const reason: PeerCloseReason = status === "cancelled" ? "cancelled" : "run-ended";
      await this.options.service.close({ scopeId, participantId: participant.participantId, reason });
      closed++;
    }
    return closed;
  }

  private async refresh(scopeId: string): Promise<void> {
    try {
      this.note(scopeId, await this.options.journal.state(scopeId));
      this.schedule();
    } catch (error) {
      this.options.onError?.(error, scopeId);
    }
  }

  private note(scopeId: string, state: PeerScopeState): void {
    const next = nextPeerSweepAt(state, this.clock());
    if (next === undefined) this.due.delete(scopeId);
    else this.due.set(scopeId, next);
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
