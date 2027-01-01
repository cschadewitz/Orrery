/** Schema-only preparation. These contracts register no RPC, grant or capability. */
import { z } from "zod";
import { SubmissionCommandSchema } from "@orrery/core/schemas";
import { RunsStartParamsSchema } from "./control.js";
import { AdmissionsGetParamsSchema, RetryKeySchema } from "./admission-retry.js";
import {
  ContinuationCommandSchema,
  ContinuationReceiptSchema,
  ContinuationsGetParamsSchema,
  RunsContinueResultSchema,
} from "./continuation-admission.js";
import { RevisionCommandSchema, RevisionResultSchema } from "./revision-input.js";
import { LiveDecisionTargetSchema } from "./live-input.js";
import { OperatorTargetSchema } from "./operator-reads.js";

const id = z.string().min(1);
const target = OperatorTargetSchema;
const retry = z.strictObject({ idempotencyKey: RetryKeySchema });
const guards = {
  workflowId: RunsStartParamsSchema.shape.workflowId,
  workflowVersion: RunsStartParamsSchema.shape.workflowVersion.unwrap(),
  expectedWorkflowRevision: RunsStartParamsSchema.shape.expectedWorkflowRevision.unwrap(),
  expectedConfigGeneration: SubmissionCommandSchema.shape.expectedConfigGeneration.unwrap(),
};
/**
 * The operator admission and Request commands: the public contract `start_workflow` and
 * `submit_request` publish over MCP. Neither takes the coordinator admit field (#1893): a caller never
 * attaches provenance here, and the strict schemas refuse a `coordinator` key. A call this daemon's
 * coordinator makes for an approved action is recorded `verified` by the daemon itself, from the
 * guard-bound `via`, after these schemas have checked the input; caller-reported attribution is only
 * on the daemon-to-daemon `runs.admit`. `oneOff` (#2444) is left out too, and so refused the same way.
 */
export const OperatorDirectCommandSchema = RunsStartParamsSchema.omit({
  idempotencyKey: true,
  evalTrial: true,
  oneOff: true,
})
  .extend(guards)
  .strict();
export const OperatorRequestCommandSchema = SubmissionCommandSchema.omit({ coordinator: true }).extend(guards);
const failure = z.object({ code: z.string(), recovery: z.literal("reconcile") });
const direct = z.discriminatedUnion("state", [
  z.strictObject({ state: z.literal("prepared"), admissionId: id }),
  z.strictObject({ state: z.literal("accepted"), admissionId: id, runId: id }),
  z.strictObject({ state: z.literal("recoverable-failure"), admissionId: id, runId: id.optional(), failure }),
]);
const request = z.discriminatedUnion("state", [
  z.object({ state: z.literal("prepared"), admissionId: id, requestId: id }),
  z.object({ state: z.literal("accepted"), admissionId: id, requestId: id, runId: id }),
  z.object({ state: z.literal("recoverable-failure"), admissionId: id, requestId: id, runId: id.optional(), failure }),
]);
const retried = <T extends z.ZodType>(result: T) =>
  z.discriminatedUnion("state", [
    z.object({ state: z.literal("resolved"), operationId: id, replayed: z.boolean(), result }),
    z.object({ state: z.literal("in-progress"), operationId: id, recovery: z.literal("inspect-or-retry") }),
  ]);
/**
 * Characters in an operator answer. An agent question's encoded answer may be longer
 * (`ELICITATION_LIMITS.answer`); such an answer is given in the app (#1133).
 */
export const OPERATOR_ANSWER_CHARS = 16384;
/**
 * The server-issued revision of a pending input as it was shown (#474): `inputs.list`'s
 * `OpenInputView.presentationRevision` and an `operator.page` input row's. Opaque. A durable
 * `operator.answer` that carries it is refused with `INPUT_STALE` unless it still names the
 * request as it is now, checked under the run's writer lease immediately before the answer is
 * recorded. A guard, never authority.
 */
export const PresentationRevisionSchema = z.string().min(1).max(200);
const decision = z.discriminatedUnion("lifetime", [
  z.strictObject({
    lifetime: z.literal("durable"),
    runId: id,
    stepRunId: id,
    requestId: id,
    optionId: z.string().min(1).max(OPERATOR_ANSWER_CHARS),
    note: z.string().max(16384).optional(),
    resume: z.literal(false),
    presentationRevision: PresentationRevisionSchema.optional(),
  }),
  z.strictObject({
    lifetime: z.literal("live"),
    live: LiveDecisionTargetSchema.strict(),
    optionId: z.string().min(1).max(OPERATOR_ANSWER_CHARS),
    note: z.string().max(16384).optional(),
  }),
]);
/**
 * What a keyed `operator.answer` or `operator.cancel` did (#474), as its retry journal receipt
 * keeps it. `recorded`: the durable answer is in the run's log (the run is not resumed).
 * `cancelled`: the run's log has the `run.cancelled` this command recorded (its operation id is
 * on the event). `requested`: the cancellation was delivered to a run being driven, and the run
 * had not ended when the command finished. `ended`: the first attempt found the run already
 * ended (`status` says how), or it ended by something else while this command was applied, so
 * this command did not end it. `unknown`: a retry after an interrupted attempt found the run
 * ended without this command's marker; whether that attempt had any effect cannot be read from
 * the log, so no outcome is inferred and nothing is cancelled again.
 */
