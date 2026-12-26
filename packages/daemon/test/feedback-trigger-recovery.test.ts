// The daemon side of the feedback recovery sweep (#452, #454; experimental `feedback-triggers`,
// #1852): receipts found and reconciled as the trigger principal, keys fenced, and run state read
// from the run's status and its interpreter lease.
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding, type FeedbackDispatchIntent } from "@orrery/core";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import type { Authorizer } from "../src/auth/guard.js";
import { CredentialStore, issueTriggerPrincipal, triggerRecovery } from "../src/index.js";

const status = vi.hoisted(() => ({ state: "started" }));
vi.mock("@orrery/engine", async (original) => ({
  ...(await original<typeof import("@orrery/engine")>()),
  readAdmissionExecutionStatus: async () => ({ state: status.state }),
}));

const head = "a".repeat(40);
const batchId = `sha256:${"e".repeat(64)}`;
const NOW = Date.parse("2026-12-10T12:00:00Z");
/** An interpreter lease last renewed at `renewed`, held on another host (so no pid check). */
const lease = (renewed: number) => ({
  resource: "run:run_1",
  holder: "other",
  host: "another-host",
  pid: 1,
  renewedAt: new Date(renewed).toISOString(),
  ttlMs: 30_000,
});

async function setup() {
  const credentials = new CredentialStore();
  const principal = await issueTriggerPrincipal(credentials, {
    bindingId: "fb-1",
    workflowId: "address-feedback",
    repositoryName: "acme/widgets",
  });
  const binding: FeedbackBinding = FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb-1",
    revision: 4,
    provider: "github",
    repositoryId: 7001,
    repositoryName: "acme/widgets",
    workspaceId: "ws_1",
    state: "enabled",
    reviewers: [{ id: 5001, login: "reviewer-a" }],
    tokenAccountId: 6001,
    sourceSecret: "gh-read",
    publishSecret: "gh-write",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm", "test"]],
    profileDigest: `sha256:${"d".repeat(64)}`,
    baseline: { maxPrNumber: 1, completedAt: "2026-12-10T00:00:00Z" },
    principal,
  });
  const intent: FeedbackDispatchIntent = {
    v: 1,
    batchId,
    lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
    idempotencyKey: `feedback.${batchId}`,
    principalId: principal.id,
    command: {
      workflowId: "address-feedback",
      expectedWorkflowRevision: "rev-1",
      gitRef: "refs/heads/feature/x",
      expectedGitRefObject: head,
      vars: { batchId, repositoryId: 7001, prNumber: 42 },
    },
    createdAt: "2026-12-10T12:00:00.000Z",
    receipt: { operationId: "op_1", admissionId: "adm_1", runId: "run_1" },
  };
  const bindings = new InMemoryFeedbackBindingStore();
  await bindings.create({ ...binding, revision: 1 });
  for (let r = 1; r < binding.revision; r++) await bindings.update("fb-1", r, (b) => b);
  const resolved = (result: unknown) => ({ state: "resolved", operationId: "op_1", replayed: true, result }) as never;
  const admissions = {
    find: vi.fn(async (): Promise<never> => ({ state: "absent" }) as never),
    reconcile: vi.fn(async () => resolved({ state: "accepted", admissionId: "adm_1", runId: "run_1" })),
    fence: vi.fn(async () => resolved({ state: "fenced", admissionId: "fence_op_1" })),
  };
  const run = { status: "running", lease: undefined as Record<string, unknown> | undefined };
  const orchestrator = {
    getSummary: vi.fn(async () => ({ status: run.status })),
    stores: { leases: { get: vi.fn(async () => run.lease) } },
  };
  const recovery = triggerRecovery({
    workspaceId: "ws_1",
    credentials,
    bindings,
    authorizer: {} as Authorizer,
    admissions,
    orchestrator: orchestrator as never,
    now: () => NOW,
  });
  return { credentials, principal, binding, bindings, intent, admissions, orchestrator, run, recovery, resolved };
}

beforeEach(() => {
  status.state = "started";
});

