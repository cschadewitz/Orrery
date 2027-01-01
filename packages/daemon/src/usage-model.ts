/**
 * The usage ledger in the daemon (#345, incubating flag `usage-ledger`): a run is recorded when it
 * ends, and `usage.summary` first records what is missing. That covers runs still going, runs that
 * ended while no daemon was up, and those from before the flag was turned on.
 */
import {
  describeError,
  summarizeUsage,
  usageSourceOf,
  type Logger,
  type OrreryEvent,
  type UsageEntry,
} from "@orrery/core";
import type { Orchestrator } from "@orrery/engine";
import type { UsageSummaryParams, UsageSummaryResult } from "@orrery/protocol";
import type { UsageLedger } from "@orrery/store";

export interface UsageModelOptions {
  orchestrator: Pick<Orchestrator, "listRuns" | "getSummary" | "eventsRange" | "subscribe" | "agents" | "clock">;
  ledger: UsageLedger;
  logger: Pick<Logger, "warn">;
  /** A `--read-only` daemon records nothing. */
  readOnly?: boolean;
}

const ENDED: ReadonlySet<OrreryEvent["type"]> = new Set(["run.completed", "run.failed", "run.cancelled"]);

export class UsageModel {
  /** When each run this process has recorded had ended, by its log. */
  private readonly settled = new Map<string, string>();
  private readonly pending = new Set<Promise<unknown>>();
  private readonly stopListening: () => void;

  constructor(private readonly options: UsageModelOptions) {
    this.stopListening = options.readOnly
      ? () => undefined
      : options.orchestrator.subscribe((event) => {
          if (!ENDED.has(event.type)) return;
          const work = this.record(event.runId, event.at).finally(() => this.pending.delete(work));
          this.pending.add(work);
        });
  }

  /** `visible` is set for a caller limited to some runs. */
  async summary(
    { from, to, by }: UsageSummaryParams,
    visible?: (runId: string) => Promise<boolean>,
  ): Promise<UsageSummaryResult> {
    const { ledger, orchestrator } = this.options;
    const asOf = orchestrator.clock.isoNow();
    const recordedAt = await ledger.recordedAt();
    const runs = new Set<string>();
    let missingRuns = 0;
    for (const runId of await orchestrator.listRuns()) {
      if (visible && !(await visible(runId))) continue;
      runs.add(runId);
      if (!(await this.upToDate(runId, recordedAt.get(runId)))) missingRuns++;
    }
    const window = { from, to };
    // A run whose log is gone still used what it used, but nobody can say who may see it.
    const entries = (await ledger.entries(window)).filter((e) => !visible || runs.has(e.runId));
    return {
      asOf,
      ...summarizeUsage(entries, window, by),
      sources: this.sources(entries),
      missingRuns,
    };
  }

  /** Stops listening, and waits for what is being recorded. */
  async close(): Promise<void> {
    this.stopListening();
    await Promise.allSettled(this.pending);
  }

  /** Whether the ledger has all the run used so far, recording it first where this daemon may. */
  private async upToDate(runId: string, recordedAt: string | undefined): Promise<boolean> {
    let ended: string | undefined;
    try {
      ended = (await this.options.orchestrator.getSummary(runId)).completedAt;
    } catch (error) {
      this.warn(runId, error);
      return false;
    }
    if (ended !== undefined) {
      if (this.settled.get(runId) === ended) return true;
      if (recordedAt !== undefined && Date.parse(recordedAt) > Date.parse(ended)) return true;
    }
    return !this.options.readOnly && this.record(runId, ended);
  }

  private async record(runId: string, ended: string | undefined): Promise<boolean> {
    try {
      const { ledger, orchestrator } = this.options;
      await ledger.recordRun({ readRange: (id, range) => orchestrator.eventsRange(id, range) }, runId);
      if (ended === undefined) this.settled.delete(runId);
      else this.settled.set(runId, ended);
      return true;
    } catch (error) {
      this.warn(runId, error);
      return false;
    }
  }

  private sources(entries: readonly UsageEntry[]): UsageSummaryResult["sources"] {
    const used = new Set(entries.map((e) => e.agentId));
    return this.options.orchestrator.agents
      .listAgents()
      .filter((agent) => used.has(agent.id))
      .map((agent) => ({ agentId: agent.id, ...usageSourceOf(agent) }));
  }

  private warn(runId: string, error: unknown): void {
    this.options.logger.warn("a run's usage was not recorded", { runId, error: describeError(error) });
  }
}
