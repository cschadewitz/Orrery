/**
 * The coordinator's approval cards, as plain arithmetic (#1886; incubating flag `coordinator`,
 * protocol 2.85's action gate, #1885): what the daemon offers, what a card says, which run input an
 * action mirrors, and what the main process is told to notify.
 *
 * **A card is drawn from the structured arguments, never from the model's prose.** The daemon's
 * `coordinator.actions.list` returns each action's exact `args`, the ones its `argsDigest` hashes
 * and an approval binds. `argRows` turns them into rows, each string exactly as written, so the
 * message an agent would receive, a run id or a note is the text the person reads. The agent's
 * explanation is a separate thing (`explanationOf`), drawn beside the card and labelled as the
 * coordinator's words.
 *
 * Nothing here reads the bridge or React: `use-coordinator-actions.ts` holds the data and its
 * fences, `action-card.tsx` draws one card.
 */
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_MANDATE_RUN_TOOLS,
  COORDINATOR_MANDATE_WORKFLOW_TOOLS,
  CoordinatorMandateRequestSchema,
  COORDINATOR_REVIEWED_KEY,
  COORDINATOR_PROPOSED_VIEW_KEY,
  CoordinatorProposedViewSchema,
  CoordinatorReviewedPublishSchema,
  RUN_ONE_OFF_WORKFLOW_TOOL,
  readOneOffCard,
  type CoordinatorProposedView,
  type CoordinatorReviewedPublish,
  type CoordinatorActionDetailView,
  type CoordinatorActionView,
  type CoordinatorThreadView,
  type OneOffCardReading,
} from "@orrery/protocol";
import type { AlertItem, CoordinatorActionsBinding } from "../../../src/bridge.js";

/**
 * A pending action as a card holds it: the daemon's detail and the connection it was read on
 * (target epoch, grant, daemon identity), which Approve and Deny send back. The main process
 * refuses a decision whose binding is not the connection of the moment, before it picks a daemon.
 */
export type BoundCoordinatorAction = CoordinatorActionDetailView & { binding: CoordinatorActionsBinding };

/**
 * Exactly the same connection: every field present on one is present and equal on the other. The
 * renderer accepts a list only when the binding it was read under is the one its view expected.
 */
export const sameActionsBinding = (a: CoordinatorActionsBinding, b: CoordinatorActionsBinding): boolean =>
  a.epoch === b.epoch && a.grant === b.grant && a.workspaceId === b.workspaceId && a.instanceId === b.instanceId;

/** The binding a view is drawn for, or none while it has no grant to bind to. */
export function expectedActionsBinding(
  epoch: number,
  grant: number | undefined,
  identity: { workspaceId: string; instanceId: string } | undefined,
): CoordinatorActionsBinding | undefined {
  if (grant === undefined) return undefined;
  return {
    epoch,
    grant,
    ...(identity ? { workspaceId: identity.workspaceId, instanceId: identity.instanceId } : {}),
  };
}

/** What the focused daemon answers of the action gate, from `hello.methods`. */
export interface CoordinatorActionsSupport {
  /** It lists the caller's actions with their arguments: cards can be drawn. */
  read: boolean;
  /** It takes a decision. */
  decide: boolean;
}

export function coordinatorActionsSupport(methods: readonly string[]): CoordinatorActionsSupport {
  return {
    read: methods.includes(COORDINATOR_ACTIONS_LIST_METHOD),
    decide: methods.includes(COORDINATOR_ACTIONS_DECIDE_METHOD),
  };
}

/**
 * What each gated tool asks for, in the app's words: the card's question. Keyed by the shared
 * operator registry's tool name; a tool this build does not know is named as itself.
 */
const TOOL_WORDS: Readonly<Record<string, string>> = {
  submit_request: "Submit a request",
  start_workflow: "Start a workflow",
  reconcile_admission: "Reconcile an admission",
  cancel_run: "Cancel a run",
  respond_to_approval: "Answer a waiting input",
  continue_run: "Continue a run",
  reconcile_continuation: "Reconcile a continuation",
  revise_input: "Revise a waiting input",
  // #1894: a bounded standing approval, never itself covered by one.
  request_mandate: "Grant a mandate for a series of actions",
  publish_workflow_draft: "Publish a workflow",
  // #1974: the first proposal of a view in a thread. A draft the person keeps or not, on Views.
  propose_ui_view: "Let the coordinator propose a view",
  // #2445: a graph for one task, approved and started once.
  [RUN_ONE_OFF_WORKFLOW_TOOL]: "Run a one-off workflow",
};

