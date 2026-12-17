/**
 * Answers through the coordinator (#1889, C2.5; incubating flag `coordinator`, ADR 0014): what the
 * action gate adds for `respond_to_approval` (`operator.answer`) and `revise_input`
 * (`operator.revise`), both `ask-always`.
 *
 * The coordinator only carries the person's own choice. When the agent asks to answer an input, the
 * gateway reads that input from this daemon's own record (`inputs.list`, as the thread's owner) and
 * either refuses the call or proposes it with the input as Attention shows it, stored under
 * `pending` beside the agent's exact arguments. The action's stored arguments are then what the
 * person reads and approves: the input (its prompt, options or form, its live identity or revision
 * boundary, and a fingerprint of all of that), the answer the agent suggested (`pending.suggested`,
 * marked as the coordinator's), and the link to the input's card in Attention. The approval binds
 * the whole by `argsDigest`; on approval the daemon makes the call as the approver, so the run
 * records the person's own `human.answered` (actor the approver, with `via`).
 *
 * Refused, at the proposal and again when the approved call is made:
 *
 * - an input of kind `permission`, with a link to its card in Attention (`orrery://gate/<inputId>`):
 *   the coordinator never answers a permission ask, and `inputs.answer` refuses it a third time for
 *   any call that carries a coordinator `via`;
 * - any "always" or remember-for-the-session answer: an `always` field anywhere in the arguments, or
 *   an option whose id or label reads as a remembered choice. Only one-time answers pass;
 * - an input that is no longer open (`INPUT_CLOSED`): answered, withdrawn, or, for a live question,
 *   its turn ended. A closed turn is never answered late;
 * - an input that changed under the action (`INPUT_CHANGED`): another step attempt, live
 *   invocation or revision token, other options, another question. A re-asked input is a new input
 *   and needs a new action; the fingerprint stored at the proposal must match the input read now;
 * - a live input owned by another daemon instance, or whose owner is unavailable
 *   (`INPUT_NOT_OWNED`): it is answered only on the daemon that holds its turn;
 * - an option the input does not offer, the option reserved for a revision, and an answer whose
 *   card would not fit an action's arguments (answered in the app instead).
 *
 * Every refusal fails closed: an input list that does not answer or does not parse refuses.
 */
import { COORDINATOR_ACTION_ARGS_MAX, type CoordinatorAction } from "@orrery/core";
import {
  elicitationOf,
  InputsListResultSchema,
  type OpenInputView,
  type OperatorToolDefinition,
} from "@orrery/protocol";

/** The key of an action's arguments that holds the daemon's snapshot of the input it answers. */
export const COORDINATOR_PENDING_KEY = "pending";

/** The link to an input's card in Attention, as the app's route table opens it. */
export function attentionLink(inputId: string): string {
  return `orrery://gate/${encodeURIComponent(inputId)}`;
}

/** Whether `tool` answers an input, so that its action carries the input it answers. */
export function answersInput(tool: Pick<OperatorToolDefinition, "operation">): boolean {
  return tool.operation === "answer" || tool.operation === "revise";
}

/** An action's arguments as the agent made the call: without the daemon's snapshot. */
export function agentArgs(args: Record<string, unknown>): Record<string, unknown> {
  if (!Object.hasOwn(args, COORDINATOR_PENDING_KEY)) return args;
  const { [COORDINATOR_PENDING_KEY]: _pending, ...rest } = args;
  return rest;
}

/** The arguments the agent's call named, from an action (for the journal check). */
export function actionAgentArgs(action: Pick<CoordinatorAction, "args">): Record<string, unknown> | undefined {
  return action.args === undefined ? undefined : agentArgs({ ...action.args });
}

/** Why an answer is refused: a stable code, a message for the agent, and the input's card when known. */
export interface AnswerRefusal {
  code: string;
  message: string;
  /** The input's card in Attention, for the person to answer there. */
  link?: string;
}

/**
 * The input as the card shows it, stored in the action's arguments under `pending`. Data the daemon
 * read from its own record, never the agent's words; the agent's suggestion is `suggested`.
 */
