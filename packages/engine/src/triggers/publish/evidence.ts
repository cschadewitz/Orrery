/**
 * What a finished address-feedback run recorded, as publication reads it (#1852, experimental flag
 * `feedback-triggers`; design 8 and 9.3): the `report` node's artifact and the `candidate` node's,
 * mapped onto `FeedbackRunEvidence`.
 *
 * Read from the run's artifacts only, and only those this run produced. Fails closed:
 *
 * - No report from this run, or one that is not for the batch (another batch id or head), or that
 *   does not parse: `undefined`, and nothing is published.
 * - No candidate artifact, one for another batch, run or parent, or a report whose verification
 *   did not pass: no candidate. The reason the candidate node gave, when it gave one, is kept.
 *
 * - Verify receipts: each entry of the report's `verify` list names the `feedback-verify` artifact
 *   the verify step recorded for that vector (B10's `FeedbackVerifyCheck`: the exact argv, the
 *   tree the verify checkout held just before the command and once it exited, the exit code). It
 *   maps to one receipt for the gates (`FeedbackVerifyReceipt`: `argv`, `tree`, `exitCode`) only
 *   when that artifact is this run's, of that kind, named for the entry's vector, parses, gives the
 *   report's exit code, and its tree did not change while the command ran. Anything else maps to a
 *   receipt that matches no approved check, so the gate holds the push (`verify-failed`): a check
 *   is never assumed to be the configured one, nor to have run on the candidate. This reads what
 *   the run recorded; it does not by itself establish who produced it (the verify step's trusted
 *   command grant does, B3/B10).
 * - Provisional: a receipt or candidate of the checkout path says `assurance: "provisional"`
 *   (candidate `v: 2`): its verify ran in a writable checkout whose ignored inputs are not bound,
 *   so a passing check is not proof of what it read. One with no mark (the earlier `v: 1` shape)
 *   is no better. Either is read, and the evidence says `inputsBound: false`, which the gates hold
 *   as `verify-provisional` (an explicit refusal, with an Attention item, never a push). A mark
 *   this reader does not know does not parse: no receipt, or no candidate.
 * - Input-bound (#2150), only from the bound verify path's own steps (`steps`): a receipt maps
 *   with `assurance: "input-bound"` and its inputs' digest only when it says so with its inputs,
 *   on its tree, and was recorded by the run's one completed `verify` step of node type
 *   `custom:feedback-commands` (not reused from another run), which lists it among its results and
 *   whose own result says `input-bound` with exactly those inputs. The evidence says
 *   `inputsBound: true` only when every receipt maps so and the candidate says `input-bound` on
 *   that tree, recorded by a completed `custom:feedback-candidate` step that ran here. An artifact
 *   anything else recorded, a mark on the receipt alone, or no `steps` at all: not bound.
 *
 * A step that ran again records a new version of its artifact; the latest version counts.
 */
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { FeedbackEventKindSchema, type Artifact, type FeedbackBatch, type StepRun } from "@orrery/core";
import {
  FEEDBACK_REPORT_KIND,
  FEEDBACK_VERIFY_KIND,
  FEEDBACK_VERIFY_NODE,
  feedbackVerifyReceiptName,
} from "../address-feedback.js";
import {
  FEEDBACK_BOUND_VERIFY_ASSURANCE,
  FEEDBACK_CANDIDATE_KIND,
  FEEDBACK_VERIFY_ASSURANCE,
  FeedbackVerifyInputsSchema,
  type FeedbackVerifyInputs,
} from "../address-feedback-candidate.js";
import type { FeedbackRunEvidence } from "./publication.js";

const ObjectId = z.string().regex(/^[0-9a-f]{40}([0-9a-f]{24})?$/);

