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
 *
 * A step that ran again records a new version of its artifact; the latest version counts.
 */
import { z } from "zod";
import { FeedbackEventKindSchema, type Artifact, type FeedbackBatch } from "@orrery/core";
import { FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND, feedbackVerifyReceiptName } from "../address-feedback.js";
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
});

const CandidateSchema = z.object({
  v: z.literal(1),
  batchId: z.string(),
  runId: z.string(),
  parent: ObjectId,
  candidate: ObjectId.nullable(),
  reason: z.enum(["no-candidate", "verify-failed", "candidate-mismatch"]).optional(),
});

type RunArtifact = Pick<Artifact, "id" | "name" | "kind" | "data" | "producedBy" | "version" | "createdAt">;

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
      return { argv: check.data.argv, tree: check.data.tree, exitCode: check.data.exitCode };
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
