/**
 * Claude Code's offer to retry a refused turn on another model (#1135). When the model ends a
 * turn with a refusal and a fallback model is set up, Claude Code asks its host whether to
 * retry on that model (`request_user_dialog`, kind `refusal_fallback_prompt`) before it does.
 * A retry keeps the session on the fallback model, so on ORCA's route it is a person's choice:
 * the offer becomes a one-question form, put to a person as Claude's questions are, and only
 * their pick of "retry" retries. Anything else, no answer included, is `cancelled`: Claude Code
 * then ends the turn with the refusal, as it does with no host to ask. Only an offer from the
 * session's own model to another model it offers is shown at all, and the retry Claude Code then
 * reports must be the one the person picked (`session.ts`), or the session is stopped.
 *
 * ORCA declares only this dialog kind; another kind Claude Code sends anyway is cancelled
 * without asking anybody.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { ELICITATION_LIMITS, type ElicitationAnswer, type ElicitationForm } from "@orca/core";
import { claudeLabel } from "./config-options.js";

/** The one dialog kind ORCA renders on the Claude Agent SDK route. */
export const CLAUDE_REFUSAL_FALLBACK_DIALOG = "refusal_fallback_prompt";

/** The form's one field, and the pick that retries. */
export const REFUSAL_FALLBACK_FIELD = "choice";
export const REFUSAL_FALLBACK_RETRY = "retry_fallback";
const STOP = "stop";

const MAX_MODEL = 200;

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * The form a person answers for Claude Code's offer, or why ORCA does not show it (then
 * nobody is asked, and the turn ends with the refusal).
 */
export function refusalFallbackForm(payload: unknown): { form: ElicitationForm } | { refused: string } {
  if (!isRecord(payload)) return { refused: "the offer has no details" };
  const original = claudeLabel(payload.originalModel, MAX_MODEL);
  const fallback = claudeLabel(payload.fallbackModel, MAX_MODEL);
  if (!original || !fallback) return { refused: "the offer does not name both models" };
  // What Claude Code says about the refusal, for a person to read; never parsed.
  const said = [
    claudeLabel(payload.guidanceText, ELICITATION_LIMITS.label),
    isRecord(payload.servedNotice) ? claudeLabel(payload.servedNotice.text, ELICITATION_LIMITS.label) : undefined,
  ].filter((t): t is string => t !== undefined);
  const message = [
    `Claude's model (${original}) declined this turn. Claude Code can retry the turn on ${fallback}, and the session then stays on ${fallback}.`,
    ...said,
  ]
    .join("\n\n")
    .slice(0, ELICITATION_LIMITS.message);
  return {
    form: {
      message,
      fields: [
        {
          key: REFUSAL_FALLBACK_FIELD,
          kind: "choice",
          required: true,
          options: [
            { value: REFUSAL_FALLBACK_RETRY, label: `Retry on ${fallback}` },
            { value: STOP, label: "Don't retry", description: "The turn ends with the refusal." },
          ],
        },
      ],
    },
  };
}

/** Claude Code's answer for a person's answer: only their pick of "retry" retries. */
export function refusalFallbackChoice(answer: ElicitationAnswer | undefined): "retry_fallback" | "cancelled" {
  return answer?.action === "accept" && answer.content[REFUSAL_FALLBACK_FIELD] === REFUSAL_FALLBACK_RETRY
    ? REFUSAL_FALLBACK_RETRY
    : "cancelled";
}

/**
 * A notice for Claude Code's `model_refusal_fallback`: the turn was retried on the fallback
 * model, and for the session's own turns (`scope` `session`, or absent) the session stays on it.
 */
export function refusalFallbackNotice(m: {
  original_model: unknown;
  fallback_model: unknown;
  scope?: unknown;
}): acp.SessionUpdate {
  const original = claudeLabel(m.original_model, MAX_MODEL) ?? "Claude's model";
  const fallback = claudeLabel(m.fallback_model, MAX_MODEL) ?? "another model";
  const local = m.scope === "local";
  return {
    sessionUpdate: "notice",
    severity: "warning",
    title: `Claude retried on ${fallback}`,
    description: local
      ? `${original} declined part of the work; that part ran on ${fallback}. The session's model is unchanged.`
      : `${original} declined the turn; it was retried on ${fallback}, which the session now runs on.`,
    _meta: { orca: { modelFallback: { from: original, to: fallback, scope: local ? "local" : "session" } } },
  };
}
