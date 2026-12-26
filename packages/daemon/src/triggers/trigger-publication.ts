/**
 * The daemon side of feedback publication (#453, #454; experimental flag `feedback-triggers`,
 * #1852): how a batch's run ended, and what it recorded, read from the run itself.
 *
 * - `runEnd` reads the run's status: completed, failed or cancelled. A run not yet terminal, or
 *   one that cannot be read, is `unknown`, which leaves its lane as it is.
 * - `evidence` reads the run's artifacts and maps them (`feedbackRunEvidence`). A run that cannot
 *   be read throws: the lane stays occupied and the next sweep tries again, rather than reading
 *   the failure as "nothing to publish".
 *
 * Readers only: nothing here writes to the run.
 */
import type { FeedbackBatch, FeedbackDispatchIntent } from "@orrery/core";
import {
  feedbackRunEvidence,
  type FeedbackRunEndState,
  type FeedbackRunEvidence,
  type Orchestrator,
} from "@orrery/engine";

const ENDS = new Set<FeedbackRunEndState>(["completed", "failed", "cancelled"]);

export function triggerPublicationRuns(orchestrator: Pick<Orchestrator, "getSummary" | "getState">): {
  runEnd(intent: FeedbackDispatchIntent): Promise<FeedbackRunEndState>;
  evidence(runId: string, batch: FeedbackBatch): Promise<FeedbackRunEvidence | undefined>;
} {
  return {
    runEnd: async (intent) => {
      const runId = intent.receipt?.runId;
      if (!runId) return "unknown";
      try {
        const { status } = await orchestrator.getSummary(runId);
        return ENDS.has(status as FeedbackRunEndState) ? (status as FeedbackRunEndState) : "unknown";
      } catch {
        return "unknown";
      }
    },
    evidence: async (runId, batch) => {
      const state = await orchestrator.getState(runId);
      return feedbackRunEvidence(batch, runId, Object.values(state.artifacts), Object.values(state.steps));
    },
  };
}
