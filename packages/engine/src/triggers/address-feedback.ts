/**
 * The `address-feedback` workflow's trusted nodes (#1852, #453; experimental flag `feedback-triggers`).
 * Design: docs/feedback-triggers.md, "Execution".
 *
 * - `custom:feedback-load` reads the sealed batch the run was admitted for, and its items' text
 *   from protected storage, into the working var `feedback` for the agent's prompt. Every text is
 *   first made one of the run's protected values, so the public log, views and the daemon's log
 *   show `[REDACTED]` where it would be, while the run itself reads it exactly.
 * - `custom:feedback-report` checks the agent's answer against the same batch: one outcome for
 *   every item, nothing else. It joins the verify step's own receipts, one per verify vector of
 *   the binding, and writes the report artifact, which is what a later publisher reads. The
 *   agent's notes are untrusted output.
 *
 * Both nodes run only in a root run that a feedback trigger principal admitted: no parent, no
 * stated origin, an actor whose principal is the trigger principal of the binding the source
 * resolves, and launch vars (read as admitted, never the working vars) that name that binding's
 * repository. Anything else is refused, as the memory nodes refuse a run a client started.
 *
 * The batch is bound to what was sealed, not only to its ids: its binding revision and profile
 * digest must be the enabled binding's current ones, the profile must verify now, and every item's
 * canonical payload must have exactly the content digest the batch sealed for that event. Text
 * that changed after sealing is refused, never shown. This is experimental, not a certified guard.
 *
 * Unbound (no source), the nodes refuse to run, so the shipped workflow validates everywhere and
 * does nothing until a daemon with the flag on binds them (`bindAddressFeedback`).
 */
import { z } from "zod";
import {
  FeedbackBatchSchema,
  FeedbackDigestSchema,
  FeedbackReviewStateSchema,
  GitHubNumericIdSchema,
  OrreryError,
  type CustomNode,
  type FeedbackBatch,
  type FeedbackBinding,
  type OrreryErrorCode,
} from "@orrery/core";
import { documentVersion } from "@orrery/store";
import {
  completed,
  failed,
  type NodeExecutor,
  type NodeExecutorRegistry,
  type StepContext,
} from "../executors/types.js";
import type { FeedbackVerifyIsolation } from "./verify-inputs.js";

/** The shipped workflow's id. */
export const ADDRESS_FEEDBACK_WORKFLOW = "address-feedback";
/** The working var `custom:feedback-load` publishes for the prompt. */
export const FEEDBACK_VAR = "feedback";
/** The deliverable kind the agent writes: one outcome per item. */
export const FEEDBACK_OUTCOME_KIND = "feedback-outcome";
/** The artifact kind of each verify command's result (`command.kind` of the verify steps). */
export const FEEDBACK_VERIFY_KIND = "feedback-verify";
/** The artifact kind of each prepare command's result (never a verify receipt). */
export const FEEDBACK_PREPARE_KIND = "feedback-prepare";
/** The workflow node that runs the binding's verify vectors; only its receipts count. */
export const FEEDBACK_VERIFY_NODE = "verify";
/** The receipt name of the binding's verify vector at `index` (from 0), as the verify step records it. */
export const feedbackVerifyReceiptName = (index: number) => `verify-${index + 1}`;
/** The artifact kind of the report `custom:feedback-report` writes. */
export const FEEDBACK_REPORT_KIND = "feedback-report";

/** The launch vars a dispatch admits the run with: ids only, never text from feedback. */
export const AddressFeedbackLaunchSchema = z.strictObject({
  batchId: FeedbackDigestSchema,
  repositoryId: GitHubNumericIdSchema,
  prNumber: GitHubNumericIdSchema,
});
export type AddressFeedbackLaunch = z.infer<typeof AddressFeedbackLaunchSchema>;

/** Bounds on what one batch may put in front of the agent. */
export const FEEDBACK_ITEM_CHARS = 16_000;
export const FEEDBACK_BATCH_CHARS = 64_000;
export const FEEDBACK_NOTE_CHARS = 2_000;

const PayloadId = GitHubNumericIdSchema;
const PayloadBody = z.string().max(65_536);
/**
 * An item's canonical protected payload, exactly as intake stores it and as its content digest is
 * computed (`sha256:` and `documentVersion` of it, #450): the reviewer's text and where it points.
 * Kept in step with the intake payload schema; any difference refuses (the digest cannot match).
 */
