/**
 * Views the coordinator designs (#1974, U2.3; flags `coordinator` and `agent-ui`, ADR 0014 and
 * ADR 0016): what the action gate adds for `propose_ui_view`.
 *
 * A proposal is never made on the agent's say-so. The gateway reads the spec first, with the
 * validator `ui.views.validate` runs (`validateUiSpec`, pure), and refuses an invalid one back to
 * the model with the validator's issues: nothing is proposed. A valid one becomes an action whose
 * arguments carry, beside the agent's, the daemon's reading of it under `proposed`
 * (`CoordinatorProposedViewSchema`, protocol 2.164): new or revision, the title, every data source
 * it binds once with the permission the catalog says its read needs, and how many notes,
 * components and addressed comments it has. The card draws that, never the spec's rows, and the
 * approval's `argsDigest` binds it with the spec it was read from.
 *
 * Ask once per view. The first proposal of a view in a thread is a card: a new draft, or a revision
 * of a view no approval in this thread covers yet. An executed, ok proposal, decided by the thread's
 * owner, answers with the view it saved (`viewReceipt`); from then on that approval covers later
 * `propose_ui_view` calls of the same view in the same thread (`CoordinatorViewGrant`, which the
 * service reads from the journal). Such a call is made at once, as the person's current credential,
 * through the same execute path, with `via` naming the covering action, and journaled with
 * `coveredBy`; its last check, at the guarded dispatch, is that the turn has not ended and the
 * person may still make it. A revision only adds a revision: nothing here keeps, activates, pins,
 * renames or deletes a view, and the person still decides which revision they see.
 *
 * Every save is made under the approver's principal through the coordinator's own route, so the
 * view service records it as an agent's (`author.via`: route `coordinator`, the thread and the
 * action), and the view belongs to the thread.
 *
 * Never: in a turn a watch started (the service refuses it by name, before the gateway), under a
 * mandate (`propose_ui_view` is not among `COORDINATOR_MANDATE_TOOLS`), or on a linked daemon.
 */
import { isDeepStrictEqual } from "node:util";
import { UiViewIdSchema } from "@orrery/core";
import {
  COORDINATOR_PROPOSED_VIEW_KEY,
  CoordinatorProposedViewSchema,
  canonicalJson,
  uiNodes,
  uiSpecSources,
  utf8Bytes,
  validateUiSpec,
  type CoordinatorProposedView,
  type OperatorToolDefinition,
  type UiProposeViewParams,
  type UiSpecIssue,
} from "@orrery/protocol";

/** The tool a coordinator designs and revises a view with. */
export const PROPOSE_UI_VIEW_TOOL = "propose_ui_view";

/** Whether `tool` proposes a view (`ui.views.save` as a model calls it). */
export function proposesView(tool: Pick<OperatorToolDefinition, "operation">): boolean {
  return tool.operation === "uiPropose";
}

/**
 * The approval that covers one view in one thread (#1974): the executed, ok proposal, decided by the
 * thread's owner, whose receipt names the view it saved. Read from the journal by the service.
 */
export interface CoordinatorViewGrant {
  actionId: string;
  viewId: string;
}

const VIEW_RECEIPT = /^ui-view:(view_[0-9A-HJKMNP-TV-Z]{26})$/;

/** The receipt an approved proposal answers with: the view it saved, as the approver's own. */
export function viewReceipt(viewId: string): string {
  return `ui-view:${viewId}`;
}

/** The view a `viewReceipt` names, or undefined for any other receipt. */
export function parseViewReceipt(receipt: string | undefined): string | undefined {
  const m = receipt === undefined ? null : VIEW_RECEIPT.exec(receipt);
  return m ? m[1] : undefined;
}

/** The view a `ui.views.save` answer names (`view.id`), or undefined when it names none. */
export function savedViewId(result: unknown): string | undefined {
  const id = (result as { view?: { id?: unknown } } | undefined)?.view?.id;
  return UiViewIdSchema.safeParse(id).success ? (id as string) : undefined;
}

