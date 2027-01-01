/** The executor barrel: re-exports every node implementation and assembles the builtin registry. */
import { evalGivenExecutor } from "../evals/given.js";
import { agentExecutor } from "./agent-step.js";
import { decisionExecutor, endExecutor, gateExecutor, setExecutor, startExecutor } from "./basic.js";
import { loopExecutor, parallelExecutor, subworkflowExecutor } from "./containers.js";
import { materializeWorkItemsExecutor } from "../program/executors.js";
import {
  decisionMatrixExecutor,
  planAwaitExecutor,
  planDispatchExecutor,
  planRegisterExecutor,
  planScheduleExecutor,
} from "../plan/executors.js";
import { NodeExecutorRegistry } from "./types.js";
import { memoryConsolidateExecutor, memoryEvidenceExecutor } from "../memory/consolidation-run.js";
import { feedbackLoadExecutor, feedbackReportExecutor } from "../triggers/address-feedback.js";
import {
  feedbackCandidateExecutor,
  feedbackCommandsExecutor,
  feedbackSnapshotExecutor,
} from "../triggers/address-feedback-candidate.js";

export * from "./types.js";
export {
  agentExecutor,
  runAgentTurn,
  validateArtifact,
  watchForArtifacts,
  type AgentTurnSpec,
  type AgentTurnOutcome,
} from "./agent-step.js";
export { startExecutor, endExecutor, setExecutor, decisionExecutor, gateExecutor, askHuman } from "./basic.js";
export { loopExecutor, parallelExecutor, subworkflowExecutor, pausedByChildren, FanOut } from "./containers.js";

/** All node types Orrery ships with, including the program-level and planning custom nodes. */
export function builtinExecutors(): NodeExecutorRegistry {
  return (
    new NodeExecutorRegistry()
      .register(startExecutor)
      .register(endExecutor)
      .register(setExecutor)
      .register(agentExecutor)
      .register(decisionExecutor)
      .register(gateExecutor)
      .register(loopExecutor)
      .register(parallelExecutor)
      .register(subworkflowExecutor)
      .register(materializeWorkItemsExecutor)
      .register(planRegisterExecutor)
      .register(decisionMatrixExecutor)
      .register(planScheduleExecutor)
      .register(planDispatchExecutor)
      .register(planAwaitExecutor)
      .register(evalGivenExecutor)
      // Unbound until a daemon with project memory binds them (`bindMemoryConsolidation`): they
      // refuse to run, but a workflow naming them validates everywhere.
      .register(memoryEvidenceExecutor(undefined))
      .register(memoryConsolidateExecutor(undefined))
      // Unbound until a daemon with feedback triggers binds them (`bindAddressFeedback`, #1852).
      .register(feedbackLoadExecutor(undefined))
      .register(feedbackReportExecutor(undefined))
      .register(feedbackCommandsExecutor(undefined))
      .register(feedbackSnapshotExecutor(undefined))
      .register(feedbackCandidateExecutor(undefined))
  );
}
