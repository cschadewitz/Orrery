/**
 * The usage ledger in the daemon (#345, incubating flag `usage-ledger`): a run is recorded when it
 * ends, and `usage.summary` first records what is missing. That covers runs still going, runs that
 * ended while no daemon was up, and those from before the flag was turned on. A run counts as recorded
 * only by the ledger's receipt for its log as it is now, never by when something of it was written.
 */
import {
  describeError,
  summarizeUsage,
  usageSourceOf,
  type Logger,
  type OrreryEvent,
  type UsageEntry,
  type UsageReceipt,
} from "@orrery/core";
import type { Orchestrator } from "@orrery/engine";
import type { UsageSummaryParams, UsageSummaryResult } from "@orrery/protocol";
import type { EventStore, UsageLedger } from "@orrery/store";

export interface UsageModelOptions {
  orchestrator: Pick<Orchestrator, "listRuns" | "eventsRange" | "subscribe" | "agents" | "clock">;
  ledger: UsageLedger;
  logger: Pick<Logger, "warn">;
  /** A `--read-only` daemon records nothing. */
  readOnly?: boolean;
}

const ENDED: ReadonlySet<OrreryEvent["type"]> = new Set(["run.completed", "run.failed", "run.cancelled"]);

export class UsageModel {
  private readonly events: Pick<EventStore, "readRange">;
  private readonly pending = new Set<Promise<unknown>>();
  private readonly stopListening: () => void;

  constructor(private readonly options: UsageModelOptions) {
    this.events = { readRange: (runId, range) => options.orchestrator.eventsRange(runId, range) };
    this.stopListening = options.readOnly
      ? () => undefined
      : options.orchestrator.subscribe((event) => {
          if (!ENDED.has(event.type)) return;
          const work = this.record(event.runId).finally(() => this.pending.delete(work));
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
    const receipts = await ledger.receipts();
    /** The runs recorded from the log they have now, which is the one that says who may see them. */
    const recorded = new Set<string>();
    let missingRuns = 0;
    for (const runId of await orchestrator.listRuns()) {
      if (visible && !(await visible(runId))) continue;
      if (await this.upToDate(runId, receipts.get(runId))) recorded.add(runId);
      else missingRuns++;
    }
    const window = { from, to };
    // A run whose log is gone or was replaced still used what it used, but nobody can say who may see it.
    const entries = (await ledger.entries(window)).filter((e) => !visible || recorded.has(e.runId));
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
  private async upToDate(runId: string, receipt: UsageReceipt | undefined): Promise<boolean> {
    try {
      if (receipt && (await this.options.ledger.recorded(this.events, receipt))) return true;
    } catch (error) {
      this.warn(runId, error);
      return false;
    }
    return !this.options.readOnly && this.record(runId);
  }

  private async record(runId: string): Promise<boolean> {
    try {
      await this.options.ledger.recordRun(this.events, runId);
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