/** The tool whose card draws the reviewed diff it would publish (#1892). */
const PUBLISH_TOOL = "publish_workflow_draft";

/**
 * The key of a first-use action's arguments (#1899): the daemon stores the linked daemon's store under
 * it, beside the call the coordinator asked to make there. Approving it lets the thread use that
 * daemon; the call itself is made later, when the coordinator asks again.
 */
const FIRST_USE_KEY = "firstUse";

/** Whether the action asks to let the thread use a linked daemon for the first time (#1899). */
export function isFirstUseAction(action: Pick<CoordinatorActionView, "daemon"> & { args?: unknown }): boolean {
  const args = action.args;
  return (
    action.daemon !== undefined &&
    args !== null &&
    typeof args === "object" &&
    !Array.isArray(args) &&
    Object.hasOwn(args, FIRST_USE_KEY)
  );
}

/** Whether a first use asks again because the daemon is not as the thread last approved it (#2255). */
function asksAgain(args: unknown): boolean {
  const first = (args as Record<string, unknown>)[FIRST_USE_KEY];
  return first !== null && typeof first === "object" && Object.hasOwn(first, "replaces");
}

/** The card's question: what the action would do, in the app's words. */
export function actionQuestion(action: Pick<CoordinatorActionView, "tool" | "daemon"> & { args?: unknown }): string {
  if (isFirstUseAction(action))
    return asksAgain(action.args)
      ? "Let the coordinator use a linked daemon again: it restarted or changed"
      : "Let the coordinator use a linked daemon in this thread";
  return TOOL_WORDS[action.tool] ?? `Call ${action.tool}`;
}

/**
 * The card's eyebrow (#1894): a mandate request says so, because approving it lets later calls in
 * its scope go ahead without a card.
 */
export function actionKindLabel(action: Pick<CoordinatorActionView, "kind">): string {
  return action.kind === "mandate" ? "Coordinator mandate" : "Coordinator action";
}

/** The app's words for each tool a mandate can cover (#1894): what a mandate card lists. */
const MANDATE_TOOL_WORDS: Readonly<Record<string, string>> = {
  start_workflow: "Start a workflow",
  submit_request: "Submit a request",
  cancel_run: "Cancel a run",
  resume_run: "Resume a run",
  message_agent: "Message a run's agent",
  set_session_control: "Change a run session's control",
};

/**
 * A mandate request's whole scope and limits as its card draws them (#1894): every tool, every
 * workflow id, every run id, the most actions and how long it lasts. Strings are the arguments'
 * own, exactly as written: the very values the card's digest binds.
 */
export interface MandateScopeView {
  /** The agent's words for the series: shown inert, as the coordinator's. */
  summary: string;
  tools: { tool: string; words: string }[];
  workflows: string[];
  runs: string[];
  maxActions: number;
  expiresInMinutes: number;
  /** `expiresInMinutes` in words: "90 minutes (1 hour 30 minutes)". */
  duration: string;
  /**
   * Its run tools, when it also has a workflow tool: those may act on runs the mandate's own
   * admissions start later, which no list here can name yet. Empty otherwise.
   */
  runToolsOnStartedRuns: string[];
}

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/** A whole number of minutes in words: "45 minutes", "1440 minutes (1 day)". */
export function minutesInWords(minutes: number): string {
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const mins = minutes % 60;
  const parts = [
    ...(days > 0 ? [plural(days, "day")] : []),
    ...(hours > 0 ? [plural(hours, "hour")] : []),
    ...(mins > 0 ? [plural(mins, "minute")] : []),
  ];
  const exact = plural(minutes, "minute");
  return minutes < 60 ? exact : `${exact} (${parts.join(" ")})`;
}

/**
 * A mandate request's scope for its card, or why it cannot be drawn in full. The arguments are
 * checked against the very schema the daemon grants by (strict: no field it would not show, every
 * list within its bound); anything else, including a request this build cannot read, is not drawn
 * and not offered for approval, because approving it would grant what the person never saw.
 */
export function mandateScope(
  args: Readonly<Record<string, unknown>> | undefined,
): { ok: true; scope: MandateScopeView } | { ok: false; reason: string } {
  const parsed = CoordinatorMandateRequestSchema.safeParse(args);
  if (!parsed.success)
    return {
      ok: false,
      reason:
        "This mandate request cannot be shown in full: its arguments are not a mandate this app can draw. Deny it, or let it expire.",
    };
  const request = parsed.data;
  const raw = args as { summary: string; workflows?: string[]; runs?: string[] };
  const workflowTool = request.tools.some((t) => (COORDINATOR_MANDATE_WORKFLOW_TOOLS as readonly string[]).includes(t));
  return {
    ok: true,
    scope: {
      summary: raw.summary,
      tools: request.tools.map((tool) => ({ tool, words: MANDATE_TOOL_WORDS[tool] ?? `Call ${tool}` })),
      workflows: [...(raw.workflows ?? [])],
      runs: [...(raw.runs ?? [])],
      maxActions: request.maxActions,
      expiresInMinutes: request.expiresInMinutes,
      duration: minutesInWords(request.expiresInMinutes),
      runToolsOnStartedRuns: workflowTool
        ? request.tools.filter((t) => (COORDINATOR_MANDATE_RUN_TOOLS as readonly string[]).includes(t))
        : [],
    },
  };
}