export interface PendingInputSnapshot {
  inputId: string;
  runId: string;
  runName: string;
  stepRunId: string;
  nodeId?: string;
  kind: OpenInputView["kind"];
  question: string;
  options: OpenInputView["options"];
  /** An agent's question: the form it asks (`context.elicitation`), and nothing else of the context. */
  form?: Record<string, unknown>;
  /** The live turn that holds the input open, exactly; absent for a durable gate. */
  live?: Record<string, unknown>;
  /** A revision-enabled gate's boundary: the destination, the capability and the revision token. */
  revision?: Record<string, unknown>;
  agent?: OpenInputView["agent"];
  artifactIds: string[];
  requestedAt: string;
  /** Where the person can answer it in the app instead. */
  attention: string;
  /** What the coordinator suggested. Approving the action is the person choosing it. */
  suggested: { by: "coordinator"; optionId?: string; optionLabel?: string; revisionActionId?: string };
  /** `sha256:` digest of the input's identity and content above, checked again when the call is made. */
  fingerprint: string;
}

type Digest = (value: unknown) => string;
type Json = (value: unknown) => string;

/** The identity and content that make an input the same input: what a changed or re-asked one differs in. */
function fingerprintOf(
  s: Pick<
    PendingInputSnapshot,
    "inputId" | "runId" | "stepRunId" | "kind" | "question" | "options" | "form" | "live" | "revision"
  >,
  digest: Digest,
): string {
  return digest({
    inputId: s.inputId,
    runId: s.runId,
    stepRunId: s.stepRunId,
    kind: s.kind,
    question: s.question,
    options: s.options,
    form: s.form ?? null,
    live: s.live ?? null,
    revision: s.revision ?? null,
  });
}

/** A remembered or standing choice, by its id or its label: "always", "for this session", "remember". */
const REMEMBERED = /(^|[^a-z])(always|remember(ed)?|for[\s_-]*(the[\s_-]*|this[\s_-]*)?session|forever)([^a-z]|$)/i;

/** Whether `value` carries an `always` key at any depth (bounded). */
function carriesAlways(value: unknown, depth = 0): boolean {
  if (depth > 8 || !value || typeof value !== "object") return false;
  if (Array.isArray(value)) return value.some((v) => carriesAlways(v, depth + 1));
  return Object.entries(value as Record<string, unknown>).some(
    ([key, v]) => /^always$/i.test(key) || carriesAlways(v, depth + 1),
  );
}

/** Refuses an "always" answer from the arguments as the agent gave them, before they are parsed. */
export function alwaysRefusal(rawArgs: unknown): AnswerRefusal | undefined {
  return carriesAlways(rawArgs)
    ? {
        code: "ALWAYS_REFUSED",
        message:
          'the coordinator never gives an "always" or remembered answer; only a one-time answer, and a standing rule is written in Orrery',
      }
    : undefined;
}

interface AnswerDecision {
  lifetime: "durable" | "live";
  runId?: string;
  stepRunId?: string;
  requestId?: string;
  live?: Record<string, unknown> & { runId: string; stepRunId: string; requestId: string; instanceId: string };
  optionId: string;
  note?: string;
}

interface ReviseCommand {
  target: { runId: string; stepRunId: string; requestId: string; destinationId: string; expectedRevision: string };
  payload: { kind: string };
  actionId: string;
}

/** The run, step and input an answer or a revision names, from the parsed arguments. */
function named(operation: string, parsed: object): { runId: string; stepRunId: string; requestId: string } | undefined {
  if (operation === "answer") {
    const d = (parsed as { decision?: AnswerDecision }).decision;
    const t = d?.lifetime === "live" ? d.live : d;
    return t && typeof t.runId === "string" && typeof t.stepRunId === "string" && typeof t.requestId === "string"
      ? { runId: t.runId, stepRunId: t.stepRunId, requestId: t.requestId }
      : undefined;
  }
  const c = (parsed as { command?: ReviseCommand }).command;
  return c?.target
    ? { runId: c.target.runId, stepRunId: c.target.stepRunId, requestId: c.target.requestId }
    : undefined;
}

