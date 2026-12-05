/**
 * Codex's questions and MCP servers' forms on the app-server route (#1170), put to a person as
 * an agent's form is on the ACP route (#1133, #1169) and on the Claude Agent SDK route (#1135):
 * Orrery's checked subset of what was asked (`elicitationForm`), in the live turn only, answered
 * only by a person. Orrery's permission policy, its rules and the judge never answer one.
 *
 * - **Codex's questions** (`item/tool/requestUserInput`, Codex's `request_user_input` tool): one
 *   form for all of a call's questions. A question with options is a choice, with a free-text
 *   box beside it when Codex offers "other"; a question without options is a text box. Nothing
 *   is required, so a person can skip a question. The answer goes back in Codex's own shape, as
 *   Codex's terminal UI writes it: the picked option's label, and typed text as an extra
 *   `user_note: <text>` answer. A question that asks for a secret is never shown (the answer
 *   would be written to the run's log): the whole call is answered with nothing. A decline, no
 *   answer, a turn that ended or a non-blocking question whose time ran out answers nothing
 *   (`answers: {}`), which Codex tells the model as the person not answering.
 * - **An MCP server's own form** (`mcpServer/elicitation/request`, mode `form`, not Codex's MCP
 *   tool-call ask): from a server Orrery configured for the session only, shown as Orrery's checked
 *   subset of the server's schema, prefixed with the server's name. Anything else (a URL, an
 *   OpenAI form, a form Orrery cannot show whole) is declined and nobody is asked.
 */
import { elicitationForm, type ElicitationAnswer, type ElicitationForm } from "@orrery/core";
import type { ToolRequestUserInputResponse } from "./codex-protocol/0.171.0/v2/ToolRequestUserInputResponse.js";
import { CODEX_MCP_TOOL_CALL_ASK } from "./codex-app-server-asks.js";

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The method Codex asks its questions with. */
export const CODEX_QUESTION_METHOD = "item/tool/requestUserInput";

/**
 * The session flag that offers Codex's `request_user_input` tool outside Plan mode, set only
 * where somebody can be asked. Without it, Codex 0.171.0 offers the tool in Plan mode only.
 */
export const CODEX_QUESTION_FLAGS: readonly string[] = ["-c", "features.default_mode_request_user_input=true"];

/**
 * How long a non-blocking question waits for its answer when Codex names no time: Codex's own
 * terminal UI answers one with nothing after a minute's grace and a minute's countdown.
 */
export const CODEX_QUESTION_DEFAULT_WAIT_MS = 120_000;

/** One of Codex's questions, as Orrery read it. */
export interface CodexQuestion {
  id: string;
  header: string;
  question: string;
  isOther: boolean;
  isSecret: boolean;
  options: { label: string; description: string }[] | null;
}

/** What a question call is about, for matching it to the live turn. */
export interface CodexQuestionCall {
  threadId: string;
  turnId: string;
  itemId: string;
  questions: CodexQuestion[];
  /** How long Orrery waits for a person before it answers nothing; undefined waits for the turn. */
  waitMs: number | undefined;
}

/** What is wrong with a `item/tool/requestUserInput` payload, or the call it is. */
export function codexQuestionCall(params: unknown): CodexQuestionCall | { problem: string } {
  if (!isObject(params)) return { problem: "params that are not an object" };
  const { threadId, turnId, itemId, questions, isBlocking, autoResolutionMs } = params;
  if (typeof threadId !== "string" || typeof turnId !== "string" || typeof itemId !== "string")
    return { problem: "a question without its thread, turn and item" };
  if (typeof isBlocking !== "boolean") return { problem: "a question without isBlocking" };
  if (
    autoResolutionMs !== null &&
    autoResolutionMs !== undefined &&
    !(typeof autoResolutionMs === "number" && Number.isSafeInteger(autoResolutionMs) && autoResolutionMs >= 0)
  )
    return { problem: "a question with an autoResolutionMs that is not a duration" };
  if (!Array.isArray(questions)) return { problem: "a question call without its questions" };
  const read: CodexQuestion[] = [];
  for (const q of questions as unknown[]) {
    if (
      !isObject(q) ||
      typeof q.id !== "string" ||
      typeof q.header !== "string" ||
      typeof q.question !== "string" ||
      typeof q.isOther !== "boolean" ||
      typeof q.isSecret !== "boolean"
    )
      return { problem: "a question Orrery cannot read" };
    let options: CodexQuestion["options"] = null;
    if (q.options !== null && q.options !== undefined) {
      if (!Array.isArray(q.options)) return { problem: "a question whose options are not a list" };
      options = [];
      for (const o of q.options as unknown[]) {
        if (!isObject(o) || typeof o.label !== "string" || typeof o.description !== "string")
          return { problem: "a question option Orrery cannot read" };
        options.push({ label: o.label, description: o.description });
      }
    }
    read.push({ id: q.id, header: q.header, question: q.question, isOther: q.isOther, isSecret: q.isSecret, options });
  }
  return {
    threadId,
    turnId,
    itemId,
    questions: read,
    // `autoResolutionMs` is deprecated in favour of `isBlocking`: a blocking question waits for
    // its answer however long it takes; a non-blocking one for Codex's time, or Codex's default.
    waitMs: isBlocking
      ? undefined
      : typeof autoResolutionMs === "number"
        ? autoResolutionMs
        : CODEX_QUESTION_DEFAULT_WAIT_MS,
  };
}

const pick = (i: number) => `question_${i}`;
const note = (i: number) => `question_${i}_note`;
const hasOptions = (q: CodexQuestion) => q.options !== null && q.options.length > 0;

