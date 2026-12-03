/**
 * A refused turn on the Claude Agent SDK route (#1135). When safeguards flag a message, Claude
 * Code by default re-runs it on another model unasked (`switchModelsOnFlag`). ORCA turns that
 * off in the settings layer it passes, so Claude Code instead offers the switch as a dialog
 * (`request_user_dialog`, kind `refusal_fallback_prompt`) when the session declares it, and ends
 * the turn with the refusal when it does not.
 *
 * The project owner chose (2026-12-03) to put that offer to a person. The session declares the
 * dialog only with somebody to ask, and shows only an offer from the session's own model to
 * another model it offers; anything else ends with the refusal, nobody asked. The offer becomes a
 * one-question form, and only a person's pick of "retry" retries. The retry Claude Code then
 * reports must be the one the person picked (`session.ts`), or the session is stopped. The pick
 * is not a permission: the fallback model's own refusals still end the turn, and its tool calls
 * go through ORCA's rules, the judge and the tool hook as before.
 *
 * ORCA declares only this dialog kind; another kind Claude Code sends anyway is cancelled
 * without asking anybody.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { ELICITATION_LIMITS, type ElicitationAnswer, type ElicitationForm } from "@orca/core";
import { claudeLabel } from "./config-options.js";

/** The settings ORCA passes so a flagged message is never re-run on another model unasked. */
export const CLAUDE_REFUSAL_SETTINGS = { switchModelsOnFlag: false } as const;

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