export type InputLookup = (runId: string) => Promise<unknown>;

/**
 * Reads the input an answer or revision names from this daemon's own record and checks it may be
 * answered through the coordinator now. Returns the snapshot to store, or why not. Never throws.
 */
export async function checkAnswer(options: {
  operation: string;
  parsed: object;
  /** `inputs.list` for one run, as the thread's owner (or the approver, at the call). */
  lookup: InputLookup;
  /** This daemon's instance id: a live input is answerable only on the daemon that holds its turn. */
  instanceId: string;
  digest: Digest;
  json: Json;
}): Promise<{ snapshot: PendingInputSnapshot } | { refusal: AnswerRefusal }> {
  const { operation, parsed, digest, json } = options;
  const target = named(operation, parsed);
  if (!target) return { refusal: { code: "PROTOCOL_MESSAGE", message: "the answer names no input" } };
  const link = attentionLink(target.requestId);
  const refuse = (code: string, message: string, withLink = true) => ({
    refusal: { code, message, ...(withLink ? { link } : {}) },
  });
  let inputs: OpenInputView[];
  try {
    const listed = InputsListResultSchema.safeParse(await options.lookup(target.runId));
    // Fails closed: a list that does not answer is not a list without a permission ask in it.
    if (!listed.success) return refuse("INPUT_UNREADABLE", "Orrery could not read the input; answer it in Orrery");
    inputs = listed.data.inputs;
  } catch {
    return refuse("INPUT_UNREADABLE", "Orrery could not read the input; answer it in Orrery");
  }
  const input = inputs.find((i) => i.id === target.requestId && i.runId === target.runId);
  if (input?.kind === "permission" || inputs.some((i) => i.id === target.requestId && i.kind === "permission"))
    return refuse(
      "AUTH_FORBIDDEN",
      `the coordinator never answers a permission ask; the person answers it in Orrery, at ${link}`,
    );
  if (!input)
    return refuse(
      "INPUT_CLOSED",
      "the input is no longer open (answered, withdrawn, or its turn ended); nothing was answered",
    );
  if (input.stepRunId !== target.stepRunId)
    return refuse("INPUT_CHANGED", "the input was asked again by another step attempt; nothing was answered");

  const form = elicitationOf(input.context);
  const live = input.live ? { ...input.live.target } : undefined;
  let suggested: PendingInputSnapshot["suggested"];
  if (operation === "answer") {
    const decision = (parsed as { decision: AnswerDecision }).decision;
    if (decision.lifetime === "live") {
      if (!input.live) return refuse("INPUT_CHANGED", "the input is a parked gate, not a live question");
      if (json(input.live.target) !== json(decision.live))
        return refuse("INPUT_CHANGED", "the question was asked again in another turn; nothing was answered");
      if (input.live.target.instanceId !== options.instanceId || input.live.state === "owner-unavailable")
        return refuse(
          "INPUT_NOT_OWNED",
          "the question's turn is held by another daemon; it is answered only on the daemon that owns it",
        );
      if (input.live.state !== "pending")
        return refuse("INPUT_CLOSED", "the question's turn has closed; nothing was answered, and it never is late");
    } else if (input.live) {
      return refuse("INPUT_CHANGED", "the input is held by a live turn; it is answered live or not at all");
    }
    const reserved = input.revision?.capability.actionId ?? input.revisionActionId;
    if (reserved !== undefined && decision.optionId === reserved)
      return refuse("REVISION_REQUIRED", "that option asks for changes; it is chosen with revise_input");
    if (form) {
      // An agent's question: the answer is the form's JSON, checked against the form by the daemon.
      let action: unknown;
      try {
        action = (JSON.parse(decision.optionId) as { action?: unknown }).action;
      } catch {
        action = undefined;
      }
      if (action !== "accept" && action !== "decline")
        return refuse(
          "NOT_AN_OPTION",
          'an agent question is answered with {"action":"accept",...} or {"action":"decline"}',
        );
      suggested = { by: "coordinator", optionId: decision.optionId };
    } else {
      const option = input.options.find((o) => o.id === decision.optionId);
      if (input.options.length > 0 && !option)
        return refuse("NOT_AN_OPTION", "the input does not offer that option; nothing was answered");
      if (REMEMBERED.test(decision.optionId) || (option && REMEMBERED.test(option.label)))
        return refuse(
          "ALWAYS_REFUSED",
          'the coordinator never gives an "always" or remembered answer; the person chooses it in Orrery',
        );
      suggested = {
        by: "coordinator",
        optionId: decision.optionId,
        ...(option && option.label !== option.id ? { optionLabel: option.label } : {}),
      };
    }
  } else {
    const command = (parsed as { command: ReviseCommand }).command;
    if (input.live || !input.revision)
      return refuse("INPUT_CHANGED", "the input takes no revision; nothing was submitted");
    if (json(input.revision.target) !== json(command.target))
      return refuse(
        "INPUT_CHANGED",
        "the input's revision moved since the call was made; read it again and propose anew",
      );
    if (input.revision.capability.actionId !== command.actionId)
      return refuse("INPUT_CHANGED", "the input's revision action is another option; nothing was submitted");
    if (input.revision.capability.payload.kind !== command.payload.kind)
      return refuse("PROTOCOL_MESSAGE", `the revision takes ${input.revision.capability.payload.kind}`);
    suggested = { by: "coordinator", revisionActionId: command.actionId };
  }

  const base = {
    inputId: input.id,
    runId: input.runId,
    stepRunId: input.stepRunId,
    kind: input.kind,
    question: input.question,
    options: input.options,
    ...(form ? { form: form as unknown as Record<string, unknown> } : {}),
    ...(live ? { live } : {}),
    ...(input.revision ? { revision: structuredClone(input.revision) as unknown as Record<string, unknown> } : {}),
  };
  const snapshot: PendingInputSnapshot = {
    ...base,
    runName: input.runName,
    ...(input.nodeId !== undefined ? { nodeId: input.nodeId } : {}),
    ...(input.agent ? { agent: input.agent } : {}),
    artifactIds: input.artifacts.map((a) => a.id),
    requestedAt: input.requestedAt,
    attention: link,
    suggested,
    fingerprint: fingerprintOf(base, digest),
  };
  return { snapshot };
}