export const OperatorCommandOutcomeSchema = z.object({
  runId: id,
  requestId: id.optional(),
  outcome: z.enum(["recorded", "cancelled", "requested", "ended", "unknown"]),
  status: z.string().min(1).max(100).optional(),
});
export type OperatorCommandOutcome = z.infer<typeof OperatorCommandOutcomeSchema>;
/**
 * The answer and cancel receipt. Without a retry key it is `runId`, `requestId` and `asOf`, as
 * before 2.125. With one it adds the journal `operationId`, whether it is a `replayed` receipt,
 * and the `outcome` (and `status`) above.
 */
const receipt = z.object({
  runId: id,
  requestId: id.optional(),
  asOf: z.iso.datetime(),
  operationId: id.optional(),
  replayed: z.boolean().optional(),
  outcome: OperatorCommandOutcomeSchema.shape.outcome.optional(),
  status: OperatorCommandOutcomeSchema.shape.status,
});
/** A command's lookup by the client's retry key (#474). Never claims, writes, repairs or resumes. */
export const OperatorCommandStatusParamsSchema = z.strictObject({
  target,
  command: z.enum(["answer", "cancel"]),
  idempotencyKey: RetryKeySchema,
});
export const OperatorCommandStatusResultSchema = z.discriminatedUnion("state", [
  /** No claim under this key and command for this principal and workspace, at this moment. */
  z.object({ state: z.literal("absent"), asOf: z.iso.datetime() }),
  /** Claimed, with no recorded outcome: still running, interrupted, or refused when applied. */
  z.object({
    state: z.literal("in-progress"),
    operationId: id,
    recovery: z.literal("inspect-or-retry"),
    asOf: z.iso.datetime(),
  }),
  z.object({
    state: z.literal("resolved"),
    operationId: id,
    result: OperatorCommandOutcomeSchema,
    asOf: z.iso.datetime(),
  }),
]);
const lookup = z.strictObject({ target, operationId: AdmissionsGetParamsSchema.shape.operationId });
const continuationLookup = z.strictObject({
  target,
  continuationId: ContinuationsGetParamsSchema.shape.continuationId,
});
// Request first: stripping a request result through the direct shape would lose requestId.
const admitted = retried(z.union([request, direct]));
export const OperatorMutationContracts = {
  "operator.submitRequest": {
    params: z.strictObject({ target, command: OperatorRequestCommandSchema, retry }),
    result: retried(request),
  },
  "operator.admitRun": {
    params: z.strictObject({ target, command: OperatorDirectCommandSchema, retry }),
    result: retried(direct),
  },
  "operator.admission": { params: lookup, result: admitted },
  "operator.reconcileAdmission": { params: lookup, result: admitted },
  "operator.cancel": {
    params: z.strictObject({ target, runId: id, reason: z.string().max(2000).optional(), retry: retry.optional() }),
    result: receipt,
  },
  "operator.answer": { params: z.strictObject({ target, decision, retry: retry.optional() }), result: receipt },
  "operator.commandStatus": { params: OperatorCommandStatusParamsSchema, result: OperatorCommandStatusResultSchema },
  "operator.continueRun": {
    params: z.strictObject({ target, command: ContinuationCommandSchema, retry }),
    result: RunsContinueResultSchema,
  },
  "operator.continuation": { params: continuationLookup, result: ContinuationReceiptSchema },
  "operator.reconcileContinuation": { params: continuationLookup, result: ContinuationReceiptSchema },
  "operator.revise": {
    params: z.strictObject({ target, command: RevisionCommandSchema, retry }),
    result: RevisionResultSchema,
  },
} as const;
export type OperatorMutationName = keyof typeof OperatorMutationContracts;
export type OperatorMutationParams<N extends OperatorMutationName> = z.infer<
  (typeof OperatorMutationContracts)[N]["params"]
>;
export type OperatorMutationResult<N extends OperatorMutationName> = z.infer<
  (typeof OperatorMutationContracts)[N]["result"]
>;
