/**
 * Consolidation's record (#1402, experimental flag `project-memory`; ADR 0012): the evidence of a
 * request, read from its program run and every run below it, for `memoryEvidence` to bound.
 */
import {
  MEMORY_EVIDENCE_TYPES,
  memoryEvidence,
  type MemoryEvidenceResult,
  type OrreryEvent,
  type Request,
} from "@orrery/core";
import type { Stores } from "@orrery/store";

/** At most this many runs of one request are read; deeper than any real request. */
export const MEMORY_EVIDENCE_MAX_RUNS = 500;

export interface RequestEvidence {
  readonly request: Request;
  /** The program run and every run below it that was read, in the order read. */
  readonly runIds: readonly string[];
  readonly evidence: MemoryEvidenceResult;
}

/**
 * The evidence of request `requestId`: the request and the events `memoryEvidence` reads from its
 * program run and every child run spawned below it. `undefined` for a request Orrery does not have,
 * or one no run was started for.
 */
export async function requestEvidence(
  stores: Pick<Stores, "events" | "requests">,
  requestId: string,
  options: {
    readonly maxChars?: number;
    /** The person the request's run works for (`MemoryService.consolidationReader`), when one. */
    readonly requestBy?: string | undefined;
  } = {},
): Promise<RequestEvidence | undefined> {
  const request = await stores.requests.get(requestId);
  if (!request?.programRunId) return undefined;
  const types: OrreryEvent["type"][] = ["child.spawned", ...MEMORY_EVIDENCE_TYPES];
  const runIds: string[] = [];
  const seen = new Set<string>([request.programRunId]);
  const queue = [request.programRunId];
  const events: OrreryEvent[] = [];
  while (queue.length && runIds.length < MEMORY_EVIDENCE_MAX_RUNS) {
    const runId = queue.shift()!;
    runIds.push(runId);
    for (const event of await stores.events.readTypes(runId, types)) {
      if (event.type !== "child.spawned") {
        events.push(event);
        continue;
      }
      const child = event.payload.childRunId;
      if (!seen.has(child)) {
        seen.add(child);
        queue.push(child);
      }
    }
  }
  return {
    request,
    runIds,
    evidence: memoryEvidence(
      { request, requestBy: options.requestBy, events },
      options.maxChars !== undefined ? { maxChars: options.maxChars } : {},
    ),
  };
}