describe("triggerRecovery inspect", () => {
  it("answers absent when nothing is claimed under the key, and never reconciles then", async () => {
    const t = await setup();
    expect(await t.recovery.inspect(t.binding, t.intent)).toEqual({ kind: "absent" });
    expect(t.admissions.reconcile).not.toHaveBeenCalled();
    const [key, authorities] = t.admissions.find.mock.calls[0] as unknown as [string, { principalId: string }];
    expect(key).toBe(t.intent.idempotencyKey);
    expect(authorities.principalId).toBe("feedback-trigger.fb-1");
  });

  it("reconciles the admission found under the key, as the trigger principal with the ref allowed", async () => {
    const t = await setup();
    t.admissions.find.mockResolvedValueOnce(t.resolved({ state: "prepared", admissionId: "adm_1" }));
    expect(await t.recovery.inspect(t.binding, t.intent)).toEqual({
      kind: "accepted",
      operationId: "op_1",
      admissionId: "adm_1",
      runId: "run_1",
    });
    const [operationId, authorities] = t.admissions.reconcile.mock.calls[0] as unknown as [
      string,
      { direct(): Promise<{ gitRefAllowance?: unknown }> },
    ];
    expect(operationId).toBe("op_1");
    expect((await authorities.direct()).gitRefAllowance).toEqual({ ref: "refs/heads/feature/x", object: head });
  });

  it("re-reads the stored binding at every check: reconciling needs it enabled at the same revision", async () => {
    const t = await setup();
    await t.recovery.inspect(t.binding, t.intent);
    const [, authorities] = t.admissions.find.mock.calls[0] as unknown as [string, { check(): Promise<void> }];
    await expect(authorities.check()).resolves.toBeUndefined();
    await t.bindings.update("fb-1", 4, (b) => ({ ...b, state: "disabled" }));
    await expect(authorities.check()).rejects.toMatchObject({ code: "AUTH_INVALID" });
  });

  it("asks nothing once the principal is revoked", async () => {
    const t = await setup();
    await t.credentials.revoke(t.principal.credentialId);
    expect(await t.recovery.inspect(t.binding, t.intent)).toEqual({ kind: "refused", reason: "principal-revoked" });
    expect(await t.recovery.fence(t.binding, t.intent)).toEqual({ kind: "refused", reason: "principal-revoked" });
    expect(t.admissions.find).not.toHaveBeenCalled();
    expect(t.admissions.fence).not.toHaveBeenCalled();
  });
});

describe("triggerRecovery fence", () => {
  it("fences the key for the binding's workflow, or answers the admission that won", async () => {
    const t = await setup();
    expect(await t.recovery.fence(t.binding, t.intent)).toEqual({ kind: "fenced" });
    expect((t.admissions.fence.mock.calls[0] as unknown[]).slice(0, 2)).toEqual([
      t.intent.idempotencyKey,
      "address-feedback",
    ]);
    t.admissions.fence.mockResolvedValueOnce(t.resolved({ state: "accepted", admissionId: "adm_1", runId: "run_1" }));
    expect(await t.recovery.fence(t.binding, t.intent)).toMatchObject({ kind: "accepted", runId: "run_1" });
  });

  it("fences for a disabled binding while the stored binding names the grant, and not once it is gone", async () => {
    const t = await setup();
    const disabled = await t.bindings.update("fb-1", 4, (b) => ({ ...b, state: "disabled" }));
    await t.recovery.fence(disabled, t.intent);
    const authorities = (t.admissions.fence.mock.calls[0] as unknown[])[2] as { check(): Promise<void> };
    await expect(authorities.check()).resolves.toBeUndefined();
    await t.bindings.remove("fb-1", 5);
    await expect(authorities.check()).rejects.toMatchObject({ code: "AUTH_INVALID" });
  });
});

describe("triggerRecovery runState", () => {
  it("reads ended, waiting and leased runs", async () => {
    const t = await setup();
    for (const ended of ["completed", "failed", "cancelled"]) {
      t.run.status = ended;
      expect(await t.recovery.runState(t.binding, t.intent)).toBe("ended");
    }
    for (const waiting of ["waiting", "paused"]) {
      t.run.status = waiting;
      expect(await t.recovery.runState(t.binding, t.intent)).toBe("active");
    }
    t.run.status = "running";
    t.run.lease = lease(NOW - 1000);
    expect(await t.recovery.runState(t.binding, t.intent)).toBe("active");
  });

  it("calls a started run that nothing drives interrupted", async () => {
    const t = await setup();
    t.run.lease = lease(NOW - 60_000);
    expect(await t.recovery.runState(t.binding, t.intent)).toBe("interrupted");
    t.run.lease = undefined;
    expect(await t.recovery.runState(t.binding, t.intent)).toBe("interrupted");
  });

  it("hands an admitted run that never attached to reconciliation, which drives it", async () => {
    const t = await setup();
    status.state = "ready";
    t.admissions.find.mockResolvedValueOnce(t.resolved({ state: "accepted", admissionId: "adm_1", runId: "run_1" }));
    expect(await t.recovery.runState(t.binding, t.intent)).toBe("active");
    expect(t.admissions.reconcile).toHaveBeenCalledTimes(1);
  });

  it("is unknown when the run cannot be read or the receipt names none", async () => {
    const t = await setup();
    t.orchestrator.getSummary.mockRejectedValueOnce(new Error("unreadable"));
    expect(await t.recovery.runState(t.binding, t.intent)).toBe("unknown");
    expect(await t.recovery.runState(t.binding, { ...t.intent, receipt: { operationId: "op_1" } })).toBe("unknown");
  });
});