const ReportSchema = z.object({
  v: z.literal(1),
  batchId: z.string(),
  headSha: ObjectId,
  items: z.array(
    z.object({
      kind: FeedbackEventKindSchema,
      nativeId: z.number().int().positive(),
      status: z.enum(["addressed", "unaddressed", "needs-decision"]),
      note: z.string(),
    }),
  ),
  /** One entry per verify vector that ran, in vector order: the receipt artifact it names. */
  verify: z.array(
    z.object({
      index: z.number().int().nonnegative(),
      artifactId: z.string().min(1),
      name: z.string(),
      exitCode: z.number().int(),
    }),
  ),
  verifyPassed: z.boolean(),
});

/** A verify receipt's data (`FeedbackVerifyCheck` in `address-feedback-candidate.ts`). */
const VerifyCheckSchema = z.object({
  argv: z.array(z.string()).min(1),
  tree: ObjectId,
  treeAfter: ObjectId.nullable(),
  exitCode: z.number().int(),
  /** Absent on the earlier receipt shape; `provisional` or absent is not bound. */
  assurance: z.enum([FEEDBACK_VERIFY_ASSURANCE, FEEDBACK_BOUND_VERIFY_ASSURANCE]).optional(),
  inputs: FeedbackVerifyInputsSchema.optional(),
});

const CandidateFields = {
  batchId: z.string(),
  runId: z.string(),
  parent: ObjectId,
  candidate: ObjectId.nullable(),
  reason: z.enum(["no-candidate", "verify-failed", "candidate-mismatch"]).optional(),
};
/** `v: 2` (B10): marked `provisional` or `input-bound` (#2150). `v: 1`: the earlier shape, unmarked, not bound. */
const CandidateSchema = z.discriminatedUnion("v", [
  z.object({ v: z.literal(1), ...CandidateFields }),
  z.object({
    v: z.literal(2),
    ...CandidateFields,
    tree: ObjectId.optional(),
    assurance: z.enum([FEEDBACK_VERIFY_ASSURANCE, FEEDBACK_BOUND_VERIFY_ASSURANCE]),
  }),
]);

type RunArtifact = Pick<Artifact, "id" | "name" | "kind" | "data" | "producedBy" | "version" | "createdAt">;
type RunStep = Pick<StepRun, "id" | "nodeId" | "nodeType" | "status" | "result" | "reusedFrom">;

/** The step that recorded `artifact`, when it completed here as a step of `nodeType` (and `nodeId`, if given). */
function recordedBy(
  steps: readonly RunStep[],
  artifact: RunArtifact,
  nodeType: string,
  nodeId?: string,
): RunStep | undefined {
  const step = steps.find((s) => s.id === artifact.producedBy.stepRunId);
  if (
    !step ||
    step.status !== "completed" ||
    step.reusedFrom !== undefined ||
    step.nodeType !== nodeType ||
    (nodeId !== undefined && step.nodeId !== nodeId) ||
    !step.result?.artifactIds.includes(artifact.id)
  )
    return undefined;
  return step;
}

/** The bound verify step's own inputs: the run's one completed `verify` step says `input-bound` with them. */
function boundInputsOf(steps: readonly RunStep[]): { step: RunStep; inputs: FeedbackVerifyInputs } | undefined {
  const done = steps.filter((s) => s.nodeId === FEEDBACK_VERIFY_NODE && s.status === "completed");
  const step = done.length === 1 ? done[0]! : undefined;
  if (!step || step.nodeType !== "custom:feedback-commands" || step.reusedFrom !== undefined) return undefined;
  if (step.result?.data["assurance"] !== FEEDBACK_BOUND_VERIFY_ASSURANCE) return undefined;
  const inputs = FeedbackVerifyInputsSchema.safeParse(step.result.data["inputs"]);
  return inputs.success ? { step, inputs: inputs.data } : undefined;
}

/** This run's latest artifact of `kind`. */
function latest(artifacts: Iterable<RunArtifact>, kind: string, runId: string): RunArtifact | undefined {
  let found: RunArtifact | undefined;
  for (const artifact of artifacts) {
    if (artifact.kind !== kind || artifact.producedBy.runId !== runId) continue;
    if (
      !found ||
      artifact.version > found.version ||
      (artifact.version === found.version && artifact.createdAt > found.createdAt)
    )
      found = artifact;
  }
  return found;
}