export const AddressFeedbackPayloadSchema = z.discriminatedUnion("kind", [
  z.strictObject({
    kind: z.literal("review"),
    nativeId: PayloadId,
    state: FeedbackReviewStateSchema,
    body: PayloadBody,
  }),
  z.strictObject({
    kind: z.literal("review_comment"),
    nativeId: PayloadId,
    reviewId: PayloadId.nullable(),
    inReplyToId: PayloadId.optional(),
    path: z.string().min(1).max(4096),
    line: z.number().int().nullable(),
    body: PayloadBody,
  }),
  z.strictObject({ kind: z.literal("issue_comment"), nativeId: PayloadId, body: PayloadBody }),
]);
export type AddressFeedbackPayload = z.infer<typeof AddressFeedbackPayloadSchema>;

/** The content digest of a canonical payload: what a sealed batch records for its event. */
export function feedbackPayloadDigest(payload: AddressFeedbackPayload): string {
  return `sha256:${documentVersion(payload)}`;
}

/** One batch item, as the protected source gives it back. */
export const AddressFeedbackItemSchema = z.strictObject({
  eventId: z.string().min(1).max(200),
  /** Display only: who wrote it, never compared. A provider login, so it carries no markup. */
  reviewerLogin: z
    .string()
    .max(100)
    .regex(/^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\[bot\])?$/),
  /** The canonical payload, checked against the batch's sealed content digest before any use. */
  payload: AddressFeedbackPayloadSchema,
});
export type AddressFeedbackItem = z.infer<typeof AddressFeedbackItemSchema>;

/**
 * What the nodes read, bound by composition. `triggerBinding` is the one place that says whether
 * the run's actor is a feedback trigger principal, and of which binding: by the principal id and
 * credential id the daemon issued (the binding's recorded principal, re-checked with
 * `resolveTriggerPrincipal`, #449), never by a name pattern. A revoked principal resolves to nothing.
 */
export interface AddressFeedbackSource {
  triggerBinding(actor: {
    principalId: string;
    credentialId?: string | undefined;
  }): Promise<FeedbackBinding | undefined>;
  /**
   * The sealed batch and its items, in batch order; undefined when it is not (or no longer) there.
   * Each item's payload is read from protected storage and verified there against the digest it
   * is stored under; the nodes check it again against the digest the batch sealed.
   */
  batch(
    bindingId: string,
    batchId: string,
  ): Promise<{ batch: FeedbackBatch; items: readonly AddressFeedbackItem[] } | undefined>;
  /**
   * The binding's execution profile digest as the daemon would run it now, recomputed from the
   * current configuration (`checkFeedbackProfile`, #449); undefined when it cannot be verified.
   */
  currentProfileDigest(binding: FeedbackBinding): Promise<string | undefined>;
  /**
   * What this host offers to bind verify inputs (`systemFeedbackVerifyIsolation`, #2150). With
   * it, verify runs on read-only bound inputs and its receipts say `input-bound`; without it they
   * are `provisional`, as before.
   */
  verifyIsolation?: FeedbackVerifyIsolation | undefined;
}

/** The answer the agent writes, as its deliverable's front matter. */
export const FeedbackOutcomeSchema = z.strictObject({
  items: z
    .array(
      z.strictObject({
        id: z.string().min(1).max(200),
        status: z.enum(["addressed", "unaddressed", "needs-decision"]),
        note: z.string().max(FEEDBACK_NOTE_CHARS).default(""),
      }),
    )
    .max(1_000),
});
export type FeedbackOutcome = z.infer<typeof FeedbackOutcomeSchema>;

/** The report artifact's data (`feedback-report`, JSON). Ids, statuses, exit codes and notes. */
export interface FeedbackReport {
  v: 1;
  batchId: string;
  bindingId: string;
  repositoryId: number;
  prNumber: number;
  headSha: string;
  items: {
    eventId: string;
    kind: string;
    nativeId: number;
    status: FeedbackOutcome["items"][number]["status"];
    note: string;
  }[];
  /**
   * The verify step's receipts, one per verify vector of the binding that ran, in vector order
   * (`index` from 0). A vector with no receipt did not run.
   */
  verify: { index: number; artifactId: string; name: string; exitCode: number }[];
  /** How many verify vectors the binding names: every one needs a receipt to pass. */
  verifyExpected: number;
  /** Every verify vector of the binding has exactly one receipt from this run's verify step, exit 0. */
  verifyPassed: boolean;
}