/** The most issues a refusal tells the model, and the most characters of each. */
const ISSUES_TOLD = 20;

/** The validator's issues as one bounded line the model can act on: path, code and message each. */
export function issuesLine(issues: readonly UiSpecIssue[]): string {
  const told = issues
    .slice(0, ISSUES_TOLD)
    .map((issue) => `${issue.path || "(spec)"}: ${issue.code} (${issue.message.replace(/\s+/g, " ").slice(0, 160)})`);
  const more = issues.length > ISSUES_TOLD ? `; and ${issues.length - ISSUES_TOLD} more` : "";
  return `${told.join("; ")}${more}`;
}

/**
 * The daemon's reading of a proposal (`CoordinatorProposedViewSchema`), or the validator's issues
 * when the spec is not a view this daemon would save. Pure: the same arguments always read the same.
 */
export function readProposal(
  args: UiProposeViewParams,
): { ok: true; proposed: CoordinatorProposedView } | { ok: false; issues: UiSpecIssue[] } {
  const checked = validateUiSpec(args.spec);
  if (!checked.ok) return { ok: false, issues: checked.issues };
  const spec = checked.spec;
  // Every bound source once, in the order it is first bound, with the permission the catalog says
  // its read needs: the view reads it as the person looking at it, never as the agent.
  const sources: { source: string; permission: string }[] = [];
  for (const { source, permission } of uiSpecSources(spec)) {
    if (sources.some((s) => s.source === source)) continue;
    // The writer's validator refuses a source this build does not know, so every one has one.
    if (permission === undefined)
      return {
        ok: false,
        issues: [{ path: "data", code: "unknown-source", message: `the catalog has no source ${source}` }],
      };
    sources.push({ source, permission });
  }
  let notes = 0;
  let components = 0;
  for (const { node } of uiNodes(spec)) {
    components++;
    if (node.kind === "note") notes++;
  }
  const proposed = CoordinatorProposedViewSchema.parse({
    kind: args.viewId === undefined ? "new" : "revision",
    ...(args.viewId !== undefined ? { viewId: args.viewId, expectedRevision: args.expectedRevision } : {}),
    title: spec.title,
    sources,
    notes,
    components,
    addresses: args.addresses?.length ?? 0,
    specBytes: utf8Bytes(canonicalJson(spec)),
  });
  return { ok: true, proposed };
}

/** The arguments a proposal's action stores: the agent's call and, under `proposed`, the daemon's reading. */
export function withProposal(
  call: Readonly<Record<string, unknown>>,
  proposed: CoordinatorProposedView,
): Record<string, unknown> {
  return { ...call, [COORDINATOR_PROPOSED_VIEW_KEY]: proposed };
}

/** The agent's call a stored proposal was made for: its arguments without the daemon's reading. */
export function agentViewArgs(args: Readonly<Record<string, unknown>>): Record<string, unknown> {
  const { [COORDINATOR_PROPOSED_VIEW_KEY]: _proposed, ...rest } = args;
  return rest;
}

/**
 * Why an approved proposal must not be made as stored, or undefined when it may: the reading the
 * card showed must be there, and reading the approved call again now must give exactly it.
 */
export function proposalChanged(
  record: Readonly<Record<string, unknown>>,
  call: UiProposeViewParams,
): string | undefined {
  if (!Object.hasOwn(record, COORDINATOR_PROPOSED_VIEW_KEY))
    return "the approved proposal carries no reading of the view; nothing was saved";
  const stored = CoordinatorProposedViewSchema.safeParse(record[COORDINATOR_PROPOSED_VIEW_KEY]);
  const now = readProposal(call);
  if (!stored.success || !now.ok || !isDeepStrictEqual(stored.data, now.proposed))
    return "the view no longer reads as the card showed it; nothing was saved";
  return undefined;
}
