/**
 * A refused turn on the Claude Agent SDK route (#1135). When safeguards flag a message, Claude
 * Code by default re-runs it on another model unasked (`switchModelsOnFlag`). Orrery turns that
 * off in the settings layer it passes, so Claude Code instead offers the switch as a dialog
 * (`request_user_dialog`, kind `refusal_fallback_prompt`) when the session declares it, and ends
 * the turn with the refusal when it does not.
 *
 * The project owner chose (2026-12-03) to put that offer to a person, behind a per-agent
 * setting that is off by default (`claudeCode.modelFallbackOffer`). With it off and nobody yet
 * asked, the first eligible offer asks a person whether to turn retry offers on, once; a yes
 * turns it on and shows that offer, a no keeps it off. The session declares the dialog only with
 * somebody to ask and the setting not off, and shows only an offer from the session's own model
 * to another model it offers; anything else ends with the refusal, nobody asked. The offer
 * becomes a one-question form, and only a person's pick of "retry" retries. The retry Claude Code then
 * reports must be the one the person picked (`session.ts`), or the session is stopped. The pick
 * is not a permission: the fallback model's own refusals still end the turn, and its tool calls
 * go through Orrery's rules, the judge and the tool hook as before.
 *
 * Orrery declares only this dialog kind; another kind Claude Code sends anyway is cancelled
 * without asking anybody.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { ELICITATION_LIMITS, type ElicitationAnswer, type ElicitationForm } from "@orrery/core";
import { claudeLabel } from "./config-options.js";

/** The settings Orrery passes so a flagged message is never re-run on another model unasked. */
export const CLAUDE_REFUSAL_SETTINGS = { switchModelsOnFlag: false } as const;

/** The one dialog kind Orrery renders on the Claude Agent SDK route. */
export const CLAUDE_REFUSAL_FALLBACK_DIALOG = "refusal_fallback_prompt";

/** The form's one field, and the pick that retries. */
export const REFUSAL_FALLBACK_FIELD = "choice";
export const REFUSAL_FALLBACK_RETRY = "retry_fallback";
const STOP = "stop";

const MAX_MODEL = 200;

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/**
 * The form a person answers for Claude Code's offer, or why Orrery does not show it (then
 * nobody is asked, and the turn ends with the refusal).
 */
export function refusalFallbackForm(
  payload: unknown,
): { form: ElicitationForm; fallback: string } | { refused: string } {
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
    fallback,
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

/**
 * Whether retry offers are shown for an agent (#1135), as its setting says now:
 * - `on`: each eligible offer is put to a person.
 * - `off`: none is; the turn ends with the refusal, nobody asked.
 * - `ask-first`: the setting is at its default and nobody has been asked about it yet. The first
 *   eligible offer first asks a person whether to turn retry offers on; their answer is
 *   remembered, and only a yes shows that offer.
 */
export type ClaudeSdkFallbackOfferState = "on" | "off" | "ask-first";

/** The agent's retry-offer setting (#1135), read live and written only with a person's answer. */
export interface ClaudeSdkFallbackOfferSetting {
  state(): Promise<ClaudeSdkFallbackOfferState>;
  /** A person answered the first-occurrence question: turn retry offers on (`true`) or keep them off. */
  answered(enabled: boolean): Promise<void>;
}

/** The first-occurrence question's one field, and the pick that turns retry offers on. */
export const FALLBACK_OFFER_OPT_IN_FIELD = "choice";
export const FALLBACK_OFFER_TURN_ON = "turn_on";
const KEEP_OFF = "keep_off";

/**
 * The question put to a person the first time an eligible retry offer arrives while the setting
 * is at its default (off): what retry offers are, and whether to turn them on for this agent.
 */
export function refusalFallbackOptInForm(agentId: string, fallback: string): ElicitationForm {
  const agent = claudeLabel(agentId, MAX_MODEL) ?? "this agent";
  return {
    message: [
      `Claude's safeguards flagged this turn, and Claude Code can offer to retry flagged turns on another model (here ${fallback}).`,
      `Retry offers are off for ${agent}, so a flagged turn ends with the refusal. With them on, you are asked each time before a flagged turn is retried on another model, and nothing is retried without your yes.`,
      "Turn retry offers on? You are asked this once; the agent's claudeCode.modelFallbackOffer setting changes it later.",
    ]
      .join("\n\n")
      .slice(0, ELICITATION_LIMITS.message),
    fields: [
      {
        key: FALLBACK_OFFER_OPT_IN_FIELD,
        kind: "choice",
        required: true,
        options: [
          {
            value: FALLBACK_OFFER_TURN_ON,
            label: "Turn retry offers on",
            description: "You are then asked about this turn.",
          },
          { value: KEEP_OFF, label: "Keep them off", description: "This turn ends with the refusal." },
        ],
      },
    ],
  };
}

/**
 * A person's answer to the first-occurrence question: `on` or `off` to remember, or undefined
 * when nobody answered (nothing is remembered, and the question can come again).
 */
export function refusalFallbackOptInChoice(answer: ElicitationAnswer | undefined): "on" | "off" | undefined {
  if (!answer) return undefined;
  return answer.action === "accept" && answer.content[FALLBACK_OFFER_OPT_IN_FIELD] === FALLBACK_OFFER_TURN_ON
    ? "on"
    : "off";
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
    _meta: { orrery: { modelFallback: { from: original, to: fallback, scope: local ? "local" : "session" } } },
  };
}