/**
 * What a publish action would publish (#1892): the daemon's review stored beside the agent's
 * arguments, from which the card draws the diff. `undefined` for any other action; `invalid` for a
 * publish whose review is missing or does not parse, which the card does not offer for approval.
 */
export function reviewedPublish(
  action: Pick<CoordinatorActionDetailView, "tool" | "args">,
): CoordinatorReviewedPublish | "invalid" | undefined {
  if (action.tool !== PUBLISH_TOOL || action.args === undefined) return undefined;
  const parsed = CoordinatorReviewedPublishSchema.safeParse(action.args[COORDINATOR_REVIEWED_KEY]);
  return parsed.success ? parsed.data : "invalid";
}

/**
 * The rows a card draws beside a publish's diffs: every argument but the texts the diffs show (the
 * workflow's, each new template's, and the layout sidecar's before and after). A proposed view's
 * rows are every argument but its spec and the daemon's reading of it, which the card draws as
 * facts (#1974). Any other action's rows are all of its arguments.
 */
export function cardRows(action: Pick<CoordinatorActionDetailView, "tool" | "args">): ArgRow[] {
  const rows = action.args ? argRows(action.args) : [];
  // #1974: a proposal's spec is never rows; the card draws the daemon's reading of it instead.
  if (action.tool === PROPOSE_VIEW_TOOL) return rows.filter((row) => !isProposalBody(row.path));
  const reviewed = reviewedPublish(action);
  if (reviewed === undefined || reviewed === "invalid") return rows;
  const key = COORDINATOR_REVIEWED_KEY;
  const drawn = new Set([
    `${key}.baseText`,
    `${key}.text`,
    `${key}.writes.layout.before`,
    `${key}.writes.layout.after`,
    ...reviewed.writes.templates.map((_, index) => `${key}.writes.templates[${index}].text`),
  ]);
  return rows.filter((row) => !drawn.has(row.path));
}

/**
 * Why a publish's card cannot be approved (#1892): it does not draw every file the publish writes.
 * A publish whose review is missing, or whose rows do not all fit on the card, is denied or left to
 * expire; the person publishes such a draft in the workflow editor. Undefined for any other action.
 */
export function publishUnshown(action: Pick<CoordinatorActionDetailView, "tool" | "args">): string | undefined {
  const reviewed = reviewedPublish(action);
  if (reviewed === undefined) return undefined;
  if (reviewed === "invalid") return "This publish carries no diff this app can show. Deny it, or let it expire.";
  if (cardRows(action).length > ARG_ROWS_MAX)
    return "This publish writes more than this card can show. Deny it, and publish the draft in the workflow editor.";
  return undefined;
}

/** The tool whose card draws the daemon's reading of a proposed view (#1974). */
const PROPOSE_VIEW_TOOL = "propose_ui_view";

/**
 * What a `propose_ui_view` action proposes (#1974, protocol 2.164): the daemon's reading of the
 * spec, stored beside the agent's arguments under `COORDINATOR_PROPOSED_VIEW_KEY`, from which the
 * card draws the title, the sources and the counts. Never the spec itself. `undefined` for any
 * other action; `invalid` when the reading is missing, does not parse, or names another view or
 * revision than the agent's own arguments do: such a card is not offered for approval.
 */
export function proposedView(
  action: Pick<CoordinatorActionDetailView, "tool" | "args">,
): CoordinatorProposedView | "invalid" | undefined {
  if (action.tool !== PROPOSE_VIEW_TOOL) return undefined;
  if (action.args === undefined) return "invalid";
  const parsed = CoordinatorProposedViewSchema.safeParse(action.args[COORDINATOR_PROPOSED_VIEW_KEY]);
  if (!parsed.success) return "invalid";
  const proposed = parsed.data;
  // The reading and the call must name the same view at the same revision, or neither.
  const viewId = action.args["viewId"];
  const expected = action.args["expectedRevision"];
  if ((viewId ?? undefined) !== proposed.viewId || (expected ?? undefined) !== proposed.expectedRevision)
    return "invalid";
  return proposed;
}