const refuse = (code: OrreryErrorCode, message: string) => new OrreryError(code, message);

/**
 * The binding and batch a run was admitted for, when the run may address feedback at all.
 * Re-read at every node: nothing is carried in working vars between them.
 */
export async function admittedFeedbackRun(ctx: StepContext, source: AddressFeedbackSource | undefined) {
  if (!source) throw refuse("NOT_SUPPORTED", "feedback triggers are off on this daemon");
  // The creation event as admitted, from the private record: the public log keeps no credential.
  const [first] = await ctx.stores.events.readRange(ctx.run.id, { limit: 1 });
  if (!first || first.type !== "run.created" || !ctx.stores.events.synchronizeEvent)
    throw refuse("NOT_SUPPORTED", "only a feedback trigger starts address-feedback");
  const created = await ctx.stores.events.synchronizeEvent(first);
  if (
    !created ||
    created.type !== "run.created" ||
    created.payload.parentRunId !== undefined ||
    created.payload.origin !== undefined ||
    created.payload.actor === undefined
  )
    throw refuse("NOT_SUPPORTED", "only a feedback trigger starts address-feedback");
  const { principalId, credentialId } = created.payload.actor;
  const binding = await source.triggerBinding({ principalId, ...(credentialId !== undefined ? { credentialId } : {}) });
  if (!binding || binding.workflowId !== ctx.definition.id)
    throw refuse("NOT_SUPPORTED", "only a feedback trigger starts address-feedback");
  if (binding.state !== "enabled") throw refuse("RUN_STATE", "the run's binding is not enabled");
  // As admitted: the private launch record, never the working vars a step may change.
  const launch = AddressFeedbackLaunchSchema.safeParse(
    Object.fromEntries(["batchId", "repositoryId", "prNumber"].map((name) => [name, ctx.run.launchVar(name)])),
  );
  if (!launch.success || launch.data.repositoryId !== binding.repositoryId)
    throw refuse("RUN_STATE", "the run's launch does not name its binding's repository");
  const loaded = await source.batch(binding.bindingId, launch.data.batchId);
  if (!loaded) throw refuse("RUN_STATE", "the run's batch is not available");
  const batch = FeedbackBatchSchema.parse(loaded.batch);
  const items = z.array(AddressFeedbackItemSchema).parse(loaded.items);
  if (
    batch.batchId !== launch.data.batchId ||
    batch.bindingId !== binding.bindingId ||
    batch.lane.workspaceId !== binding.workspaceId ||
    batch.lane.repositoryId !== binding.repositoryId ||
    batch.lane.prNumber !== launch.data.prNumber
  )
    throw refuse("RUN_STATE", "the batch is not the one the run was admitted for");
  // Sealed under the binding as it is now, and the profile it was sealed under still verifies.
  if (batch.bindingRevision !== binding.revision || batch.profileDigest !== binding.profileDigest)
    throw refuse("RUN_STATE", "the batch was sealed under another revision or profile of its binding");
  if ((await source.currentProfileDigest(binding)) !== binding.profileDigest)
    throw refuse("RUN_STATE", "the binding's execution profile does not verify");
  // The checkout is the head the batch was verified against (admitted with that expected object).
  if (ctx.workspace.rootProvisioning?.baseCommit !== batch.headSha)
    throw refuse("RUN_STATE", "the run's checkout is not the batch's head");
  // The items are exactly the batch's events, in order, each with exactly the content it was
  // sealed with: the canonical payload's digest is the one the batch recorded.
  if (
    items.length !== batch.events.length ||
    items.some((item, i) => {
      const event = batch.events[i]!;
      return (
        item.eventId !== event.eventId ||
        item.payload.kind !== event.kind ||
        item.payload.nativeId !== event.nativeId ||
        feedbackPayloadDigest(item.payload) !== event.contentDigest
      );
    })
  )
    throw refuse("RUN_STATE", "the batch's items do not match what was sealed");
  if (
    items.some((item) => item.payload.body.length > FEEDBACK_ITEM_CHARS) ||
    items.reduce((sum, item) => sum + item.payload.body.length, 0) > FEEDBACK_BATCH_CHARS
  )
    throw refuse("RUN_STATE", "the batch's text is over its bound");
  return { binding, batch, items, launch: launch.data };
}

