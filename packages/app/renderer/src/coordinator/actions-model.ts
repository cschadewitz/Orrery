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
  COORDINATOR_REVIEWED_KEY,
  CoordinatorReviewedPublishSchema,
  type CoordinatorReviewedPublish,
  type CoordinatorActionDetailView,
  type CoordinatorActionView,
  type CoordinatorThreadView,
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
  publish_workflow_draft: "Publish a workflow",
};

/** The tool whose card draws the reviewed diff it would publish (#1892). */
const PUBLISH_TOOL = "publish_workflow_draft";

/** The card's question: what the action would do, in the app's words. */
export function actionQuestion(action: Pick<CoordinatorActionView, "tool">): string {
  return TOOL_WORDS[action.tool] ?? `Call ${action.tool}`;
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
 * workflow's, each new template's, and the layout sidecar's before and after). Any other action's
 * rows are all of its arguments.
 */
export function cardRows(action: Pick<CoordinatorActionDetailView, "tool" | "args">): ArgRow[] {
  const rows = action.args ? argRows(action.args) : [];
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

/** What a decided or settled action came to, in words: the line that replaces its card. */
export function actionOutcome(
  action: Pick<CoordinatorActionView, "status" | "outcome" | "decidedBy" | "code" | "attempted">,
): string {
  const by = action.decidedBy !== undefined ? ` by ${action.decidedBy}` : "";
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