/**
 * Why a proposal's card cannot be approved (#1974): it has no reading of the spec this app can
 * draw. Undefined for any other action, and for a proposal it can draw.
 */
export function proposalUnshown(action: Pick<CoordinatorActionDetailView, "tool" | "args">): string | undefined {
  return proposedView(action) === "invalid"
    ? "This proposal carries no reading of the view this app can show. Deny it, or let it expire."
    : undefined;
}

/**
 * What a `run_one_off_workflow` action would run (#2445): its whole graph with the daemon's reading
 * of it, or why the card cannot show it and so does not offer approval. `undefined` for any other
 * action. One that names a linked daemon is never offered: a one-off runs on this daemon only.
 */
export function oneOffReading(
  action: Pick<CoordinatorActionDetailView, "tool" | "args" | "daemon">,
): OneOffCardReading | undefined {
  if (action.tool !== RUN_ONE_OFF_WORKFLOW_TOOL) return undefined;
  if (action.daemon !== undefined) return { ok: false, reason: "a one-off workflow cannot run on a linked daemon" };
  return readOneOffCard(action.args);
}

/** The argument paths a proposal's card never draws as rows: the spec, and the reading drawn above. */
const isProposalBody = (path: string): boolean =>
  ["spec", COORDINATOR_PROPOSED_VIEW_KEY].some(
    (key) => path === key || path.startsWith(`${key}.`) || path.startsWith(`${key}[`),
  );

export { bytesInWords } from "../ui/count.js";

/** One argument as a card shows it. */
export interface ArgRow {
  /** Where it sits in the arguments: `command.workflowId`, `decision.note`. */
  path: string;
  /** The value: a string exactly as written; anything else as JSON. */
  value: string;
  /** A string: shown verbatim, whitespace and all, never trimmed or re-cased. */
  text: boolean;
}

/** The most rows one card draws before it says how many more there are. */
export const ARG_ROWS_MAX = 64;

/**
 * The arguments as rows, depth first in the order the agent wrote them. Strings are kept exactly;
 * numbers, booleans and null as JSON; an empty object or array as `{}` or `[]`.
 */
export function argRows(args: Readonly<Record<string, unknown>>): ArgRow[] {
  const rows: ArgRow[] = [];
  const walk = (value: unknown, path: string): void => {
    if (typeof value === "string") {
      rows.push({ path, value, text: true });
      return;
    }
    if (Array.isArray(value)) {
      if (value.length === 0) rows.push({ path, value: "[]", text: false });
      value.forEach((item, index) => walk(item, `${path}[${index}]`));
      return;
    }
    if (value !== null && typeof value === "object") {
      const entries = Object.entries(value as Record<string, unknown>);
      if (entries.length === 0) rows.push({ path, value: "{}", text: false });
      for (const [key, item] of entries) walk(item, path === "" ? key : `${path}.${key}`);
      return;
    }
    rows.push({ path, value: value === undefined ? "undefined" : JSON.stringify(value), text: false });
  };
  walk(args, "");
  return rows;
}

/**
 * The run input an action answers, when it answers one: the run and the input named in its
 * `decision` (durable) or `decision.live` (live), read the way the daemon's gateway reads them.
 * Attention links such an action to that input's own card rather than repeating the input.
 */
export function mirroredInput(
  action: Pick<CoordinatorActionDetailView, "args">,
): { runId: string; inputId: string } | undefined {
  const decision = action.args?.["decision"];
  if (decision === null || typeof decision !== "object") return undefined;
  const d = decision as Record<string, unknown>;
  const target = (d["lifetime"] === "live" ? d["live"] : d) as Record<string, unknown> | undefined;
  const runId = target?.["runId"];
  const inputId = target?.["requestId"];
  return typeof runId === "string" && typeof inputId === "string" ? { runId, inputId } : undefined;
}

/**
 * Whether the card's arguments are the ones the thread says were proposed: the same action and
 * the same digest. An approval names this digest, so a card whose detail and thread disagree is
 * not offered for approval.
 */
export function sameAction(
  view: Pick<CoordinatorActionView, "id" | "argsDigest">,
  detail: Pick<CoordinatorActionDetailView, "id" | "argsDigest">,
): boolean {
  return view.id === detail.id && view.argsDigest === detail.argsDigest;
}

/**
 * What the agent said in the turn that proposed the action: its messages in that turn, in journal
 * order. The coordinator's words, drawn beside the card, never as the card's content.
 */
