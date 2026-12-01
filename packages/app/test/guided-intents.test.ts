import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LaunchResponse, LaunchReview } from "../src/configuration-launch-contract.js";
import { AdmissionIntents, type IntentEncryption, type IntentRecord } from "../src/main/admission-intents.js";
import { GuidedLaunchController, type GuidedIntentConnection } from "../src/main/guided-launch.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function fixture(mode: "direct" | "request" = "direct") {
  const dir = mkdtempSync(join(tmpdir(), "orca-guided-"));
  dirs.push(dir);
  const path = join(dir, "intent.enc"),
    key = randomBytes(32);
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
  const journal = new AdmissionIntents(path, encryption);
  const target = {
    workspaceId: "00000000-0000-4000-8000-000000000001",
    instanceId: "00000000-0000-4000-8000-000000000002",
    epoch: 1,
  };
  const scope = { target: "https://daemon.example", workspaceId: target.workspaceId, principalId: "alice" };
  const params = {
    workflowId: "sample",
    workflowVersion: "1",
    expectedWorkflowRevision: "revision",
    expectedConfigGeneration: "generation",
    vars: { count: 0, enabled: false, note: "", nullable: null, task: "private task needle" },
  };
  const review: LaunchReview = {
    target,
    draftSequence: 1,
    reviewId: randomUUID(),
    workflowId: "sample",
    workflowVersion: "1",
    expectedWorkflowRevision: "revision",
    expectedConfigGeneration: "generation",
    checkout: { state: "unavailable", reason: "fixture" },
    command:
      mode === "direct"
        ? { mode, params }
        : { mode, params: { ...params, title: "task", body: "private Request body needle" } },
  };
  const send = vi.fn<GuidedIntentConnection["send"]>(async () =>
    mode === "direct"
      ? {
          kind: "direct",
          receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
        }
      : {
          kind: "request",
          receipt: { state: "accepted", admissionId: "admission", requestId: "request", runId: "run" },
        },
  );
  const verifyRecovery = vi.fn(async () => {});
  const settled = vi.fn<GuidedIntentConnection["settled"]>(async () => false);
  const connection: GuidedIntentConnection = {
    scope,
    target,
    assertCurrent() {},
    verifyReview: vi.fn(async () => {}),
    verifyRecovery,
    send,
    settled,
    recover: vi.fn<GuidedIntentConnection["recover"]>(async () => ({
      kind: "retry",
      receipt: { state: "in-progress", operationId: "operation", recovery: "inspect-or-retry" },
    })),
  };
  const controller = new GuidedLaunchController(journal, async () => connection);
  return { path, encryption, journal, target, scope, review, send, settled, connection, controller, verifyRecovery };
}
describe("protected guided intent recovery", () => {
  it.each(["direct", "request"] as const)(
    "persists exact %s command before send and retains the distinct receipt",
    async (mode) => {
      const f = fixture(mode);
      f.send.mockImplementationOnce(async () => {
        expect(existsSync(f.path)).toBe(true);
        const record = f.journal.guided(f.scope, f.journal.guidedList(f.scope)[0]!.intentId);
        expect(record.guided!.review.command).toEqual(f.review.command);
        return mode === "direct"
          ? {
              kind: "direct",
              receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
            }
          : {
              kind: "request",
              receipt: { state: "accepted", admissionId: "admission", requestId: "request", runId: "run" },
            };
      });
      const result = await f.controller.submit(f.review);
      expect(result.response.kind).toBe(mode);
      expect(result.intent.admissionId).toBe("admission");
      expect(result.intent.operationId).toBe(mode === "direct" ? "operation" : undefined);
      const restored = new AdmissionIntents(f.path, f.encryption);
      expect(restored.guided(f.scope, result.intent.intentId).guided!.review.command).toEqual(f.review.command);
      for (const needle of ["private task needle", "private Request body needle", f.scope.principalId])
        expect(readFileSync(f.path).toString()).not.toContain(needle);
      expect(JSON.stringify(result.intent)).not.toContain("needle");
    },
  );
  it("lost acknowledgement and restart recovery retain the same key and frozen guards", async () => {
    const f = fixture();
    f.send.mockRejectedValueOnce(new Error("response lost"));
    await expect(f.controller.submit(f.review)).rejects.toThrow("response lost");
    const id = f.journal.guidedList(f.scope)[0]!.intentId,
      original = f.journal.guided(f.scope, id);
    const recovered = new GuidedLaunchController(new AdmissionIntents(f.path, f.encryption), async () => f.connection);
    f.connection.recover = vi.fn<GuidedIntentConnection["recover"]>(async (record) => {
      expect(record.idempotencyKey).toBe(original.idempotencyKey);
      expect(record.guided!.review).toEqual(original.guided!.review);
      return {
        kind: "retry",
        receipt: {
          state: "resolved",
          operationId: "operation",
          replayed: true,
          result: { state: "accepted", admissionId: "admission", runId: "run" },
        },
      };
    });
    const response = await recovered.recover(id, "reconcile");
    expect(response).toEqual({
      kind: "retry",
      receipt: {
        state: "resolved",
        operationId: "operation",
        replayed: true,
        result: { state: "accepted", admissionId: "admission", runId: "run" },
      },
    });
    expect(f.verifyRecovery).toHaveBeenCalled();
  });
  it("concurrent clicks share one local send and changed commands do not create new intent", async () => {
    const f = fixture();
    let release!: (value: LaunchResponse) => void;
    f.send.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = resolve;
        }),
    );
    const first = f.controller.submit(f.review),
      second = f.controller.submit(f.review);
    await vi.waitFor(() => expect(f.send).toHaveBeenCalledTimes(1));
    release({ kind: "direct", receipt: { state: "prepared", operationId: "operation", admissionId: "admission" } });
    expect(await first).toEqual(await second);
    const changed = structuredClone(f.review);
    changed.command.params.vars = { task: "changed" };
    await expect(f.controller.submit(changed)).rejects.toThrow("retained command changed");
    expect(f.send).toHaveBeenCalledTimes(1);
  });
  describe("release of a launch whose run ended (#1019)", () => {
    /** A fresh review of the same command: a new id and sequence, as Launch work makes one. */
    const next = (review: LaunchReview): LaunchReview => ({
      ...review,
      draftSequence: review.draftSequence + 1,
      reviewId: randomUUID(),
    });

    it("asks the daemon about the held launch, and sends new work only once it confirms the run ended", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("retained command changed");
      const asked = f.settled.mock.calls[0]![0];
      expect(asked.id).toBe(first.intent.intentId);
      expect(asked.guided!.operationId).toBe("operation");
      f.settled.mockResolvedValueOnce(true);
      const second = await f.controller.submit(next(f.review));
      expect(second.intent.intentId).not.toBe(first.intent.intentId);
      expect(f.send).toHaveBeenCalledTimes(2);
      expect(f.send.mock.calls[1]![0].idempotencyKey).not.toBe(f.send.mock.calls[0]![0].idempotencyKey);
      expect(f.journal.guidedList(f.scope).map((r) => r.intentId)).toEqual([second.intent.intentId]);
    });

    it("never asks about the same command: that launch is reused, not released", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      f.settled.mockResolvedValue(true);
      expect((await f.controller.submit(f.review)).intent.intentId).toBe(first.intent.intentId);
      expect(f.settled).not.toHaveBeenCalled();
    });

    it("releases nothing when the held launch changed while the daemon was asked", async () => {
      const f = fixture();
      await f.controller.submit(f.review);
      f.settled.mockImplementationOnce(async (held) => {
        // A recovery elsewhere recorded another receipt meanwhile.
        f.journal.recordGuidedReceipt(f.scope, held.id, { admissionId: "admission" });
        const records = JSON.parse(f.encryption.decryptString(readFileSync(f.path))) as IntentRecord[];
        records[0]!.guided!.operationId = "operation-2";
        writeFileSync(f.path, f.encryption.encryptString(JSON.stringify(records)));
        return true;
      });
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("retained intent changed");
      expect(f.journal.guidedList(f.scope)).toHaveLength(1);
      expect(f.send).toHaveBeenCalledTimes(1);
    });

    it("refuses to abandon the held launch while its end is being confirmed", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      let answer!: (settled: boolean) => void;
      f.settled.mockImplementationOnce(() => new Promise((r) => (answer = r)));
      const relaunch = f.controller.submit(next(f.review));
      await vi.waitFor(() => expect(f.settled).toHaveBeenCalled());
      const confirm = vi.fn(async () => true);
      await expect(f.controller.abandon(first.intent.intentId, confirm)).rejects.toThrow("pending original intent");
      expect(confirm).not.toHaveBeenCalled();
      answer(false);
      await expect(relaunch).rejects.toThrow("retained command changed");
      expect(f.journal.guidedList(f.scope).map((r) => r.intentId)).toEqual([first.intent.intentId]);
    });

    it("writes nothing when the connection moved while the daemon was asked", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      let moved = false;
      f.connection.assertCurrent = () => {
        if (moved) throw new Error("stale connection");
      };
      f.settled.mockImplementationOnce(async () => {
        moved = true;
        return false;
      });
      // Refused by the connection check before any local write, not later by the journal or the send.
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("stale connection");
      expect(f.journal.guidedList(f.scope).map((r) => r.intentId)).toEqual([first.intent.intentId]);
      expect(f.send).toHaveBeenCalledTimes(1);
    });

    it("writes nothing when the journal generation moved while the daemon was asked", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      // Another workflow's retained launch, abandoned while this attempt waits on the daemon.
      const other = {
        ...f.review,
        workflowId: "other",
        command: { ...f.review.command, params: { ...f.review.command.params, workflowId: "other" } },
      } as LaunchReview;
      const otherLaunch = await f.controller.submit(other);
      f.settled.mockImplementationOnce(async () => {
        await f.controller.abandon(otherLaunch.intent.intentId, async () => true);
        return true;
      });
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("changed while review was pending");
      expect(f.journal.guidedList(f.scope).map((r) => r.intentId)).toEqual([first.intent.intentId]);
      expect(f.send).toHaveBeenCalledTimes(2);
    });

    it("refuses a review whose launch was settled, by its id or its command, across a restart", async () => {
      const f = fixture();
      await f.controller.submit(f.review);
      f.settled.mockResolvedValue(true);
      const second = next(f.review);
      await f.controller.submit(second);
      const restarted = new GuidedLaunchController(
        new AdmissionIntents(f.path, f.encryption),
        async () => f.connection,
      );
      await expect(restarted.submit(f.review)).rejects.toThrow("already launched");
      // The same review id with anything changed is the same review, not new work.
      await expect(restarted.submit({ ...f.review, draftSequence: 7 })).rejects.toThrow("already launched");
      expect(f.send).toHaveBeenCalledTimes(2);
    });

    it("releases nothing for a review without a fresh-review id", async () => {
      const f = fixture();
      await f.controller.submit(f.review);
      f.settled.mockResolvedValue(true);
      const { reviewId: _, ...unidentified } = next(f.review);
      await expect(f.controller.submit(unidentified as LaunchReview)).rejects.toThrow("retained command changed");
      expect(f.settled).not.toHaveBeenCalled();
      expect(f.send).toHaveBeenCalledTimes(1);
    });

    it("remembers the newest 100 settled launches and forgets older ones", async () => {
      const f = fixture();
      f.settled.mockResolvedValue(true);
      const reviews = [f.review];
      await f.controller.submit(f.review);
      for (let i = 0; i < 101; i++) {
        const review = next(reviews.at(-1)!);
        reviews.push(review);
        await f.controller.submit(review);
      }
      // 102 launches: the last is retained, the 100 before it settled and remembered, the first forgotten.
      const rows = JSON.parse(f.encryption.decryptString(readFileSync(f.path))) as IntentRecord[];
      expect(rows.filter((r) => r.state === "retained")).toHaveLength(1);
      expect(rows.filter((r) => r.state === "settled")).toHaveLength(100);
      await expect(f.controller.submit(reviews[1]!)).rejects.toThrow("already launched");
      expect(f.journal.heldOtherGuided(f.scope, reviews[0]!)).toBeDefined();
    });

    it("does not ask about a launch whose send is still pending here", async () => {
      const f = fixture();
      let release!: (value: LaunchResponse) => void;
      f.send.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
      const first = f.controller.submit(f.review);
      await vi.waitFor(() => expect(f.send).toHaveBeenCalledTimes(1));
      f.settled.mockResolvedValue(true);
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("retained command changed");
      expect(f.settled).not.toHaveBeenCalled();
      release({
        kind: "direct",
        receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
      });
      await first;
    });
  });
  it.each(["unavailable", "basic_text"])("refuses %s storage before networking", async (backend) => {
    const f = fixture();
    f.encryption.isEncryptionAvailable = () => backend !== "unavailable";
    f.encryption.getSelectedStorageBackend = () => backend;
    await expect(f.controller.submit(f.review)).rejects.toThrow("Secure run-intent storage is unavailable");
    expect(f.send).not.toHaveBeenCalled();
  });
  it("verifies authoritative review and original scope and fences late target replies", async () => {
    const f = fixture();
    f.connection.verifyReview = vi.fn(async () => {
      throw new Error("checkout unavailable");
    });
    await expect(f.controller.submit(f.review)).rejects.toThrow("checkout unavailable");
    expect(existsSync(f.path)).toBe(false);
    f.connection.verifyReview = async () => {};
    const record = f.journal.retainGuided(f.scope, f.review);
    expect(() => f.journal.guided({ ...f.scope, principalId: "bob" }, record.id)).toThrow("unavailable");
    let stale = false;
    f.connection.assertCurrent = () => {
      if (stale) throw new Error("stale target");
    };
    f.send.mockImplementationOnce(async () => {
      stale = true;
      return {
        kind: "direct",
        receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
      };
    });
    await expect(f.controller.submit(f.review)).rejects.toThrow("stale target");
    expect(f.journal.guided(f.scope, record.id).guided!.operationId).toBeUndefined();
  });
  it("validates nested receipt kind and protects old palette records from guided replay", async () => {
    const f = fixture();
    const old = f.journal.retain(f.scope, "other");
    expect(new AdmissionIntents(f.path, f.encryption).retain(f.scope, "other")).toEqual(old);
    const record = f.journal.retainGuided(f.scope, f.review);
    expect(() => f.journal.retain(f.scope, "sample")).toThrow("guided intent");
    expect(f.journal.list(f.scope)).toEqual([{ id: old.id, workflowId: "other" }]);
    f.connection.recover = async () => ({
      kind: "retry",
      receipt: {
        state: "resolved",
        operationId: "operation",
        replayed: true,
        result: { state: "accepted", admissionId: "admission", requestId: "unexpected-request", runId: "run" },
      },
    });
    await expect(f.controller.recover(record.id, "inspect")).rejects.toThrow();
  });
  it("launches past a journal full of abandoned records and refuses at the live cap without blaming the keychain", async () => {
    const f = fixture();
    const row = (i: number, state: IntentRecord["state"], guided: boolean): IntentRecord => ({
      ...f.scope,
      workflowId: guided ? f.review.workflowId : `workflow-${i}`,
      id: randomUUID(),
      idempotencyKey: randomUUID(),
      state,
      ...(guided ? { guided: { version: 1 as const, review: f.review, operationId: `operation-${i}` } } : {}),
    });
    const seed = (records: IntentRecord[]) =>
      writeFileSync(f.path, f.encryption.encryptString(JSON.stringify(records)), { mode: 0o600 });
    seed(Array.from({ length: 1000 }, (_, i) => row(i, "abandoned", true)));
    const { intent } = await f.controller.submit(f.review);
    const stored = JSON.parse(f.encryption.decryptString(readFileSync(f.path))) as IntentRecord[];
    expect(stored.map((r) => [r.id, r.state])).toEqual([[intent.intentId, "retained"]]);
    expect(readFileSync(f.path).toString()).not.toContain("needle");
    const restored = new AdmissionIntents(f.path, f.encryption);
    expect(restored.guided(f.scope, intent.intentId).guided!.review).toEqual(f.review);
    expect(
      await new GuidedLaunchController(restored, async () => f.connection).recover(intent.intentId, "inspect"),
    ).toMatchObject({ kind: "retry" });

    seed(Array.from({ length: 1000 }, (_, i) => row(i, "retained", false)));
    f.send.mockClear();
    const refused = await f.controller.submit(f.review).then(
      () => "",
      (error: Error) => error.message,
    );
    expect(refused).toMatch(/Too many retained run intents \(1000\)/);
    expect(refused).not.toMatch(/keychain/i);
    expect(f.send).not.toHaveBeenCalled();
  });
});
