/** Additive receipt schemas. Registration/capabilities require production wiring. */
import { z } from "zod";
import {
  RunCollaborationSchema,
  RunCoordinatorStatementSchema,
  RunOriginSchema,
  SubmissionCommandSchema,
} from "@orrery/core/schemas";
import { RunsStartParamsSchema } from "./control.js";
import type { DirectAdmissionResult, RetryResult, RetryOptions } from "../../core/src/model/admission-retry.js";
export const RetryKeySchema = z.string().refine((key) => {
  const bytes = new TextEncoder().encode(key).length;
  return bytes >= 1 && bytes <= 128;
}, "Retry key must contain 1–128 UTF-8 bytes");
export const RetryOptionsSchema = z.strictObject({ idempotencyKey: RetryKeySchema.optional() });
export const RetryRequestsSubmitParamsSchema = SubmissionCommandSchema.omit({ coordinator: true }).extend({
  idempotencyKey: RetryKeySchema.optional(),
});
export const AdmissionExpectedScopeSchema = z.strictObject({
  principalId: z.string().min(1).max(512),
  workspaceId: z.uuid(),
});
/** Protocol 2.6 (#883): the parent workspace, run and step a delegated run is started for. */
export const RunOriginParamsSchema = RunOriginSchema;
/**
 * Protocol 2.87 (#1893): the coordinator workspace, thread and action a caller states a run is
 * admitted through. The caller never states its `attribution`: the daemon records that.
 */
export const RunCoordinatorParamsSchema = RunCoordinatorStatementSchema;
const SensitiveVarNameSchema = z.string().min(1).max(128);
export const RunsAdmitParamsSchema = RunsStartParamsSchema.omit({ evalTrial: true, oneOff: true })
  .extend({
    expectedScope: AdmissionExpectedScopeSchema.optional(),
    idempotencyKey: RetryKeySchema.optional(),
    /** Recorded on the run (not in the audit log); the admitting principal's statement, not authority. */
    origin: RunOriginParamsSchema.optional(),
    /**
     * Protocol 2.87 (#1893, incubating flag `coordinator`): the coordinator workspace, thread and
     * action this admission comes through, recorded on the run. Listed in `hello.admitFields` as
     * `coordinator`; a caller sends it only to a daemon that lists it. A caller's statement, never
     * authority: it grants and widens nothing. The daemon's own coordinator path must state exactly the
     * thread and action it executes for and is recorded `verified`; any other caller's statement is
     * recorded `caller-reported`, and may not name this daemon's workspace.
     */
    coordinator: RunCoordinatorParamsSchema.optional(),
    /**
     * Protocol 2.102 (#376, experimental flag `peer-collaboration`): the parent daemon's collaboration
     * group for the delegated step, its workspace and its scope. Listed in `hello.admitFields` as
     * `collaboration` only by a daemon that bridges it (the flag on, a peer service and control); a
     * parent sends it only to a daemon that lists it, never by protocol minor. Recorded on the run:
     * the daemon then serves `peers.bridge.*` for that run, that group and mirrors from that workspace
     * only. A record, never a grant: the run's agents join the group by their own nodes' selection.
     */
    collaboration: RunCollaborationSchema.optional(),
    /**
     * Protocol 2.7 (#883): a named git ref (a fully qualified branch or tag) the run works from. The
     * daemon's workspace checks it before admitting and fetches it into the run's own checkout.
     */
    gitRef: z.string().min(1).max(200).optional(),
    /**
     * Protocol 2.78 (#1852): the object `gitRef` must name, a full lowercase hex object id (for an
     * annotated tag, the tag object). The admission ends with the final refusal `GIT_REF_MOVED`
     * unless the ref names exactly this object when the daemon checks it, even if it moves back
     * later. Only with `gitRef`. Listed in `hello.admitFields` as `expectedGitRefObject`.
     */
    expectedGitRefObject: z
      .string()
      .regex(/^[a-f0-9]{40,64}$/)
      .optional(),
    /**
     * Protocol 2.11 (#363): launch vars to protect as if the workflow declared them `sensitive`:
     * kept in the encrypted execution store and redacted from run views, notifications and logs.
     * Listed in `hello.admitFields` as `sensitiveVars`. A delegating daemon names its prompt
     * variable here when the task holds a value its own run protects.
     */
    sensitiveVars: z.array(SensitiveVarNameSchema).min(1).max(64).optional(),
    /**
     * Protocol 2.11 (#363): values the daemon redacts wherever they appear in the run, as it would
     * a sensitive input's value, and keeps only in the encrypted execution store. A delegating
     * daemon sends the original protected values its task holds, so each is redacted on its own
     * and not only as part of the whole task. Listed in `hello.admitFields` as `protectedValues`.
     * Strict like the rest of these params: a daemon that does not know the field refuses the
     * admission rather than admitting the task as ordinary vars.
     */
    protectedValues: z.array(z.string().min(1).max(65_536)).min(1).max(256).optional(),
  })
  .strict();