export function explanationOf(thread: CoordinatorThreadView, callId: string): string | undefined {
  const call = thread.toolCalls.find((c) => c.id === callId);
  if (call === undefined) return undefined;
  const said = thread.messages.filter((m) => m.role === "agent" && m.turnId === call.turnId).map((m) => m.text);
  return said.length === 0 ? undefined : said.join("\n\n");
}

/** Why an approved call failed (#2677), for the codes a person can do something about. */
const CALL_FAILED_WHY: Readonly<Record<string, string>> = {
  CONFIG_STALE: "The daemon's configuration changed after the coordinator asked. Ask the coordinator to do it again.",
  WORKFLOW_INVALID: "The workflow changed after the coordinator asked. Ask the coordinator to do it again.",
  WORKFLOW_NOT_FOUND: "The workflow is no longer on this daemon.",
  WORKFLOW_VERSION_NOT_FOUND: "That version of the workflow is no longer on this daemon.",
};

/** What a decided or settled action came to, in words: the line that replaces its card. */
export function actionOutcome(
  action: Pick<CoordinatorActionView, "status" | "outcome" | "decidedBy" | "code" | "attempted" | "mandateId">,
): string {
  const words = actionWords(action);
  if (action.status !== "executed" || action.outcome !== "failed" || action.code === undefined) return words;
  const why = Object.hasOwn(CALL_FAILED_WHY, action.code) ? CALL_FAILED_WHY[action.code] : undefined;
  return why === undefined ? words : `${words}. ${why}`;
}

/**
 * What Attention says once an approval is answered (#2677): that the coordinator carries it out, or
 * that the approved call did not go through and why. The daemon's answer comes after the call.
 */
export function approvalReport(
  action: Pick<CoordinatorActionView, "status" | "outcome" | "decidedBy" | "code" | "attempted" | "mandateId">,
): { failed: boolean; message: string } {
  if (action.status === "executed" && action.outcome !== "ok") {
    const words = actionOutcome(action);
    return { failed: true, message: /[.]$/.test(words) ? words : `${words}.` };
  }
  return { failed: false, message: "Approved. The coordinator carries it out as you." };
}

function actionWords(
  action: Pick<CoordinatorActionView, "status" | "outcome" | "decidedBy" | "code" | "attempted" | "mandateId">,
): string {
  const by = action.decidedBy !== undefined ? ` by ${action.decidedBy}` : "";
  // #1894: decided by a mandate the person granted earlier, not by a card.
  if (action.mandateId !== undefined) {
    const from = action.decidedBy !== undefined ? ` from ${action.decidedBy}` : "";
    const covered = `Covered by a mandate${from}, without a card`;
    // A mandate only ever approves: the action is approved until its call is made, then executed.
    if (action.status !== "executed") return covered;
    return action.outcome === "ok"
      ? `${covered}, and done`
      : action.outcome === "failed"
        ? action.attempted === false
          ? `${covered}, but the call was refused before it was made; nothing was done`
          : `${covered}; the call failed`
        : `${covered}; whether the call took effect is unknown`;
  }
  switch (action.status) {
    case "proposed":
      return "Waiting for a decision";
    case "approved":
      return `Approved${by}`;
    case "denied":
      return `Denied${by}`;
    case "expired":
      return "Expired without a decision";
    case "withdrawn":
      return "Withdrawn when the thread closed";
    case "executed":
      return action.outcome === "ok"
        ? `Approved${by} and done`
        : action.outcome === "failed"
          ? // Refused before dispatch (#1885): the daemon says nothing was attempted.
            action.attempted === false
            ? action.code === "lapsed"
              ? `Approved${by}, but the approval lapsed before the call was made; nothing was done`
              : `Approved${by}, but the call was refused before it was made; nothing was done`
            : `Approved${by}; the call failed`
          : `Approved${by}; whether the call took effect is unknown`;
  }
}

/** The alert key of an action: its own namespace, so it never meets an input's or a run's id. */
export const actionAlertId = (actionId: string): string => `coordinator-action:${actionId}`;

/**
 * What the main process notifies from (#162): one item per pending action. The wording is the
 * app's, from the tool, never the agent's text: a notification is not where the model speaks.
 */
export function actionAlertItems(actions: readonly CoordinatorActionDetailView[]): AlertItem[] {
  return actions.map((action) => {
    const input = mirroredInput(action);
    return {
      id: actionAlertId(action.id),
      tier: "action",
      title: "The coordinator is waiting for your approval",
      body: actionQuestion(action),
      ...(input ? { runId: input.runId } : {}),
      coordinator: { threadId: action.threadId, actionId: action.id },
      since: action.proposedAt,
    };
  });
}
