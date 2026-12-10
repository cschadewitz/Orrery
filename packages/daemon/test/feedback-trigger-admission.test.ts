// In-process admission for the feedback dispatcher (#452; incubating `feedback-triggers`, #1852):
// as the binding's trigger principal, in the daemon's workspace, with the head branch allowed for
// this one admission; and every answer mapped so that only a known, unclaimed refusal is final.
import { describe, expect, it, vi } from "vitest";
import { FeedbackBindingSchema, OrreryError, type FeedbackBinding, type FeedbackDispatchIntent } from "@orrery/core";
import type { DirectAdmissionAuthority, DirectAdmissionCommand } from "../../core/src/model/admission-retry.js";
import type { Authorizer } from "../src/auth/guard.js";
import { CredentialStore, issueTriggerPrincipal, triggerAdmission } from "../src/index.js";

const head = "a".repeat(40);
const batchId = `sha256:${"e".repeat(64)}`;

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
  };
  const seen: { command: DirectAdmissionCommand; key: string | undefined; authority: DirectAdmissionAuthority }[] = [];
  const admissions = {
    admitRetry: vi.fn(
      async (
        command: DirectAdmissionCommand,
        retry: { idempotencyKey?: string },
        authority: DirectAdmissionAuthority,
      ) => {
        seen.push({ command, key: retry.idempotencyKey, authority });
        await authority.authorize(command);
        return {
          state: "resolved" as const,
          operationId: "op_1",
          replayed: false,
          result: { state: "accepted" as const, admissionId: "adm_1", runId: "run_1" },
        };
      },
    ),
    find: vi.fn(async (): Promise<{ state: "absent" }> => ({ state: "absent" })),
  };
  const admit = triggerAdmission({
    workspaceId: "ws_1",
    credentials,
    authorizer: {} as Authorizer,
    admissions,
  });
  return { credentials, principal, binding, intent, admissions, seen, admit };
}

describe("triggerAdmission", () => {
  it("admits the intent's exact command under its key, as the trigger principal, allowing only its ref", async () => {
    const t = await setup();
    expect(await t.admit(t.binding, t.intent)).toEqual({
      kind: "accepted",
      operationId: "op_1",
      admissionId: "adm_1",
      runId: "run_1",
    });
    const [call] = t.seen;
    expect(call!.command).toEqual({
      workflowId: "address-feedback",
      expectedWorkflowRevision: "rev-1",
      gitRef: "refs/heads/feature/x",
      expectedGitRefObject: head,
      vars: { batchId, repositoryId: 7001, prNumber: 42 },
    });
    expect(call!.key).toBe(t.intent.idempotencyKey);
    expect(call!.authority).toMatchObject({
      workspaceId: "ws_1",
      actor: { principalId: "feedback-trigger.fb-1", credentialId: t.principal.credentialId },
      gitRefAllowance: "refs/heads/feature/x",
    });
    // The principal's own scope still decides: another workflow is not one it may start.
    await expect(call!.authority.authorize({ workflowId: "other" })).rejects.toMatchObject({
      code: "WORKFLOW_NOT_FOUND",
    });
  });

  it("refuses before asking for another workspace, repository or workflow", async () => {
    const t = await setup();
    for (const intent of [
      { ...t.intent, lane: { ...t.intent.lane, workspaceId: "ws_2" } },
      { ...t.intent, lane: { ...t.intent.lane, repositoryId: 7002 } },
      { ...t.intent, command: { ...t.intent.command, workflowId: "other" } },
    ])
      expect(await t.admit(t.binding, intent)).toEqual({ kind: "refused", reason: "admission-refused" });
    expect(await t.admit({ ...t.binding, workspaceId: "ws_2" }, t.intent)).toEqual({
      kind: "refused",
      reason: "admission-refused",
    });
    expect(t.admissions.admitRetry).not.toHaveBeenCalled();
  });

  it("asks nothing once the principal's credential is revoked, or names another principal", async () => {
    const t = await setup();
    expect(await t.admit(t.binding, { ...t.intent, principalId: "someone-else" })).toEqual({
      kind: "refused",
      reason: "principal-revoked",
    });
    await t.credentials.revoke(t.principal.credentialId);
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "refused", reason: "principal-revoked" });
    expect(t.admissions.admitRetry).not.toHaveBeenCalled();
  });

  it("maps each admission answer", async () => {
    const t = await setup();
    const answer = (result: unknown) =>
      t.admissions.admitRetry.mockResolvedValueOnce({
        state: "resolved",
        operationId: "op_1",
        replayed: true,
        result,
      } as never);
    answer({
      state: "recoverable-failure",
      admissionId: "adm_1",
      runId: "run_1",
      failure: { code: "GIT_REF_MOVED", message: "moved", recovery: "reconcile" },
    });
    expect(await t.admit(t.binding, t.intent)).toEqual({
      kind: "refused",
      reason: "head-moved",
      operationId: "op_1",
      admissionId: "adm_1",
    });
    answer({
      state: "recoverable-failure",
      admissionId: "adm_1",
      runId: "run_1",
      failure: { code: "RUN_STATE", message: "incomplete", recovery: "reconcile" },
    });
    expect(await t.admit(t.binding, t.intent)).toEqual({
      kind: "reconcile",
      operationId: "op_1",
      admissionId: "adm_1",
      runId: "run_1",
    });
    answer({ state: "fenced", admissionId: "fence_1" });
    expect(await t.admit(t.binding, t.intent)).toMatchObject({ kind: "refused", reason: "admission-refused" });
    answer({ state: "prepared", admissionId: "adm_1" });
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "pending", operationId: "op_1" });
    t.admissions.admitRetry.mockResolvedValueOnce({
      state: "in-progress",
      operationId: "op_1",
      recovery: "inspect-or-retry",
    } as never);
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "pending", operationId: "op_1" });
  });

  it("treats a thrown error as final only when nothing is claimed under the key and the refusal is known", async () => {
    const t = await setup();
    const fail = (code: string) =>
      t.admissions.admitRetry.mockRejectedValueOnce(new OrreryError(code as never, "refused"));
    fail("RETRY_CONFLICT");
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "refused", reason: "retry-conflict" });
    expect(t.admissions.find).not.toHaveBeenCalled();
    fail("WORKFLOW_INVALID");
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "refused", reason: "admission-refused" });
    fail("GIT_REF_MOVED");
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "refused", reason: "head-moved" });
    fail("STORE_WRITE");
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "pending" });
    // Claimed after all: the claim's own answer.
    fail("WORKFLOW_INVALID");
    t.admissions.find.mockResolvedValueOnce({
      state: "resolved",
      operationId: "op_1",
      replayed: true,
      result: { state: "accepted", admissionId: "adm_1", runId: "run_1" },
    } as never);
    expect(await t.admit(t.binding, t.intent)).toMatchObject({ kind: "accepted", runId: "run_1" });
    // A lookup that cannot answer is not known.
    fail("WORKFLOW_INVALID");
    t.admissions.find.mockRejectedValueOnce(new Error("unreadable"));
    expect(await t.admit(t.binding, t.intent)).toEqual({ kind: "pending" });
    // The lookup is made as the trigger principal, in the daemon's workspace.
    const authorities = t.admissions.find.mock.calls[0] as unknown as [
      string,
      { principalId: string; workspaceId: string },
    ];
    expect(authorities[0]).toBe(t.intent.idempotencyKey);
    expect(authorities[1]).toMatchObject({ principalId: "feedback-trigger.fb-1", workspaceId: "ws_1" });
  });
});
