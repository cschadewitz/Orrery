/**
 * The `address-feedback` workflow's trusted nodes (#1852, #453; incubating flag `feedback-triggers`).
 * Design: docs/feedback-triggers.md, "Execution".
 *
 * - `custom:feedback-load` reads the sealed batch the run was admitted for, and its items' text
 *   from protected storage, into the working var `feedback` for the agent's prompt. Every text is
 *   first made one of the run's protected values, so the public log, views and the daemon's log
 *   show `[REDACTED]` where it would be, while the run itself reads it exactly.
 * - `custom:feedback-report` checks the agent's answer against the same batch: one outcome for
 *   every item, nothing else. It joins the verify results the run recorded and writes the report
 *   artifact, which is what a later publisher reads. The agent's notes are untrusted output.
 *
 * Both nodes run only in a root run that a feedback trigger principal admitted: no parent, no
 * stated origin, an actor whose principal is the trigger principal of the binding the source
 * resolves, and launch vars (read as admitted, never the working vars) that name that binding's
 * repository. Anything else is refused, as the memory nodes refuse a run a client started.
 *
 * Unbound (no source), the nodes refuse to run, so the shipped workflow validates everywhere and
 * does nothing until a daemon with the flag on binds them (`bindAddressFeedback`).
 */
import { z } from "zod";
import {
  FeedbackBatchSchema,
  FeedbackDigestSchema,
  FeedbackEventKindSchema,
  GitHubNumericIdSchema,
  OrreryError,
  type CustomNode,
  type FeedbackBatch,
  type FeedbackBinding,
  type OrreryErrorCode,
} from "@orrery/core";
import {
  completed,
  failed,
  type NodeExecutor,
  type NodeExecutorRegistry,
  type StepContext,
} from "../executors/types.js";

/** The shipped workflow's id. */
export const ADDRESS_FEEDBACK_WORKFLOW = "address-feedback";
/** The working var `custom:feedback-load` publishes for the prompt. */
export const FEEDBACK_VAR = "feedback";
/** The deliverable kind the agent writes: one outcome per item. */
export const FEEDBACK_OUTCOME_KIND = "feedback-outcome";
/** The artifact kind of each verify command's result (`command.kind` of the verify steps). */
export const FEEDBACK_VERIFY_KIND = "feedback-verify";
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

/** One batch item with its text, as protected storage gives it back. */
export const AddressFeedbackItemSchema = z.strictObject({
  eventId: z.string().min(1).max(200),
  kind: FeedbackEventKindSchema,
  nativeId: GitHubNumericIdSchema,
  /** Display only: who wrote it. Never compared. */
  reviewerLogin: z.string().min(1).max(100),
  /** For an inline comment: where it points. */
  path: z.string().min(1).max(1_000).optional(),
  line: z.number().int().positive().optional(),
  body: z.string().max(FEEDBACK_ITEM_CHARS),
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
  /** The sealed batch and its items, in batch order; undefined when it is not (or no longer) there. */
  batch(
    bindingId: string,
    batchId: string,
  ): Promise<{ batch: FeedbackBatch; items: readonly AddressFeedbackItem[] } | undefined>;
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
  verify: { artifactId: string; name: string; exitCode: number }[];
  /** Every verify vector of the binding ran in this run and exited 0. */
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
    batch.lane.repositoryId !== binding.repositoryId ||
    batch.lane.prNumber !== launch.data.prNumber
  )
    throw refuse("RUN_STATE", "the batch is not the one the run was admitted for");
  // The checkout is the head the batch was verified against (admitted with that expected object).
  if (ctx.workspace.rootProvisioning?.baseCommit !== batch.headSha)
    throw refuse("RUN_STATE", "the run's checkout is not the batch's head");
  // The items are exactly the batch's events, in order.
  if (
    items.length !== batch.events.length ||
    items.some((item, i) => {
      const event = batch.events[i]!;
      return item.eventId !== event.eventId || item.kind !== event.kind || item.nativeId !== event.nativeId;
    })
  )
    throw refuse("RUN_STATE", "the batch's items do not match its events");
  if (items.reduce((sum, item) => sum + item.body.length, 0) > FEEDBACK_BATCH_CHARS)
    throw refuse("RUN_STATE", "the batch's text is over its bound");
  return { binding, batch, items, launch: launch.data };
}

/** The items as the prompt shows them: one block each, its id to answer by, its text quoted. */
export function renderFeedback(items: readonly AddressFeedbackItem[]): string {
  return items
    .map((item) => {
      const where = item.path ? ` · ${item.path}${item.line ? `:${item.line}` : ""}` : "";
      const quoted = item.body.length ? item.body.replace(/^/gm, "> ") : "> (no text; the review's state only)";
      return `### ${item.eventId} · ${item.kind} by ${item.reviewerLogin}${where}\n\n${quoted}`;
    })
    .join("\n\n");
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
        const texts = items.map((item) => item.body).filter((body) => body.length > 0);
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
        // Verify results this run recorded, in the order they ran. Each command artifact holds
        // `{ exitCode, stdout, stderr }` as `runCommandStep` wrote it.
        const verify = Object.values(ctx.run.state.artifacts)
          .filter((artifact) => artifact.kind === FEEDBACK_VERIFY_KIND && artifact.producedBy.runId === ctx.run.id)
          .sort((a, b) => a.createdAt.localeCompare(b.createdAt))
          .map((artifact) => {
            const exitCode = (artifact.data as { exitCode?: unknown } | undefined)?.exitCode;
            return {
              artifactId: artifact.id,
              name: artifact.name,
              exitCode: typeof exitCode === "number" && Number.isInteger(exitCode) ? exitCode : -1,
            };
          });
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
              kind: item.kind,
              nativeId: item.nativeId,
              status: outcome.status,
              note: outcome.note,
            };
          }),
          verify,
          // Every vector the binding names ran here and passed; none is not a pass.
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