export const AdmissionsGetParamsSchema = z.strictObject({
  operationId: z.string().regex(/^retry_[a-f0-9-]{36}$/),
  /** Protocol 2.4 (#883): refuse unless the daemon is this workspace and principal. */
  expectedScope: AdmissionExpectedScopeSchema.optional(),
});
export const AdmissionsReconcileParamsSchema = AdmissionsGetParamsSchema.extend({
  /**
   * Protocol 2.5 (#357): reconcile only a receipt of this kind. The daemon reads the receipt's
   * kind before anything that could create or drive work and refuses another kind, so a client
   * finishing a checkpoint attempt can never reconcile some other admission by mistake.
   */
  kind: z.literal("run.recover").optional(),
}).strict();
export type AdmissionsReconcileParams = z.infer<typeof AdmissionsReconcileParamsSchema>;
/**
 * `admissions.find` (#883): a direct admission's receipt by its idempotency key, without
 * claiming the key. Listed in `hello.methods`, not as a capability. `absent` holds only for
 * the moment it was read: a submission still in flight may claim the key afterwards.
 */
export const AdmissionsFindParamsSchema = z.strictObject({
  idempotencyKey: RetryKeySchema,
  expectedScope: AdmissionExpectedScopeSchema.optional(),
});
export const ADMISSIONS_FIND_METHOD = "admissions.find";
/**
 * `admissions.fence` (#883): claim a direct admission's idempotency key so no later
 * `runs.admit` under it admits a run. Answers the admission already under the key, if any;
 * else a resolved receipt whose result is `{ state: "fenced" }`.
 */
export const AdmissionsFenceParamsSchema = z.strictObject({
  idempotencyKey: RetryKeySchema,
  workflowId: z.string().min(1),
  /** Required: a fence lands only in the workspace and principal the caller enrolled. */
  expectedScope: AdmissionExpectedScopeSchema,
});
export const ADMISSIONS_FENCE_METHOD = "admissions.fence";
export const RUNS_ADMIT_METHOD = "runs.admit";
export const ADMISSIONS_GET_METHOD = "admissions.get";
export const ADMISSIONS_RECONCILE_METHOD = "admissions.reconcile";
export type RunsAdmitParams = z.infer<typeof RunsAdmitParamsSchema>;
/** Successful wire receipts always expose their authorized journal reference. */
const ReceiptFields = { operationId: z.string().min(1), admissionId: z.string().min(1) };
export const RunsAdmitResultSchema = z.discriminatedUnion("state", [
  z.strictObject({ ...ReceiptFields, state: z.literal("prepared") }),
  z.strictObject({ ...ReceiptFields, state: z.literal("accepted"), runId: z.string().min(1) }),
  z.strictObject({
    ...ReceiptFields,
    state: z.literal("recoverable-failure"),
    runId: z.string().min(1).optional(),
    failure: z.strictObject({ code: z.string(), message: z.string(), recovery: z.literal("reconcile") }),
  }),
]);
export const AdmissionInProgressSchema = z.strictObject({
  state: z.literal("in-progress"),
  operationId: z.string().min(1),
  recovery: z.literal("inspect-or-retry"),
});
export type RunsAdmitResult = DirectAdmissionResult & { operationId: string };
export type AdmissionRetryResult = RetryResult<unknown>;
/** Recovery preserves the outer envelope; callers validate its nested result by retained kind. */
export const AdmissionRetryResultSchema = z.discriminatedUnion("state", [
  AdmissionInProgressSchema,
  z.strictObject({
    state: z.literal("resolved"),
    operationId: z.string().min(1),
    replayed: z.boolean(),
    result: z.unknown(),
  }),
]);

/** Called once per explicit user intent; the caller retains this object across transport retries. */
export function newAdmissionIntent(idempotencyKey: string = globalThis.crypto.randomUUID()): Readonly<RetryOptions> {
  return Object.freeze({ idempotencyKey: RetryKeySchema.parse(idempotencyKey) });
}

export const AdmissionsFindResultSchema = z.union([
  z.strictObject({ state: z.literal("absent") }),
  AdmissionRetryResultSchema,
]);
export type AdmissionsFindResult = z.infer<typeof AdmissionsFindResultSchema>;
