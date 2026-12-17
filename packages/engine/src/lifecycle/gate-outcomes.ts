/**
 * Gates (#1940, experimental flag `hooks`; docs/hooks.md): what the `run.admit` and `prompt.pre`
 * decision points make of a gate's verdict. Kept apart from `gates.ts`, which asks the gates; this
 * file only turns a verdict into what a decision point records or sends.
 *
 * - **A refusal or a block** names the gate that decided it and, when that gate failed, the fixed
 *   failure code (never what it threw). Its reason is kept only for a gate that opted in, and then
 *   only redacted by the run's redaction and cut to `HOOK_LIMITS.reasonChars`, in `details.reason`,
 *   never in the message (`retainedGateReason`).
 * - **Added context** (`prompt.pre` only) is appended, never a rewrite: one block per gate that
 *   answered one, labelled `<orrery-hook id="...">` with the gate's id, redacted by the run's
 *   redaction, and at most `HOOK_LIMITS.contextBytes` of UTF-8 over every block of one prompt
 *   (labels aside). Text in it that spells the label is defused, so a gate cannot close its own
 *   block and write what looks like Orrery's prompt or another gate's block. Context a block did
 *   not have room for is cut at a character boundary, and a block with no room left is dropped.
 */
import { HOOK_LIMITS, type HookGateEvent } from "@orrery/core";
import { retainedGateReason, type GateAnswerRecord, type GateVerdict } from "./gates.js";

/** How a decision point redacts: the run's `redactSecrets`, or a launch's equivalent before the run exists. */
export type GateRedaction = (text: string) => string;

/** What a decision point records when a gate refused or blocked. Fixed text and ids, and an opted-in reason. */
export interface GateRefusal {
  readonly message: string;
  readonly details: {
    readonly gate: string;
    readonly failed: boolean;
    readonly failure?: string;
    readonly reason?: string;
  };
}

/** The most labelled blocks one prompt takes: the `agent.turn.started` record's bound. */
export const PROMPT_HOOK_BLOCKS = 16;

/**
 * The refusal of `event`'s decision point once its verdict is the strongest decision. `what` is the
 * decision in the message's words: `refused the run`, `blocked the prompt`.
 */
export function gateRefusal<E extends HookGateEvent>(
  event: E,
  verdict: Pick<GateVerdict<E, never>, "decidedBy">,
  redact: GateRedaction,
  words: { readonly decided: string; readonly countsAs: string },
): GateRefusal {
  const by = verdict.decidedBy;
  const gate = redact(by?.gateId ?? "(unknown)");
  const reason = by?.reason === undefined ? undefined : retainedGateReason(by.reason, redact);
  return {
    message: by?.failure
      ? `${event} gate ${gate} failed (${by.failure}), which counts as ${words.countsAs}`
      : `${event} gate ${gate} ${words.decided}`,
    details: {
      gate,
      failed: by?.failed ?? false,
      ...(by?.failure === undefined ? {} : { failure: by.failure }),
      ...(reason === undefined ? {} : { reason }),
    },
  };
}

/** One labelled block appended to a prompt: the gate's id and the block's size, label included. */
export interface PromptHookBlock {
  readonly gate: string;
  readonly bytes: number;
}

export interface PromptHookContext {
  /** The prompt as it is sent: the original, then each block. The original is never changed. */
  readonly prompt: string;
  /** The blocks appended, in order; empty when no gate added context. */
  readonly blocks: readonly PromptHookBlock[];
}

const utf8 = new TextEncoder();

/** `text` cut to at most `bytes` of UTF-8, at a character boundary. */
export function cutUtf8(text: string, bytes: number): string {
  if (utf8.encode(text).length <= bytes) return text;
  let out = "";
  let used = 0;
  for (const char of text) {
    const size = utf8.encode(char).length;
    if (used + size > bytes) break;
    out += char;
    used += size;
  }
  return out;
}

/** A gate id as a label carries it: only characters that cannot end the attribute. */
function labelId(id: string): string {
  return id.replace(/[^A-Za-z0-9._:/-]/g, "_").slice(0, HOOK_LIMITS.idChars);
}

/** Context with every spelling of the label defused, so it cannot open or close a block. */
function defused(text: string): string {
  return text.replace(/<(\/?)(\s*)(orrery-hook)/gi, "&lt;$1$2$3");
}

/**
 * `prompt` with the context `answers` added, as labelled blocks: redacted, defused and bounded.
 * The answers are a `prompt.pre` verdict's, in the order the gates were asked.
 */
export function appendPromptHookContext(
  prompt: string,
  answers: readonly GateAnswerRecord<"prompt.pre">[],
  redact: GateRedaction,
): PromptHookContext {
  const blocks: PromptHookBlock[] = [];
  const parts: string[] = [];
  let budget: number = HOOK_LIMITS.contextBytes;
  for (const { gateId, answer } of answers) {
    if (blocks.length >= PROMPT_HOOK_BLOCKS || budget <= 0) break;
    const raw = answer.context;
    if (raw === undefined || raw.trim() === "") continue;
    const text = cutUtf8(defused(redact(raw)), budget);
    if (text.trim() === "") continue;
    budget -= utf8.encode(text).length;
    const gate = labelId(redact(gateId));
    const block = `<orrery-hook id="${gate}">\n${text}\n</orrery-hook>`;
    parts.push(block);
    blocks.push({ gate, bytes: utf8.encode(block).length });
  }
  return parts.length ? { prompt: `${prompt}\n\n${parts.join("\n\n")}`, blocks } : { prompt, blocks };
}
