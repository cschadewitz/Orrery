/** How asking an agent one question fails: a fixed code, and never the agent's own text. */
import { OrreryError } from "@orrery/core";

const MEANINGS = {
  "not-signed-in": "the agent is not signed in on this machine",
  "not-on-a-plan": "the agent did not say that it is signed in with a plan",
  unsupported: "the agent cannot be asked a question as configured",
  "start-failed": "the agent did not start",
  cancelled: "the question was cancelled",
  busy: "another question is still being answered",
  "used-a-tool": "the agent used a tool instead of only answering; its answer was dropped",
  refused: "the model refused to answer",
  truncated: "the answer was cut off at the model's length limit",
  "no-answer": "the agent ended its turn without an answer",
  "usage-limit": "the agent's plan or rate limit was reached",
  "agent-failed": "the agent failed while answering",
} as const;

export type AgentAskFailureCode = keyof typeof MEANINGS;

/** `cause` is what the route threw, for a log; `code` is what a caller decides by. */
export class AgentAskFailed extends Error {
  /**
   * What the agent had said the question cost before it failed. It may have spent more since, and
   * absent means it had said nothing, not that nothing was spent.
   */
  cost?: { amount: number; currency: string } | undefined;

  constructor(
    readonly code: AgentAskFailureCode,
    readonly agentId: string,
    cause?: unknown,
  ) {
    super(`agent ${agentId}: ${MEANINGS[code]}`, cause === undefined ? undefined : { cause });
    this.name = "AgentAskFailed";
  }
}

const REASONS: Readonly<Record<string, AgentAskFailureCode>> = {
  "claude-not-logged-in": "not-signed-in",
  "codex-login-required": "not-signed-in",
  "usage-limit": "usage-limit",
  "rate-limit": "usage-limit",
  "codex-usage-limit": "usage-limit",
  "codex-rate-limit": "usage-limit",
};
/** Every `details.reason` by which a route says that its agent cannot be used now, whoever asks (#2471). */
export const AGENT_UNAVAILABLE_REASONS: ReadonlySet<string> = new Set(Object.keys(REASONS));
/** ACP's `auth_required`. */
const ACP_AUTH_REQUIRED = -32000;

/** What a route's error means to the caller. `otherwise` is for one that says nothing more. */
export function askFailure(
  agentId: string,
  error: unknown,
  otherwise: "start-failed" | "agent-failed",
): AgentAskFailed {
  if (error instanceof AgentAskFailed) return error;
  let code: AgentAskFailureCode = otherwise;
  const seen = new Set<unknown>();
  for (let e = error; typeof e === "object" && e !== null && !seen.has(e); e = (e as { cause?: unknown }).cause) {
    seen.add(e);
    if (e instanceof OrreryError) {
      const reason = (e.details as { reason?: unknown } | undefined)?.reason;
      const known = typeof reason === "string" && Object.hasOwn(REASONS, reason) ? REASONS[reason] : undefined;
      if (known) return new AgentAskFailed(known, agentId, error);
      if (e.code === "CANCELLED") return new AgentAskFailed("cancelled", agentId, error);
      if (e.code === "NOT_SUPPORTED" || e.code === "CONFIG_INVALID" || e.code === "AGENT_MODEL_NOT_FOUND")
        code = "unsupported";
    } else if ((e as { code?: unknown }).code === ACP_AUTH_REQUIRED)
      return new AgentAskFailed("not-signed-in", agentId, error);
  }
  return new AgentAskFailed(code, agentId, error);
}