/**
 * The form a person answers for one question call, or why Orrery declines to show it. Fields are
 * keyed by the question's place, not Codex's id, so no id can collide with another's field.
 */
export function codexQuestionForm(
  questions: readonly CodexQuestion[],
): { form: ElicitationForm } | { refused: string } {
  if (questions.length === 0) return { refused: "a question call with no questions" };
  // The answer is keyed by Codex's id: two questions with one id could not both be answered.
  if (new Set(questions.map((q) => q.id)).size !== questions.length) return { refused: "two questions with one id" };
  if (questions.some((q) => q.isSecret))
    return { refused: "a question that asks for a secret, which Orrery does not collect through a question" };
  const single = questions.length === 1;
  const properties: Record<string, unknown> = {};
  questions.forEach((q, i) => {
    const about = {
      ...(q.header ? { title: q.header } : {}),
      // One question is the form's message; several each carry their own text.
      ...(single ? {} : { description: q.question }),
    };
    if (hasOptions(q)) {
      properties[pick(i)] = {
        type: "string",
        ...about,
        oneOf: q.options!.map((o) => ({
          const: o.label,
          title: o.label,
          ...(o.description ? { description: o.description } : {}),
        })),
      };
      if (q.isOther)
        properties[note(i)] = {
          type: "string",
          title: "Other",
          description: "Type your own answer, or add a note to the option you chose above (optional).",
        };
    } else {
      properties[note(i)] = { type: "string", ...(Object.keys(about).length ? about : { title: "Answer" }) };
    }
  });
  return elicitationForm(single ? questions[0]!.question : "Codex asks the following questions.", {
    type: "object",
    properties,
  });
}

/**
 * Codex's response for a person's answer: the picked label and any typed text as
 * `user_note: <text>`, per question. No answer, or a decline, answers nothing. Built from Orrery's
 * own form only, so nothing the call carried is echoed back as an answer.
 */
export function codexQuestionResponse(
  questions: readonly CodexQuestion[],
  answer: ElicitationAnswer | undefined,
): ToolRequestUserInputResponse {
  if (!answer || answer.action !== "accept") return { answers: {} };
  const entries: [string, { answers: string[] }][] = [];
  questions.forEach((q, i) => {
    const out: string[] = [];
    const picked = answer.content[pick(i)];
    if (hasOptions(q) && typeof picked === "string" && q.options!.some((o) => o.label === picked)) out.push(picked);
    const typed = answer.content[note(i)];
    const text = typeof typed === "string" ? typed.trim() : "";
    if (text) out.push(`user_note: ${text}`);
    if (out.length) entries.push([q.id, { answers: out }]);
  });
  // Built as entries: a question's id is only ever an own key (`__proto__` included).
  return { answers: Object.fromEntries(entries) };
}

/** Whether an `mcpServer/elicitation/request` is Codex's MCP tool-call ask (#1163), decided by Orrery's policy. */
export const isCodexMcpToolCallAsk = (params: unknown): boolean =>
  isObject(params) && isObject(params._meta) && params._meta.codex_approval_kind === CODEX_MCP_TOOL_CALL_ASK;

/** An MCP server's own form, as Orrery read it. */
export interface CodexMcpFormCall {
  threadId: string;
  turnId: string;
  serverName: string;
  form: ElicitationForm;
}

/**
 * An MCP server's own form from `mcpServer/elicitation/request`, or why Orrery declines it without
 * asking anybody: a server Orrery did not configure, no turn, a URL or any mode other than `form`,
 * or a form Orrery cannot show whole.
 */
export function codexMcpForm(
  params: unknown,
  mcpServers: ReadonlySet<string>,
): CodexMcpFormCall | { threadId: string | undefined; turnId: string | undefined; refused: string } {
  if (!isObject(params)) return { threadId: undefined, turnId: undefined, refused: "params that are not an object" };
  const threadId = typeof params.threadId === "string" ? params.threadId : undefined;
  const turnId = typeof params.turnId === "string" ? params.turnId : undefined;
  const refused = (why: string) => ({ threadId, turnId, refused: why });
  if (!threadId || typeof params.serverName !== "string") return refused("an MCP form without its thread and server");
  // Codex correlates an elicitation with a turn only when it can: one it could not is no turn's.
  if (!turnId) return refused("an MCP form outside a turn");
  if (!mcpServers.has(params.serverName)) return refused("an MCP form from a server Orrery did not configure");
  // A URL would send a person to a page a server names; an OpenAI form is not MCP's schema.
  if (params.mode !== "form") return refused("an MCP elicitation that is not a form");
  const message = typeof params.message === "string" ? params.message : "";
  // Whose form it is, in Orrery's words, ahead of what the server wrote; checked as shown, so a
  // message that no longer fits whole with it is declined rather than cut.
  const checked = elicitationForm(`${params.serverName} asks: ${message}`, params.requestedSchema);
  if ("refused" in checked) return refused(checked.refused);
  return { threadId, turnId, serverName: params.serverName, form: checked.form };
}

/** Codex's response to an MCP server's form: the person's checked answer, or a decline or cancel. */
export function codexMcpFormResponse(answer: ElicitationAnswer | undefined | "decline"): {
  action: "accept" | "decline" | "cancel";
  content: Record<string, unknown> | null;
  _meta: null;
} {
  if (answer === "decline") return { action: "decline", content: null, _meta: null };
  if (!answer) return { action: "cancel", content: null, _meta: null };
  return answer.action === "accept"
    ? { action: "accept", content: answer.content, _meta: null }
    : { action: "decline", content: null, _meta: null };
}
