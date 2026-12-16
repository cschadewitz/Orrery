/**
 * Publishing a workflow through the coordinator (#1892, C3.2; incubating flag `coordinator`, ADR
 * 0014): what the action gate adds for `publish_workflow_draft`, an `ask-always` action.
 *
 * Publishing changes stored configuration for every later run, so it is always the person's own
 * decision on the reviewed diff, and nothing else decides it: no draft approval covers it, and a
 * mandate never does (`COORDINATOR_ASK_ALWAYS_TOOLS`, refused by the journal's reducer).
 *
 * When the agent asks to publish, naming the draft's revision and the `reviewToken` its review
 * answered, the gateway reviews the draft again itself, as the person, through the draft's own
 * approval in this thread (a covered `workflowDrafts.review`, which writes nothing and is checked
 * against the very draft the approval made or opened). A publish with no such approval, at another
 * revision, or naming a token that is not the review's now, is refused before anything is
 * proposed. Otherwise the action stores, beside the agent's arguments, that review under `reviewed`
 * (`CoordinatorReviewedPublishSchema`): the published text, exactly the bytes publish writes, the
 * versions, the draft's identity (`draftCreatedAt`), the token, and every other file publish writes
 * (`writes`): where the workflow file is, a starter's new templates with their whole text, and the
 * layout sidecar as it is now and as publish writes it. The card draws all of it, and the approval
 * binds all of it by `argsDigest`. A draft whose writes a card cannot draw whole (more new templates
 * than `COORDINATOR_PUBLISH_TEMPLATES_MAX`, or more than an action's arguments hold) is not
 * proposed: the person publishes it in the workflow editor.
 *
 * When the approved call is made, every check is made again, last of all synchronously inside
 * publish's own critical section (the configuration writer lock and the draft's lock), after its
 * last await and before its first write (`publishCheck`): the approval is still before its
 * `executeBy`, the approver's current credential may still publish and the approvals still offer it,
 * and the draft is still the approver's, the same draft (`createdAt`), with the same review now
 * (`reviewToken`, which binds the revision, the published file, the written bytes, the templates and
 * the layout), about to write exactly the files the card showed (`writes`). Anything else refuses
 * the call with nothing written and no folder made (`attempted: false`). A publish
 * that answered without asking the check is never reported `ok`: its outcome is `unknown`.
 */
import { isDeepStrictEqual } from "node:util";
import {
  COORDINATOR_PUBLISH_TEMPLATES_MAX,
  COORDINATOR_REVIEWED_KEY,
  CoordinatorReviewedPublishSchema,
  WorkflowDraftPublishResultSchema,
  WorkflowDraftReviewSchema,
  type CoordinatorReviewedPublish,
  type OperatorToolDefinition,
  type WorkflowDraftWrites,
} from "@orrery/protocol";

/** Whether `tool` publishes a workflow draft, so that its action carries the review it publishes. */
export function publishesDraft(tool: Pick<OperatorToolDefinition, "operation">): boolean {
  return tool.operation === "publishWorkflowDraft";
}

/** A publish action's arguments as the agent made the call: without the daemon's review. */
export function agentPublishArgs(args: Record<string, unknown>): Record<string, unknown> {
  if (!Object.hasOwn(args, COORDINATOR_REVIEWED_KEY)) return args;
  const { [COORDINATOR_REVIEWED_KEY]: _reviewed, ...rest } = args;
  return rest;
}

/**
 * The arguments a publish action stores: the agent's call and the daemon's review of the draft, with
 * every file it writes. `too-many`: the draft brings more new templates than a card draws.
 * Undefined: the review cannot be stored (a daemon's answer without its writes included).
 */
export function withReview(
  call: Record<string, unknown>,
  review: unknown,
  draftCreatedAt: string,
): { args: Record<string, unknown>; reviewed: CoordinatorReviewedPublish } | "too-many" | undefined {
  const parsed = WorkflowDraftReviewSchema.safeParse(review);
  const workflowId = call.workflowId;
  if (!parsed.success || typeof workflowId !== "string" || parsed.data.writes === undefined) return undefined;
  if (parsed.data.writes.templates.length > COORDINATOR_PUBLISH_TEMPLATES_MAX) return "too-many";
  const reviewed = CoordinatorReviewedPublishSchema.safeParse({
    workflowId,
    revision: parsed.data.revision,
    draftCreatedAt,
    baseVersion: parsed.data.baseVersion,
    nextVersion: parsed.data.nextVersion,
    baseText: parsed.data.baseText,
    text: parsed.data.text,
    reviewToken: parsed.data.reviewToken,
    writes: parsed.data.writes,
  });
  if (!reviewed.success) return undefined;
  return { args: { ...call, [COORDINATOR_REVIEWED_KEY]: reviewed.data }, reviewed: reviewed.data };
}

