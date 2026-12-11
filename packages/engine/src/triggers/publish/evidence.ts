/**
 * What a finished address-feedback run recorded, as publication reads it (#1852, incubating flag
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
 * - Verify receipts: each entry of the report's `verify` list maps to one receipt for the gates
 *   (`FeedbackVerifyReceipt`): the argv that ran and the tree it ran against, as the command step
 *   recorded them, and its exit code. An entry that does not carry its argv and tree maps to a
 *   receipt that matches no approved check, so the gate holds the push (`verify-failed`): a check
 *   is never assumed to be the configured one, nor to have run on the candidate.
 *
 * A step that ran again records a new version of its artifact; the latest version counts.
 */
import { z } from "zod";
import { FeedbackEventKindSchema, type Artifact, type FeedbackBatch } from "@orrery/core";
import { FEEDBACK_REPORT_KIND } from "../address-feedback.js";
import { FEEDBACK_CANDIDATE_KIND } from "../address-feedback-candidate.js";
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
  verify: z.array(
    z.object({
      name: z.string(),
      exitCode: z.number().int(),
      /** The argv the command step ran, and the tree of the checkout it ran against. */
      argv: z.array(z.string()).optional(),
      tree: ObjectId.optional(),
    }),
  ),
  verifyPassed: z.boolean(),
});

const CandidateSchema = z.object({
  v: z.literal(1),
  batchId: z.string(),
  runId: z.string(),
  parent: ObjectId,
  candidate: ObjectId.nullable(),
  reason: z.enum(["no-candidate", "verify-failed", "candidate-mismatch"]).optional(),
});

type RunArtifact = Pick<Artifact, "kind" | "data" | "producedBy" | "version" | "createdAt">;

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

/** The evidence `runId` recorded for `batch`, or `undefined` when its report is missing or not for the batch. */
export function feedbackRunEvidence(
  batch: Pick<FeedbackBatch, "batchId" | "headSha">,
  runId: string,
  artifacts: Iterable<RunArtifact>,
): FeedbackRunEvidence | undefined {
  const all = [...artifacts];
  const report = ReportSchema.safeParse(latest(all, FEEDBACK_REPORT_KIND, runId)?.data);
  if (!report.success || report.data.batchId !== batch.batchId || report.data.headSha !== batch.headSha)
    return undefined;
  const evidence: FeedbackRunEvidence = {
    verify: report.data.verify.map((v) => ({ argv: v.argv ?? [], tree: v.tree ?? "", exitCode: v.exitCode })),
    verifyLabels: report.data.verify.map((v) => v.name),
    items: report.data.items.map((item) => ({
      kind: item.kind,
      nativeId: item.nativeId,
      status: item.status,
      ...(item.note ? { note: item.note } : {}),
    })),
  };
  if (!report.data.verifyPassed) return { ...evidence, candidateReason: "verify-failed" };
  const candidate = CandidateSchema.safeParse(latest(all, FEEDBACK_CANDIDATE_KIND, runId)?.data);
  if (
    !candidate.success ||
    candidate.data.batchId !== batch.batchId ||
    candidate.data.runId !== runId ||
    candidate.data.parent !== batch.headSha
  )
    return { ...evidence, candidateReason: "no-candidate" };
  if (candidate.data.candidate === null)
    return { ...evidence, candidateReason: candidate.data.reason ?? "no-candidate" };
  return { ...evidence, candidate: { commit: candidate.data.candidate, parent: candidate.data.parent } };
}
