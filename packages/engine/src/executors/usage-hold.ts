/**
 * A workflow's usage hold (#1179): before an agent step starts, while a usage window of its
 * agent's login has less left than the workflow's `usageLimits.holdBelowPercentLeft`, the step
 * is held and the person asked. It starts on their say ("start"); any other answer stops it.
 *
 * The limits are the last ones the agent's sessions reported (`AgentHealth.usageLimits`); an
 * agent that reports none is never held. A window whose reset time has passed holds nothing.
 * A run that parks on the question (pause mode) asks once: the resumed attempt takes the answer
 * the held attempt recorded, as a gate does, before it looks at the usage again: a recorded stop
 * holds even when the window has since reset. An answer serves only the attempt right after the
 * one that asked, for the same agent and threshold, so it is used at most once.
 */
import { usageWindowsBelow, type AgentUsageWindow } from "@orrery/agents";
import type { AgentSelector, GateOptionInput } from "@orrery/core";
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
  // A person's answer to this hold, recorded by the attempt that parked on it, decides first.
  const recorded = heldAttemptAnswer(ctx, agent.id, percentLeft);
  const low =
    recorded === undefined
      ? usageWindowsBelow(ctx.agents.health.get(agent.id).usageLimits, percentLeft, ctx.clock.now())
      : [];
  if (recorded === undefined && low.length === 0) return undefined;
  const answer =
    recorded ??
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
 * The answer to the usage hold of this node's previous attempt, when that attempt was cancelled
 * on it (a resumed pause) and the hold was for the same agent and threshold. Steps of other
 * nodes may sit between the two attempts (parallel branches). Only a usage hold's own question
 * counts: a permission answer of that attempt is not an answer to this.
 */
export function heldAttemptAnswer(ctx: StepContext, agentId: string, percentLeft: number): string | undefined {
  const { stepOrder, steps, humanInputs } = ctx.run.state;
  let prev: (typeof steps)[string] | undefined;
  for (let i = stepOrder.indexOf(ctx.step.id) - 1; i >= 0 && !prev; i--) {
    const s = steps[stepOrder[i]!];
    if (s?.nodeId === ctx.nodeId) prev = s;
  }
  if (!prev || prev.attempt !== ctx.step.attempt - 1 || prev.status !== "cancelled") return undefined;
  const prevId = prev.id;
  return Object.values(humanInputs).find((h) => {
    const hold = h.context.usageHold as { agentId?: unknown; holdBelowPercentLeft?: unknown } | undefined;
    return (
      h.stepRunId === prevId &&
      h.answer !== undefined &&
      hold?.agentId === agentId &&
      hold.holdBelowPercentLeft === percentLeft
    );
  })?.answer;
}