/** The items as the prompt shows them: one block each, its id to answer by, its text quoted. */
export function renderFeedback(items: readonly AddressFeedbackItem[]): string {
  return items
    .map((item) => {
      const { payload } = item;
      const where =
        payload.kind === "review_comment" ? ` · ${payload.path}${payload.line !== null ? `:${payload.line}` : ""}` : "";
      const quoted = payload.body.length ? payload.body.replace(/^/gm, "> ") : "> (no text; the review's state only)";
      return `### ${item.eventId} · ${payload.kind} by ${item.reviewerLogin}${where}\n\n${quoted}`;
    })
    .join("\n\n");
}

/**
 * The verify step's receipts (#1852): only what this run's one completed `verify` step recorded
 * (its result's artifacts), each a `feedback-verify` artifact it recorded itself, named for the vector it
 * ran (`verify-1`, `verify-2`, ... in the binding's order) and holding that command's exit code.
 * Vectors run in order and stop at the first that fails, so the receipts are a prefix of the
 * binding's vectors, ending early only at a failure; with no completed verify step, none ran. Another artifact of the same kind (another
 * step's, another attempt's, an agent's) is never one. Anything inconsistent refuses the report.
 */
function verifyReceipts(ctx: StepContext, binding: FeedbackBinding): FeedbackReport["verify"] {
  const invalid = () => refuse("ARTIFACT_INVALID", "the verify step's receipts are not one per vector it ran");
  const steps = Object.values(ctx.run.state.steps).filter(
    (step) => step.nodeId === FEEDBACK_VERIFY_NODE && step.status === "completed",
  );
  if (steps.length === 0) return [];
  const [step] = steps;
  if (steps.length > 1 || step!.reusedFrom !== undefined) throw invalid();
  // Its receipts are its `feedback-verify` artifacts; the step also records the setup it ran
  // (prepare, in its verify checkout), which is never a receipt.
  const ids = (step!.result?.artifactIds ?? []).filter(
    (id) => ctx.run.state.artifacts[id]?.kind !== FEEDBACK_PREPARE_KIND,
  );
  // A completed verify step ran at least the first vector, and at most every one, once each.
  if (ids.length === 0 || ids.length > binding.verify.length || new Set(ids).size !== ids.length) throw invalid();
  const receipts = ids.map((id, index) => {
    const artifact = ctx.run.state.artifacts[id];
    const exitCode = (artifact?.data as { exitCode?: unknown } | undefined)?.exitCode;
    if (
      !artifact ||
      artifact.kind !== FEEDBACK_VERIFY_KIND ||
      artifact.name !== feedbackVerifyReceiptName(index) ||
      artifact.producedBy.runId !== ctx.run.id ||
      artifact.producedBy.stepRunId !== step!.id ||
      typeof exitCode !== "number" ||
      !Number.isInteger(exitCode)
    )
      throw invalid();
    return { index, artifactId: artifact.id, name: artifact.name, exitCode };
  });
  // Only the last receipt may be a failure, and only it may end the list early.
  if (receipts.slice(0, -1).some((receipt) => receipt.exitCode !== 0)) throw invalid();
  if (receipts.length < binding.verify.length && receipts.at(-1)!.exitCode === 0) throw invalid();
  return receipts;
}

export const refusedFeedbackStep = (error: unknown) =>
  failed(
    error instanceof OrreryError ? error.code : error instanceof z.ZodError ? "RUN_STATE" : "INTERNAL",
    error instanceof z.ZodError
      ? "a feedback record is malformed"
      : error instanceof Error
        ? error.message
        : String(error),
    {},
    false,
    "none",
  );

export interface FeedbackLoadNode extends CustomNode {
  type: "custom:feedback-load";
}
export interface FeedbackReportNode extends CustomNode {
  type: "custom:feedback-report";
}

