/** The scan intake-scan-writer.ts journals, shared with the test that judges what it left. */
import type { FeedbackPayload, IntakeObservation } from "../../src/index.js";

const REPO = 2_000;
const HEAD = "c".repeat(40);

export const SCAN = [
  { repositoryId: REPO, payload: { kind: "review", nativeId: 501, state: "CHANGES_REQUESTED", body: "fix it" } },
  { repositoryId: REPO, payload: { kind: "review", nativeId: 502, state: "COMMENTED", body: "and this" } },
] as const satisfies readonly { repositoryId: number; payload: FeedbackPayload }[];

export function scanObservation(
  review: (typeof SCAN)[number],
): Omit<IntakeObservation, "contentDigest" | "payloadRef"> {
  return {
    v: 1,
    source: { provider: "github", bindingId: "b1", repositoryId: review.repositoryId },
    subject: { prNumber: 7, prNodeId: "PR_7" },
    kind: "review",
    nativeId: review.payload.nativeId,
    reviewState: review.payload.state,
    actor: { id: 101, login: "reviewer", type: "user" },
    headSha: HEAD,
    state: "accepted",
  };
}

export function scanCheckpoint() {
  return {
    repositoryId: REPO,
    bindingId: "b1",
    completedAt: "2026-12-10T00:00:00.000Z",
    prs: [{ number: 7, headSha: HEAD }],
  };
}
