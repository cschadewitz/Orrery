/**
 * Workflow rename and delete in main (#1378): a review is bound to the daemon target it was read
 * on and acted on once, and the final retained-launch check plus the change are fenced against
 * this desktop's guided submits of the same workflow.
 */
import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LaunchReview } from "../src/configuration-launch-contract.js";
import { AdmissionIntents, type IntentEncryption } from "../src/main/admission-intents.js";
import { GuidedLaunchController, type GuidedIntentConnection } from "../src/main/guided-launch.js";
import { WorkflowManage, type WorkflowManageConnection } from "../src/main/workflow-manage.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const REVISION = "a".repeat(64);
const TOKEN = "c".repeat(64);
/** A promise and the function that settles it. */
function gate() {
  let open = () => {};
  const wait = new Promise<void>((resolve) => (open = resolve));
  return { wait, open };
}
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "orca-manage-"));
  dirs.push(dir);
  const key = randomBytes(32);
  const encryption: IntentEncryption = {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: () => "gnome_libsecret",
    encryptString(value) {
      const nonce = randomBytes(12),
        c = createCipheriv("aes-256-gcm", key, nonce);
      const bytes = Buffer.concat([c.update(value, "utf8"), c.final()]);
      return Buffer.concat([nonce, c.getAuthTag(), bytes]);
    },
    decryptString(bytes) {
      const c = createDecipheriv("aes-256-gcm", key, bytes.subarray(0, 12));
      c.setAuthTag(bytes.subarray(12, 28));
      return Buffer.concat([c.update(bytes.subarray(28)), c.final()]).toString("utf8");
    },
  };
  const journal = new AdmissionIntents(join(dir, "intent.enc"), encryption);
  const target = {
    workspaceId: "00000000-0000-4000-8000-000000000001",
    instanceId: "00000000-0000-4000-8000-000000000002",
    epoch: 1,
  };
  const scope = { target: "https://daemon.example", workspaceId: target.workspaceId, principalId: "alice" };
  const params = {
    workflowId: "ai-sdlc",
    workflowVersion: "1",
    expectedWorkflowRevision: "revision",
    expectedConfigGeneration: "generation",
    vars: { task: "t" },
  };
  const review = (): LaunchReview => ({
    target,
    draftSequence: 1,
    reviewId: randomUUID(),
    reviewedAt: Date.now(),
    workflowId: "ai-sdlc",
    workflowVersion: "1",
    expectedWorkflowRevision: "revision",
    expectedConfigGeneration: "generation",
    checkout: { state: "unavailable", reason: "fixture" },
    command: { mode: "direct", params },
  });
  const send = vi.fn<GuidedIntentConnection["send"]>(async () => ({
    kind: "direct",
    receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
  }));
  const guided: GuidedIntentConnection = {
    scope,
    target,
    assertCurrent() {},
    verifyReview: vi.fn(async () => {}),
    verifyRecovery: vi.fn(async () => {}),
    send,
    settled: vi.fn(async () => false),
    recover: vi.fn(),
  };
  const controller = new GuidedLaunchController(journal, async () => guided);
  /** What the daemon is asked, and a hook to hold the change open. */
  const call = vi.fn(async (method: string, raw: unknown, _result?: unknown): Promise<unknown> => {
    const p = raw as { validateOnly?: boolean; newId?: string };
    if (method === "workflowDrafts.deleteWorkflow")
      return {
        deleted: p.validateOnly !== true,
        path: "workflows/ai-sdlc.yaml",
        sourceRevision: REVISION,
        usedBy: [],
        unchecked: [],
        drafts: 0,
      };
    return {
      renamed: p.validateOnly !== true,
      path: "workflows/ai-sdlc.yaml",
      newPath: `workflows/${p.newId}.yaml`,
      updates: [],
      unchecked: [],
      drafts: 0,
      reviewToken: TOKEN,
    };
  });
  let connection: WorkflowManageConnection = { scope, target, assertCurrent() {}, client: { call } as never };
  const manage = new WorkflowManage(async () => connection, controller);
  const mutations = () => call.mock.calls.filter(([, p]) => (p as { validateOnly?: boolean }).validateOnly !== true);
  return {
    journal,
    scope,
    target,
    review,
    send,
    controller,
    call,
    mutations,
    manage,
    switchTo(next: Partial<WorkflowManageConnection>) {
      connection = { ...connection, ...next };
    },
  };
}

