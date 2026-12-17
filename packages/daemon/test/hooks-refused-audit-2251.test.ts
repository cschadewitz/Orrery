/**
 * A run refused at a gate is audited with the gate that refused it (#2251, from #1940): the
 * `operation` record of a `runs.start` that ends `HOOK_REFUSED` names the gate (a hook's id) and,
 * when that gate failed, its fixed failure code. Never the refusal's message or a reason a hook wrote.
 */
import { describe, expect, it } from "vitest";
import { z } from "zod";
import { OrreryError } from "@orrery/core";
import {
  Authorizer,
  bindPrincipal,
  MemoryAuditSink,
  OwnershipStore,
  UNRESTRICTED,
  type MethodContext,
  type MethodTable,
  type Principal,
  type ResourceResolver,
} from "../src/index.js";

// Synthetic: a reason a hook wrote, which no audit record may keep.
const CANARY = "SYNTHETIC-CANARY-HOOK2251-r7Tq3Wm8";

const principal: Principal = {
  id: "alice",
  kind: "credential",
  credentialId: "cred_alice_1",
  permissions: new Set(["runs.start"]),
  scope: UNRESTRICTED,
};

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => true,
};

function start(error: Error) {
  const audit = new MemoryAuditSink();
  const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit });
  const table: MethodTable = {
    "runs.start": {
      params: z.strictObject({ workflowId: z.string() }),
      handle: async () => {
        throw error;
      },
    },
  };
  const ctx = bindPrincipal({} as MethodContext, principal, { transport: "socket" });
  const call = authorizer.guard(table)["runs.start"]!.handle({ workflowId: "gated" }, ctx);
  return { audit, call };
}

describe("a run refused at run.admit is audited with its gate (#2251)", () => {
  it("names the hook that refused it", async () => {
    const { audit, call } = start(
      new OrreryError("HOOK_REFUSED", `run.admit gate deny-friday refused the run: ${CANARY}`, {
        gate: "deny-friday",
        failed: false,
        reason: CANARY,
        workflowId: "gated",
      }),
    );
    await expect(call).rejects.toMatchObject({ code: "HOOK_REFUSED" });
    expect(audit.records).toContainEqual(
      expect.objectContaining({
        event: "operation",
        operation: "runs.start",
        outcome: "failed",
        code: "HOOK_REFUSED",
        target: { workflowId: "gated", gate: "deny-friday" },
      }),
    );
    expect(JSON.stringify(audit.records)).not.toContain(CANARY);
  });

  it("names a failed gate's fixed failure code", async () => {
    const { audit, call } = start(
      new OrreryError("HOOK_REFUSED", "run.admit gate hooks failed (HOOK_GATE_THREW), which counts as a refusal", {
        gate: "hooks",
        failed: true,
        failure: "HOOK_GATE_THREW",
      }),
    );
    await expect(call).rejects.toMatchObject({ code: "HOOK_REFUSED" });
    expect(audit.records).toContainEqual(
      expect.objectContaining({
        operation: "runs.start",
        code: "HOOK_REFUSED",
        target: { workflowId: "gated", gate: "hooks", gateFailure: "HOOK_GATE_THREW" },
      }),
    );
  });

  it("adds nothing for any other failure", async () => {
    const { audit, call } = start(new OrreryError("NOT_SUPPORTED", "not here", { gate: "not-a-gate" }));
    await expect(call).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(audit.records).toContainEqual(
      expect.objectContaining({ operation: "runs.start", code: "NOT_SUPPORTED", target: { workflowId: "gated" } }),
    );
  });
});
