/**
 * #399 part 3: a compacted claim answers RETRY_EXPIRED through every engine path (replay, find,
 * inspect, reconcile), and only after the caller passes the same scope and grant checks a
 * retained claim gets. Nothing new is admitted under the key.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import { FileExecutionStore } from "@orrery/store";
import type { RetryContext, RetryOperation } from "../../core/src/model/admission-retry.js";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { RegisteredRetryClaims } from "../src/admission-retry.js";

const directories: string[] = [];
afterEach(async () => {
  vi.restoreAllMocks();
  for (const dir of directories.splice(0)) await rm(dir, { recursive: true, force: true });
});
const faults = {
  conflict: () => new OrreryError("RETRY_CONFLICT", "Conflict"),
  limit: () => new OrreryError("RETRY_LIMIT", "Limit"),
};
type Command = { workflowId: string; note: string };
type Result = { state: "accepted"; admissionId: string; runId: string };

async function fixture() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-retry-expired-"));
  directories.push(dir);
  const store = new FileRetryClaimStore({
    storeDir: dir,
    execution: new FileExecutionStore(dir),
    faults,
    lockTimeoutMs: 2_000,
  });
  const claims = new RegisteredRetryClaims(store, faults);
  const prepare = vi.fn(async (_command: Command, context: RetryContext): Promise<Result> => {
    await context.bind({ admissionId: "adm_1" });
    return { state: "accepted", admissionId: "adm_1", runId: "run_1" };
  });
  const op: RetryOperation<Command, Result> = {
    kind: "run.admit",
    canonicalize: (value) => value,
    prepare,
    recover: async () => ({ state: "accepted", admissionId: "adm_1", runId: "run_1" }),
  };
  return { store, claims, op: claims.register(op), prepare };
}
const allowed = vi.fn(async (_command: unknown) => {});
const alice = { principalId: "alice", workspaceId: "workspace", authorize: allowed };
const command: Command = { workflowId: "review", note: "first" };

describe.skipIf(process.platform === "win32")("a compacted retry claim", () => {
  it("answers RETRY_EXPIRED on every path, after the caller's checks", async () => {
    const { store, claims, op, prepare } = await fixture();
    const first = await claims.execute(op, command, { idempotencyKey: "k" }, alice);
    expect(first).toMatchObject({ state: "resolved", replayed: false });
    expect(await store.compact(first.operationId, { check: async () => true })).toBe("compacted");

    const expired = {
      code: "RETRY_EXPIRED",
      details: { operationId: first.operationId, admissionId: "adm_1", runId: "run_1" },
    };
    await expect(claims.execute(op, command, { idempotencyKey: "k" }, alice)).rejects.toMatchObject(expired);
    await expect(claims.find("run.admit", "k", alice)).rejects.toMatchObject(expired);
    await expect(claims.inspect(first.operationId, alice)).rejects.toMatchObject(expired);
    await expect(claims.reconcile(first.operationId, alice)).rejects.toMatchObject(expired);
    expect(await claims.operationKind(first.operationId, alice)).toBe("run.admit");
    // Authorized against what the tombstone kept.
    expect(allowed).toHaveBeenCalledWith({ workflowId: "review" });
    // A different command under the key still conflicts; nothing new was ever prepared.
    await expect(
      claims.execute(op, { ...command, note: "other" }, { idempotencyKey: "k" }, alice),
    ).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    expect(prepare).toHaveBeenCalledTimes(1);
  });

  it("tells another principal nothing, and keeps a refused grant's own answer", async () => {
    const { store, claims, op } = await fixture();
    const first = await claims.execute(op, command, { idempotencyKey: "k" }, alice);
    await store.compact(first.operationId, { check: async () => true });
    const bob = { ...alice, principalId: "bob" };
    await expect(claims.inspect(first.operationId, bob)).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(claims.operationKind(first.operationId, bob)).rejects.toMatchObject({ code: "RUN_STATE" });
    const revoked = {
      ...alice,
      authorize: async () => {
        throw new OrreryError("AUTH_FORBIDDEN", "Forbidden");
      },
    };
    await expect(claims.inspect(first.operationId, revoked)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    await expect(claims.find("run.admit", "k", revoked)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });
});
