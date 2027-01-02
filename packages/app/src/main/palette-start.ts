/** What became of a palette start, asked by the only thing it keeps: its retry key (#2595). */
import {
  ADMISSIONS_FENCE_METHOD,
  AdmissionRetryResultSchema,
  RunsAdmitResultSchema,
  type AdmissionRetryResult,
} from "@orrery/protocol";
import { DaemonClientError } from "../client/daemon-client.js";
import { finalRefusal } from "../launch-refusal.js";
import type { IntentRecord } from "./admission-intents.js";

/** The daemon fenced the key, or refused the start for good (#2682): nothing was admitted under it, and nothing ever can be. */
export const NEVER_ADMITTED = Symbol("never admitted");
type Call = (
  method: typeof ADMISSIONS_FENCE_METHOD,
  params: Record<string, unknown>,
  result: typeof AdmissionRetryResultSchema,
) => Promise<AdmissionRetryResult>;

/**
 * Fence a retained start's key and answer the run it admitted, `NEVER_ADMITTED`, or `undefined` when its
 * admission is unresolved. A fence, not a lookup: an answer of "absent" would hold only until a request still
 * on its way arrived.
 */
export async function fencePaletteStart(
  call: Call,
  record: IntentRecord,
): Promise<string | typeof NEVER_ADMITTED | undefined> {
  let receipt: AdmissionRetryResult;
  try {
    receipt = await call(
      ADMISSIONS_FENCE_METHOD,
      {
        idempotencyKey: record.idempotencyKey,
        workflowId: record.workflowId,
        expectedScope: { principalId: record.principalId, workspaceId: record.workspaceId },
      },
      AdmissionRetryResultSchema,
    );
  } catch (error) {
    // The daemon compacted the finished admission and kept its run's id.
    if (error instanceof DaemonClientError && error.error.code === "RETRY_EXPIRED") {
      const runId = error.error.details?.["runId"];
      if (typeof runId === "string") return runId;
    }
    throw error;
  }
  if (receipt.state !== "resolved") return undefined;
  if ((receipt.result as { state?: unknown } | null)?.state === "fenced") return NEVER_ADMITTED;
  if (finalRefusal(receipt.result)) return NEVER_ADMITTED;
  const admitted = RunsAdmitResultSchema.safeParse({ ...Object(receipt.result), operationId: receipt.operationId });
  return admitted.success && admitted.data.state === "accepted" ? admitted.data.runId : undefined;
}