/**
 * The arguments an answer's action stores: the agent's call and the input's snapshot. Refused when
 * they would not fit an action's arguments; such an input is answered in the app.
 */
export function withSnapshot(
  args: Record<string, unknown>,
  snapshot: PendingInputSnapshot,
): { args: Record<string, unknown> } | { refusal: AnswerRefusal } {
  const stored = { ...args, [COORDINATOR_PENDING_KEY]: snapshot };
  if (new TextEncoder().encode(JSON.stringify(stored)).length > COORDINATOR_ACTION_ARGS_MAX)
    return {
      refusal: {
        code: "ANSWER_IN_APP",
        message: `the input is too large to show on an approval card; the person answers it in Orrery, at ${snapshot.attention}`,
        link: snapshot.attention,
      },
    };
  return { args: stored };
}

/**
 * At the call: the input read now must be the input the person approved. `stored` is the snapshot
 * in the approved arguments; it must be whole (its fingerprint matches its own fields) and match the
 * fingerprint of the input as read now.
 */
export function sameInput(stored: unknown, now: PendingInputSnapshot, digest: Digest): AnswerRefusal | undefined {
  const s = stored as Partial<PendingInputSnapshot> | undefined;
  const changed: AnswerRefusal = {
    code: "INPUT_CHANGED",
    message: "the input changed since it was approved; nothing was answered",
    link: now.attention,
  };
  if (!s || typeof s !== "object" || typeof s.fingerprint !== "string") return changed;
  const own = fingerprintOf(s as PendingInputSnapshot, digest);
  if (own !== s.fingerprint || s.fingerprint !== now.fingerprint) return changed;
  return undefined;
}
