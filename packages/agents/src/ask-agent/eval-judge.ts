/**
 * Asks a configured agent an eval judge's question (#2468, incubating flag `evals`): the
 * `EvalJudgeAsk` that `gradeWithEvalJudge` in `@orrery/core` is given.
 *
 * Each question starts an agent of its own and stops it afterwards. A trial takes minutes, so the
 * seconds that costs do not matter, and nothing is left running between experiments.
 *
 * Naming the agent in a suite is the person's say that it may be asked, on whatever sign-in it has.
 * The agent's own route must be on, as for a step. How many questions there are is the suite's
 * trials times its judges, which the runner bounds.
 */
import {
  EVALS_FLAG,
  EvalUsageSchema,
  featureEnabled,
  OrreryError,
  silentLogger,
  type AgentSelector,
  type AgentSpec,
  type EvalJudgeAsk,
  type EvalUsage,
  type Logger,
} from "@orrery/core";
import { askRoute } from "./agent.js";
import { openAgentAsker, type AgentAnswer, type AgentAsker } from "./asker.js";
import { AgentAskFailed } from "./errors.js";

export interface EvalJudgeAskOptions {
  /** The configuration's agent for a selector. Throws when there is none, as `HostRegistry.resolve` does. */
  resolveAgent: (selector: AgentSelector) => AgentSpec;
  /** Gets fixed codes only: what an agent or its start threw can hold anything, so it is not logged. */
  logger?: Logger | undefined;
}

const NOT_ASKED: EvalUsage = { turns: 0, costs: [], costComplete: true };

/**
 * What a question that was sent cost. Without an answer, a cost the agent had reported is the least it
 * spent. An agent names its own currency, so one that a grade could not hold counts as not reported.
 */
function usageOf(cost: AgentAnswer["cost"], answered: boolean): EvalUsage {
  const usage = EvalUsageSchema.safeParse({
    turns: 1,
    costs: cost ? [cost] : [],
    costComplete: answered && cost !== undefined,
  });
  return usage.success ? usage.data : { turns: 1, costs: [], costComplete: false };
}

const codeOf = (error: unknown) => (error instanceof OrreryError ? error.code : "unknown");

export function evalJudgeAsk({ resolveAgent, logger = silentLogger }: EvalJudgeAskOptions): EvalJudgeAsk {
  return async (selector, { system, schema, text }, { signal, beforeSend }) => {
    if (!featureEnabled(EVALS_FLAG)) throw new OrreryError("NOT_SUPPORTED", `evals need the ${EVALS_FLAG} feature on`);
    let agent: AgentSpec;
    try {
      agent = resolveAgent(selector);
    } catch (error) {
      logger.warn("an eval judge's agent was not found", { code: codeOf(error) });
      return { failed: "The configuration has no agent for this judge.", usage: NOT_ASKED };
    }
    const agentId = agent.id;
    const route = askRoute(agent);
    // The two routes that are features are named after them.
    if (route !== "acp" && !featureEnabled(route))
      return { agentId, failed: `The judge's agent needs the ${route} feature, which is off.`, usage: NOT_ASKED };

    let sent = false;
    let asker: AgentAsker | undefined;
    try {
      asker = await openAgentAsker({
        agent,
        model: agent.defaultModel,
        system,
        schema,
        startNext: false,
        signal,
      });
      await beforeSend?.();
      const answer = await asker.ask(text, { signal, beforeSend: () => void (sent = true) });
      return { agentId, model: answer.model, text: answer.text, usage: usageOf(answer.cost, true) };
    } catch (error) {
      if (!(error instanceof AgentAskFailed)) throw error;
      logger.warn("an eval judge did not answer", { agentId, route, code: error.code, sent });
      return {
        agentId,
        failed: `The judge gave no answer: ${error.message}.`,
        usage: sent ? usageOf(error.cost, false) : NOT_ASKED,
      };
    } finally {
      // The answer does not wait for the process to stop.
      void asker?.close().catch(() => logger.warn("an eval judge's agent may still be running", { agentId, route }));
    }
  };
}