/**
 * The review an approved publish action carries, when it is one the agent's call can be made from:
 * the same workflow, revision and token the call names. Undefined: the call is not made.
 */
export function reviewedFor(
  record: Record<string, unknown>,
  call: { workflowId: string; expectedRevision: number; reviewToken: string },
): CoordinatorReviewedPublish | undefined {
  const reviewed = CoordinatorReviewedPublishSchema.safeParse(record[COORDINATOR_REVIEWED_KEY]);
  if (!reviewed.success) return undefined;
  const r = reviewed.data;
  return r.workflowId === call.workflowId && r.revision === call.expectedRevision && r.reviewToken === call.reviewToken
    ? r
    : undefined;
}

/** Why an approved publish was refused at its effect boundary, with nothing written. */
export type PublishRefusal =
  | { code: "lapsed"; message: string }
  | { code: "AUTH_FORBIDDEN"; message: string }
  | { code: "DRAFT_REPLACED"; message: string }
  | { code: "REVIEW_CHANGED"; message: string }
  | { code: "WRITES_CHANGED"; message: string };

/** The draft as publish has it at its effect boundary: which draft it is, and its review now. */
export interface PublishBoundary {
  workflowId: string;
  owner: string;
  createdAt: string;
  reviewToken?: string;
  /** Every file publish is about to write besides the workflow's text, exactly as it writes it. */
  writes?: WorkflowDraftWrites;
}

/**
 * The check an approved publish carries to its effect boundary (see the file comment): undefined
 * when the publish may be made now, or why not. Synchronous; it reads nothing but its arguments.
 */
export function publishCheck(
  reviewed: CoordinatorReviewedPublish,
  approver: string,
  draft: PublishBoundary | undefined,
  now: { due: boolean; mayPublish: boolean },
): PublishRefusal | undefined {
  if (!now.due) return { code: "lapsed", message: "the approval lapsed before the publish was made" };
  if (!now.mayPublish)
    return {
      code: "AUTH_FORBIDDEN",
      message: "the approver may no longer publish this workflow through the coordinator",
    };
  if (
    !draft ||
    draft.workflowId !== reviewed.workflowId ||
    draft.owner !== approver ||
    draft.createdAt !== reviewed.draftCreatedAt
  )
    return {
      code: "DRAFT_REPLACED",
      message: "the draft is not the one the person reviewed: it was discarded, replaced or is someone else's",
    };
  if (draft.reviewToken === undefined || draft.reviewToken !== reviewed.reviewToken)
    return {
      code: "REVIEW_CHANGED",
      message:
        "the draft, the workflow file, its templates or its layout changed since the reviewed diff the person approved",
    };
  // Exactly the files the card showed, with exactly their bytes: no more, no fewer, nothing else.
  if (draft.writes === undefined || !isDeepStrictEqual(draft.writes, reviewed.writes))
    return {
      code: "WRITES_CHANGED",
      message: "publish would write files, or bytes, other than the ones the person approved",
    };
  return undefined;
}

const PUBLISH_RECEIPT = /^workflow-published:([a-z0-9][a-z0-9-]{0,127})@(\S{1,64})\/([a-z-]{1,32})\/(\S{1,64})$/;

/**
 * The receipt an approved publish answers with: the workflow, the version it published, how its
 * configuration activation came out, and the generation active after it. Undefined for an answer that
 * is not a publish's, or whose parts cannot be named in one receipt.
 */
export function publishReceipt(result: unknown): string | undefined {
  const parsed = WorkflowDraftPublishResultSchema.safeParse(result);
  if (!parsed.success) return undefined;
  const { workflowId, version, apply } = parsed.data;
  const receipt = `workflow-published:${workflowId}@${version}/${apply.outcome}/${apply.status.activeGeneration}`;
  return PUBLISH_RECEIPT.test(receipt) ? receipt : undefined;
}

/** What a `publishReceipt` names, or undefined for any other receipt. */
export function parsePublishReceipt(
  receipt: string | undefined,
): { workflowId: string; version: string; activation: string; generation: string } | undefined {
  const m = receipt === undefined ? null : PUBLISH_RECEIPT.exec(receipt);
  return m ? { workflowId: m[1]!, version: m[2]!, activation: m[3]!, generation: m[4]! } : undefined;
}