/** `custom:feedback-load`: publish the batch's items, protected, for the agent's prompt. */
export function feedbackLoadExecutor(source: AddressFeedbackSource | undefined): NodeExecutor<FeedbackLoadNode> {
  return {
    type: "custom:feedback-load",
    async execute(ctx) {
      try {
        const { batch, items } = await admittedFeedbackRun(ctx, source);
        // Protect every text before anything that carries it is written: the public log and
        // views redact it, the run reads it exactly.
        const texts = items.map((item) => item.payload.body).filter((body) => body.length > 0);
        if (texts.length)
          await ctx.run.inheritSensitivity({
            runId: ctx.run.id,
            workflowId: ctx.definition.id,
            workflowVersion: ctx.definition.version,
            vars: {},
            sensitiveNames: [],
            secrets: texts,
          });
        await ctx.emit({
          type: "vars.set",
          payload: {
            vars: {
              [FEEDBACK_VAR]: {
                batchId: batch.batchId,
                headSha: batch.headSha,
                count: items.length,
                ids: items.map((item) => item.eventId),
                text: renderFeedback(items),
              },
            },
          },
        });
        return completed({ data: { items: items.length } });
      } catch (error) {
        return refusedFeedbackStep(error);
      }
    },
  };
}

/** `custom:feedback-report`: check the agent's answer against the batch and write the report. */
export function feedbackReportExecutor(source: AddressFeedbackSource | undefined): NodeExecutor<FeedbackReportNode> {
  return {
    type: "custom:feedback-report",
    async execute(ctx) {
      try {
        const { binding, batch, items, launch } = await admittedFeedbackRun(ctx, source);
        const [answer] = await ctx.resolveInputs([{ kind: FEEDBACK_OUTCOME_KIND, required: true }]);
        if (answer!.producedBy.runId !== ctx.run.id)
          return failed("ARTIFACT_INVALID", "the outcome was not written by this run", {}, false, "none");
        // Untrusted output: the run's protected values are redacted before anything is kept.
        const parsed = FeedbackOutcomeSchema.safeParse(
          ctx.run.redactSecrets({ items: (answer!.data as { items?: unknown }).items }),
        );
        if (!parsed.success)
          return failed("ARTIFACT_INVALID", "the outcome is not one status per item", {}, false, "none");
        const byId = new Map<string, FeedbackOutcome["items"][number]>();
        for (const outcome of parsed.data.items) {
          if (byId.has(outcome.id))
            return failed("ARTIFACT_INVALID", "the outcome answers an item twice", {}, false, "none");
          byId.set(outcome.id, outcome);
        }
        const missing = items.filter((item) => !byId.has(item.eventId)).length;
        const unknown = [...byId.keys()].filter((id) => !items.some((item) => item.eventId === id)).length;
        if (missing || unknown)
          return failed(
            "ARTIFACT_INVALID",
            "the outcome does not account for exactly the batch's items",
            { missing, unknown },
            false,
            "none",
          );
        const verify = verifyReceipts(ctx, binding);
        const report: FeedbackReport = {
          v: 1,
          batchId: batch.batchId,
          bindingId: binding.bindingId,
          repositoryId: launch.repositoryId,
          prNumber: launch.prNumber,
          headSha: batch.headSha,
          items: items.map((item) => {
            const outcome = byId.get(item.eventId)!;
            return {
              eventId: item.eventId,
              kind: item.payload.kind,
              nativeId: item.payload.nativeId,
              status: outcome.status,
              note: outcome.note,
            };
          }),
          verify,
          verifyExpected: binding.verify.length,
          // Every vector the binding names has its receipt here and passed; none is not a pass.
          verifyPassed: verify.length === binding.verify.length && verify.every((result) => result.exitCode === 0),
        };
        const artifact = await ctx.recordArtifact(
          { kind: FEEDBACK_REPORT_KIND, name: "report", path: "", mediaType: "application/json", required: true },
          JSON.stringify(report),
          { parents: [answer!.id, ...verify.map((result) => result.artifactId)], json: report },
        );
        return completed({
          artifactIds: [artifact.id],
          data: { items: report.items.length, verifyPassed: report.verifyPassed },
        });
      } catch (error) {
        return refusedFeedbackStep(error);
      }
    },
  };
}

/** Bind the address-feedback nodes in `registry` to `source`; unbound, they refuse to run. */
export function bindAddressFeedback(registry: NodeExecutorRegistry, source: AddressFeedbackSource): void {
  registry.register(feedbackLoadExecutor(source)).register(feedbackReportExecutor(source));
}