describe("workflow rename and delete in main (#1378)", () => {
  it("acts once, on the reviewed target, with the daemon's reviewed guard", async () => {
    const f = fixture();
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    expect(reviewed.target).toEqual(f.target);
    expect(reviewed.pending).toEqual({ ok: true, launches: [] });
    expect(await f.manage.act(reviewed.reviewId)).toMatchObject({ done: true, result: { deleted: true } });
    expect(f.mutations()).toEqual([
      ["workflowDrafts.deleteWorkflow", { workflowId: "ai-sdlc", expectedSourceRevision: REVISION }, expect.anything()],
    ]);
    // Spent: a second act needs a new review.
    await expect(f.manage.act(reviewed.reviewId)).rejects.toThrow(/no longer current/);
    expect(f.mutations()).toHaveLength(1);

    const rename = await f.manage.review({ mode: "rename", workflowId: "ai-sdlc", newId: "pipeline" });
    await f.manage.act(rename.reviewId);
    expect(f.mutations()[1]).toEqual([
      "workflowDrafts.renameWorkflow",
      { workflowId: "ai-sdlc", newId: "pipeline", reviewToken: TOKEN },
      expect.anything(),
    ]);
  });

  it.each([
    ["another connection epoch", (f: ReturnType<typeof fixture>) => ({ target: { ...f.target, epoch: 2 } })],
    [
      "another daemon instance",
      (f: ReturnType<typeof fixture>) => ({
        target: { ...f.target, instanceId: "00000000-0000-4000-8000-000000000009" },
      }),
    ],
    [
      "another endpoint",
      (f: ReturnType<typeof fixture>) => ({ scope: { ...f.scope, target: "https://other.example" } }),
    ],
    ["another principal", (f: ReturnType<typeof fixture>) => ({ scope: { ...f.scope, principalId: "bob" } })],
  ])("refuses after a switch to %s, though it has the same workflow at the same revision", async (_, change) => {
    const f = fixture();
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    // The other target would answer the same review: only the binding can tell them apart.
    const other = vi.fn(f.call.getMockImplementation());
    f.switchTo({ ...change(f), client: { call: other } as never });
    await expect(f.manage.act(reviewed.reviewId)).rejects.toThrow(/changed since this review/);
    expect(other).not.toHaveBeenCalled();
    expect(f.mutations()).toEqual([]);
  });

  it("holds the change back on a launch retained since the review, read in main", async () => {
    const f = fixture();
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    await f.controller.submit(f.review());
    const outcome = await f.manage.act(reviewed.reviewId);
    expect(outcome).toMatchObject({ done: false, pending: { ok: true, launches: [{ workflowId: "ai-sdlc" }] } });
    expect(f.mutations()).toEqual([]);
    // Another workflow's launch, or this one's in another scope, holds nothing back.
    const scoped = await f.manage.review({ mode: "delete", workflowId: "other" });
    expect(scoped.pending).toEqual({ ok: true, launches: [] });
  });

  it("refuses a local submit of the workflow while the change is being made", async () => {
    const f = fixture();
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    const held = gate();
    const inner = f.call.getMockImplementation()!;
    f.call.mockImplementation(async (method, raw, result) => {
      if ((raw as { validateOnly?: boolean }).validateOnly !== true) await held.wait;
      return inner(method, raw, result);
    });
    const acting = f.manage.act(reviewed.reviewId);
    await settle();
    expect(f.mutations()).toHaveLength(1);
    await expect(f.controller.submit(f.review())).rejects.toThrow(/being renamed or deleted/);
    held.open();
    await expect(acting).resolves.toMatchObject({ done: true });
    expect(f.send).not.toHaveBeenCalled();
    expect(await f.journal.guidedList(f.scope)).toEqual([]);
  });

  it("refuses the change while a local submit of the workflow is in flight", async () => {
    const f = fixture();
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    const held = gate();
    f.send.mockImplementationOnce(async () => {
      await held.wait;
      return {
        kind: "direct",
        receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
      };
    });
    const submitting = f.controller.submit(f.review());
    await settle();
    await expect(f.manage.act(reviewed.reviewId)).rejects.toThrow(/being submitted/);
    held.open();
    await submitting;
    expect(f.mutations()).toEqual([]);
    // Once sent it is a retained launch, which a new review shows.
    const again = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    expect(again.pending).toMatchObject({ ok: true, launches: [{ workflowId: "ai-sdlc" }] });
  });

  it("fails closed when the retained launches cannot be read", async () => {
    const f = fixture();
    vi.spyOn(f.journal, "guidedList").mockRejectedValue(new Error("Keyring locked"));
    const reviewed = await f.manage.review({ mode: "delete", workflowId: "ai-sdlc" });
    expect(reviewed.pending).toMatchObject({ ok: false, message: expect.stringMatching(/Keyring locked/) });
    await expect(f.manage.act(reviewed.reviewId)).rejects.toThrow(/Keyring locked/);
    expect(f.mutations()).toEqual([]);
  });
});
