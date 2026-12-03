/**
 * A workflow's usage hold (#1179): before an agent step starts, while a usage window of its
 * agent's login has less left than the workflow's `usageLimits.holdBelowPercentLeft`, the step
 * is held and the person asked. It starts on their say ("start"); any other answer stops it.
 *
 * The limits are the last ones the agent's sessions reported (`AgentHealth.usageLimits`); an
 * agent that reports none is never held. A window whose reset time has passed holds nothing.
 * A run that parks on the question (pause mode) asks once: the resumed attempt takes the answer
 * the held attempt recorded, as a gate does.
 */
import { usageWindowsBelow, type AgentUsageWindow } from "@orca/agents";
import type { AgentSelector, GateOptionInput } from "@orca/core";
import { askHumanInput } from "../human-input.js";
import type { StepContext } from "./types.js";

/** The option that starts a held step; the other one stops it. */
export const USAGE_HOLD_START = "start";
export const USAGE_HOLD_STOP = "stop";

const OPTIONS: GateOptionInput[] = [
  { id: USAGE_HOLD_START, label: "Start the step now" },
  { id: USAGE_HOLD_STOP, label: "Stop the step", destructive: true },
];

/** What a person reads: the lowest window, how much is left, when it resets, and the threshold. */
export function usageHoldQuestion(agentId: string, low: readonly AgentUsageWindow[], percentLeft: number): string {
  const w = low[0]!;
  const left = Math.max(0, Math.round(100 - w.usedPercent));
  const more = low.length > 1 ? ` (and ${low.length - 1} more window${low.length > 2 ? "s" : ""})` : "";
  return (
    `Agent ${agentId}'s ${w.name} has ${left}% left${w.resetsAt ? `, resetting at ${w.resetsAt}` : ""}${more}. ` +
    `This workflow holds a step while a window has less than ${percentLeft}% left. Start the step now?`
  );
}

/**
 * Hold the step on its agent's usage, when the workflow asks for it. Resolves undefined when the
 * step may go ahead, or with why it was stopped.
 */
export async function holdForUsage(
  ctx: StepContext,
  selector: AgentSelector,
): Promise<{ code: "CANCELLED"; message: string; details: Record<string, unknown> } | undefined> {
  const percentLeft = ctx.definition.usageLimits?.holdBelowPercentLeft;
  if (percentLeft === undefined) return undefined;
  const { agent } = ctx.agents.resolve(selector);
  const low = usageWindowsBelow(ctx.agents.health.get(agent.id).usageLimits, percentLeft, ctx.clock.now());
  if (low.length === 0) return undefined;
  const answer =
    heldAttemptAnswer(ctx) ??
    (await askHumanInput({
      port: ctx.humanInput,
      emit: (e) => ctx.run.emit(e),
      clock: ctx.clock,
      runId: ctx.run.id,
      stepRunId: ctx.step.id,
      kind: "decision",
      question: usageHoldQuestion(agent.id, low, percentLeft),
      options: OPTIONS,
      context: { usageHold: { agentId: agent.id, holdBelowPercentLeft: percentLeft, windows: low } },
    }));
  if (answer === USAGE_HOLD_START) return undefined;
  return {
    code: "CANCELLED",
    message: `step ${ctx.nodeId} was held on agent ${agent.id}'s usage limits and not started (answer: ${String(answer)})`,
    details: { nodeId: ctx.nodeId, agentId: agent.id, reason: "usage-hold" },
  };
}

/**
 * The answer to the usage hold of the immediately preceding, cancelled attempt of this node (a
 * resumed pause), if it asked one. Only a usage hold's own question counts: a permission answer
 * of that attempt is not an answer to this.
 */
function heldAttemptAnswer(ctx: StepContext): string | undefined {
  const { stepOrder, steps, humanInputs } = ctx.run.state;
  const prev = steps[stepOrder[stepOrder.indexOf(ctx.step.id) - 1] ?? ""];
  if (!prev || prev.nodeId !== ctx.nodeId || prev.status !== "cancelled") return undefined;
  return Object.values(humanInputs).find(
    (h) => h.stepRunId === prev.id && h.answer !== undefined && h.context.usageHold !== undefined,
  )?.answer;
}