/**
 * The evidence `runId` recorded for `batch`, or `undefined` when its report is missing or not for
 * the batch. `steps` are the run's steps, which input-bound evidence must name as its producer.
 */
export function feedbackRunEvidence(
  batch: Pick<FeedbackBatch, "batchId" | "headSha">,
  runId: string,
  artifacts: Iterable<RunArtifact>,
  steps: Iterable<RunStep> = [],
): FeedbackRunEvidence | undefined {
  const all = [...artifacts];
  const runSteps = [...steps];
  const bound = boundInputsOf(runSteps);
  const report = ReportSchema.safeParse(latest(all, FEEDBACK_REPORT_KIND, runId)?.data);
  if (!report.success || report.data.batchId !== batch.batchId || report.data.headSha !== batch.headSha)
    return undefined;
  const evidence: FeedbackRunEvidence = {
    // Settled below: true only for the bound verify path's own receipts and candidate.
    inputsBound: false,
    verify: report.data.verify.map((entry, position) => {
      const unproven = { argv: [], tree: "", exitCode: entry.exitCode };
      const artifact = all.find((a) => a.id === entry.artifactId);
      if (
        !artifact ||
        entry.index !== position ||
        artifact.kind !== FEEDBACK_VERIFY_KIND ||
        artifact.name !== feedbackVerifyReceiptName(entry.index) ||
        artifact.producedBy.runId !== runId
      )
        return unproven;
      const check = VerifyCheckSchema.safeParse(artifact.data);
      if (!check.success || check.data.exitCode !== entry.exitCode || check.data.treeAfter !== check.data.tree)
        return unproven;
      const receipt = { argv: check.data.argv, tree: check.data.tree, exitCode: check.data.exitCode };
      if (
        !bound ||
        check.data.assurance !== FEEDBACK_BOUND_VERIFY_ASSURANCE ||
        !isDeepStrictEqual(check.data.inputs, bound.inputs) ||
        bound.inputs.tree !== check.data.tree ||
        recordedBy(runSteps, artifact, "custom:feedback-commands", FEEDBACK_VERIFY_NODE)?.id !== bound.step.id
      )
        return receipt;
      return { ...receipt, assurance: FEEDBACK_BOUND_VERIFY_ASSURANCE, inputs: bound.inputs.work };
    }),
    verifyLabels: report.data.verify.map((v) => v.name),
    items: report.data.items.map((item) => ({
      kind: item.kind,
      nativeId: item.nativeId,
      status: item.status,
      ...(item.note ? { note: item.note } : {}),
    })),
  };
  if (!report.data.verifyPassed) return { ...evidence, candidateReason: "verify-failed" };
  const candidateArtifact = latest(all, FEEDBACK_CANDIDATE_KIND, runId);
  const candidate = CandidateSchema.safeParse(candidateArtifact?.data);
  if (
    !candidate.success ||
    candidate.data.batchId !== batch.batchId ||
    candidate.data.runId !== runId ||
    candidate.data.parent !== batch.headSha
  )
    return { ...evidence, candidateReason: "no-candidate" };
  if (candidate.data.candidate === null)
    return { ...evidence, candidateReason: candidate.data.reason ?? "no-candidate" };
  const inputsBound =
    bound !== undefined &&
    evidence.verify.length > 0 &&
    evidence.verify.every((v) => v.assurance === FEEDBACK_BOUND_VERIFY_ASSURANCE) &&
    candidate.data.v === 2 &&
    candidate.data.assurance === FEEDBACK_BOUND_VERIFY_ASSURANCE &&
    candidate.data.tree === bound.inputs.tree &&
    recordedBy(runSteps, candidateArtifact!, "custom:feedback-candidate") !== undefined;
  return {
    ...evidence,
    inputsBound,
    candidate: { commit: candidate.data.candidate, parent: candidate.data.parent },
  };
}
