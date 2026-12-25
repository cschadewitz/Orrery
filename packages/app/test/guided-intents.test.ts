import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LaunchResponse, LaunchReview } from "../src/configuration-launch-contract.js";
import {
  AdmissionIntents,
  launchHistoryPath,
  type IntentEncryption,
  type IntentRecord,
} from "../src/main/admission-intents.js";
import { DaemonClientError } from "../src/client/daemon-client.js";
import { launchNotSentBridgeError } from "../src/main/launch-not-sent.js";
import { GuidedLaunchController, type GuidedIntentConnection } from "../src/main/guided-launch.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function identity(review: LaunchReview) {
  return { reviewId: review.reviewId!, reviewedAt: review.reviewedAt! };
}
/**
 * A journal operation that can be held open (#1293): with `gated`, the cipher answers through
 * Electron's asynchronous calls on Linux, and each of them waits while the gate is closed.
 */
function journalGate() {
  let open: Promise<void> = Promise.resolve();
  let release = () => {};
  return {
    wait: () => open,
    close() {
      open = new Promise((resolve) => (release = resolve));
    },
    open: () => release(),
  };
}
/** Let every promise that can settle now settle. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
function fixture(mode: "direct" | "request" = "direct", gated = false) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-guided-"));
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
  const gate = journalGate();
  if (gated)
    Object.assign(encryption, {
      isAsyncEncryptionAvailable: async () => true,
      encryptStringAsync: async (value: string) => {
        await gate.wait();
        return Buffer.concat([Buffer.from("v11"), encryption.encryptString(value)]);
      },
      decryptStringAsync: async (bytes: Buffer) => {
        await gate.wait();
        return { result: encryption.decryptString(bytes.subarray(3)), shouldReEncrypt: false };
      },
    });
  const journal = new AdmissionIntents(path, encryption, gated ? "linux" : undefined);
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
    reviewedAt: Date.now(),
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
  const recover = vi.fn<GuidedIntentConnection["recover"]>(async () => ({
    kind: "retry",
    receipt: { state: "in-progress", operationId: "operation", recovery: "inspect-or-retry" },
  }));
  const connection: GuidedIntentConnection = {
    scope,
    target,
    assertCurrent() {},
    verifyReview: vi.fn(async () => {}),
    verifyRecovery,
    send,
    settled,
    recover,
  };
  const controller = new GuidedLaunchController(journal, async () => connection);
  return {
    path,
    encryption,
    journal,
    target,
    scope,
    review,
    send,
    settled,
    connection,
    controller,
    verifyRecovery,
    recover,
    gate,
  };
}
describe("protected guided intent recovery", () => {
  it.each(["direct", "request"] as const)(
    "persists exact %s command before send and retains the distinct receipt",
    async (mode) => {
      const f = fixture(mode);
      f.send.mockImplementationOnce(async () => {
        expect(existsSync(f.path)).toBe(true);
        const record = await f.journal.guided(f.scope, (await f.journal.guidedList(f.scope))[0]!.intentId);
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
      expect((await restored.guided(f.scope, result.intent.intentId)).guided!.review.command).toEqual(f.review.command);
      for (const needle of ["private task needle", "private Request body needle", f.scope.principalId])
        expect(readFileSync(f.path).toString()).not.toContain(needle);
      expect(JSON.stringify(result.intent)).not.toContain("needle");
    },
  );
  it("lost acknowledgement and restart recovery retain the same key and frozen guards", async () => {
    const f = fixture();
    f.send.mockRejectedValueOnce(new Error("response lost"));
    await expect(f.controller.submit(f.review)).rejects.toThrow("response lost");
    const id = (await f.journal.guidedList(f.scope))[0]!.intentId,
      original = await f.journal.guided(f.scope, id);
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
    await expect(f.controller.submit(changed)).rejects.toThrow("is still held because");
    expect(f.send).toHaveBeenCalledTimes(1);
  });
  describe("a palette start that holds the workflow (#2595)", () => {
    it("is dropped once the daemon confirms it is over, and the launch is sent as new work", async () => {
      const f = fixture();
      const start = await f.journal.retain(f.scope, "sample");
      f.settled.mockResolvedValue(true);
      const { intent } = await f.controller.submit(f.review);
      expect(f.settled).toHaveBeenCalledWith(start);
      expect(await f.journal.list(f.scope)).toEqual([]);
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([intent.intentId]);
      expect(f.send.mock.calls[0]![0].idempotencyKey).not.toBe(start.idempotencyKey);
    });
    it("refuses the launch before anything is sent, and names the start, while it may still have work", async () => {
      const f = fixture();
      const start = await f.journal.retain(f.scope, "sample");
      const refusal: unknown = await f.controller.submit(f.review).catch((error: unknown) => error);
      expect(launchNotSentBridgeError(refusal)).toEqual({
        code: "LAUNCH_NOT_SENT",
        message: expect.stringContaining("from the command palette is still held because"),
        details: { held: { id: start.id, kind: "start" } },
      });
      expect(f.send).not.toHaveBeenCalled();
      expect(await f.journal.guidedList(f.scope)).toEqual([]);
      // Abandoned from the form or the palette, the same review goes.
      await f.journal.abandon(f.scope, start.id);
      expect((await f.controller.submit(f.review)).response.kind).toBe("direct");
    });
    it("is not asked about while its own send waits for an answer", async () => {
      const f = fixture();
      const start = await f.journal.retain(f.scope, "sample");
      f.journal.starting.set(start.id, 1);
      f.settled.mockResolvedValue(true);
      await expect(f.controller.submit(f.review)).rejects.toThrow("is still held because");
      expect(f.settled).not.toHaveBeenCalled();
    });
  });
  it("says that nothing was sent for every refusal before the send, and never for a failed send (#2595)", async () => {
    const f = fixture();
    f.connection.verifyReview = vi
      .fn()
      .mockRejectedValueOnce(new Error("The checkout moved."))
      .mockRejectedValueOnce(new DaemonClientError({ code: "INTERNAL", message: "private needle" }))
      .mockResolvedValue(undefined);
    const refuse = async () => launchNotSentBridgeError(await f.controller.submit(f.review).catch((e: unknown) => e));
    expect(await refuse()).toMatchObject({ message: "The checkout moved. Nothing was sent.", details: {} });
    const daemon = await refuse();
    expect(daemon?.message).toContain("nothing was sent");
    expect(daemon?.message).not.toContain("needle");
    f.send.mockRejectedValueOnce(new Error("response lost"));
    expect(await refuse()).toBeUndefined();
  });
  describe("release of a launch whose run ended (#1019)", () => {
    /** A fresh review of the same command: a new id, time and sequence, as Launch work makes one. */
    const next = (review: LaunchReview): LaunchReview => ({
      ...review,
      draftSequence: review.draftSequence + 1,
      reviewId: randomUUID(),
      reviewedAt: review.reviewedAt! + 1,
    });
    const decrypted = (f: ReturnType<typeof fixture>, path: string) => f.encryption.decryptString(readFileSync(path));
    type Row = { state: string; [key: string]: unknown };
    const history = (f: ReturnType<typeof fixture>) => JSON.parse(decrypted(f, launchHistoryPath(f.path))) as Row[];

    it("asks the daemon about the held launch, and sends new work only once it confirms the run ended", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("is still held because");
      const asked = f.settled.mock.calls[0]![0];
      expect(asked.id).toBe(first.intent.intentId);
      expect(asked.guided!.operationId).toBe("operation");
      f.settled.mockResolvedValueOnce(true);
      const second = await f.controller.submit(next(f.review));
      expect(second.intent.intentId).not.toBe(first.intent.intentId);
      expect(f.send).toHaveBeenCalledTimes(2);
      expect(f.send.mock.calls[1]![0].idempotencyKey).not.toBe(f.send.mock.calls[0]![0].idempotencyKey);
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([second.intent.intentId]);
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
        await f.journal.recordGuidedReceipt(f.scope, held.id, { admissionId: "admission" });
        const records = JSON.parse(f.encryption.decryptString(readFileSync(f.path))) as IntentRecord[];
        records[0]!.guided!.operationId = "operation-2";
        writeFileSync(f.path, f.encryption.encryptString(JSON.stringify(records)));
        return true;
      });
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("retained intent changed");
      expect(await f.journal.guidedList(f.scope)).toHaveLength(1);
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
      await expect(relaunch).rejects.toThrow("is still held because");
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([first.intent.intentId]);
    });

    it("refuses to recover the held launch while its end is being confirmed, then releases it", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      let answer!: (settled: boolean) => void;
      f.settled.mockImplementationOnce(() => new Promise((r) => (answer = r)));
      const relaunch = f.controller.submit(next(f.review));
      await vi.waitFor(() => expect(f.settled).toHaveBeenCalled());
      await expect(f.controller.recover(first.intent.intentId, "inspect")).rejects.toThrow("checked for release");
      expect(f.recover).not.toHaveBeenCalled();
      answer(true);
      const second = await relaunch;
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([second.intent.intentId]);
      expect(f.recover).not.toHaveBeenCalled();
    });

    it("never asks about or releases a held launch whose recovery is in flight", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      let finish!: () => void;
      f.recover.mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = () =>
              resolve({
                kind: "retry",
                receipt: { state: "in-progress", operationId: "operation", recovery: "inspect-or-retry" },
              });
          }),
      );
      const recovery = f.controller.recover(first.intent.intentId, "inspect");
      await vi.waitFor(() => expect(f.recover).toHaveBeenCalled());
      f.settled.mockResolvedValue(true);
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("is still held because");
      expect(f.settled).not.toHaveBeenCalled();
      finish();
      await recovery;
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([first.intent.intentId]);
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
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([first.intent.intentId]);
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
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([first.intent.intentId]);
      expect(f.send).toHaveBeenCalledTimes(2);
    });

    it("refuses a review whose launch was settled, by its review id, across a restart", async () => {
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

    it("releases nothing for a review without a review identity, and never makes one new work", async () => {
      const f = fixture();
      await f.controller.submit(f.review);
      f.settled.mockResolvedValue(true);
      const { reviewId: _id, reviewedAt: _at, ...unidentified } = next(f.review);
      await expect(f.controller.submit(unidentified as LaunchReview)).rejects.toThrow("is still held because");
      expect(f.settled).not.toHaveBeenCalled();
      // With nothing retained, it is still refused rather than sent as new work.
      const {
        reviewId: _otherId,
        reviewedAt: _otherAt,
        ...other
      } = {
        ...f.review,
        workflowId: "other",
        command: { ...f.review.command, params: { ...f.review.command.params, workflowId: "other" } },
      } as LaunchReview;
      await expect(f.controller.submit(other as LaunchReview)).rejects.toThrow("cannot tell whether");
      expect(f.send).toHaveBeenCalledTimes(1);
      // Half an identity is not one.
      const { reviewedAt: _half, ...half } = next(f.review);
      await expect(f.controller.submit(half)).rejects.toThrow("incomplete");
    });

    it("refuses a review made after this computer's clock", async () => {
      const f = fixture();
      await expect(f.controller.submit({ ...f.review, reviewedAt: Date.now() + 3_600_000 })).rejects.toThrow(
        "cannot tell whether",
      );
      expect(f.send).not.toHaveBeenCalled();
    });

    it("names the newest 100 settled reviews and refuses every older review, launched or not", async () => {
      const f = fixture();
      f.settled.mockResolvedValue(true);
      // A review made first and never sent: it predates everything the history is about to forget.
      const unsent = next(f.review);
      const reviews = [next(unsent)];
      await f.controller.submit(reviews[0]!);
      for (let i = 0; i < 101; i++) {
        const review = next(reviews.at(-1)!);
        reviews.push(review);
        await f.controller.submit(review);
      }
      // 102 launches: the last is retained, the 100 before it named as settled, the first folded into the boundary.
      const rows = history(f);
      expect(rows.filter((r) => r.state === "identity")).toEqual([
        { state: "identity", intentId: (await f.journal.guidedList(f.scope))[0]!.intentId, ...identity(reviews[101]!) },
      ]);
      expect(rows.filter((r) => r.state === "settled")).toEqual(
        reviews.slice(1, 101).map((review) => ({ state: "settled", ...identity(review) })),
      );
      expect(rows.filter((r) => r.state === "boundary")).toEqual([
        { state: "boundary", reviewedAt: reviews[0]!.reviewedAt },
      ]);
      // Named, forgotten, or older than what was forgotten: none of them is new work, across a restart too.
      const restarted = new GuidedLaunchController(
        new AdmissionIntents(f.path, f.encryption),
        async () => f.connection,
      );
      await expect(restarted.submit(reviews[1]!)).rejects.toThrow("already launched");
      for (const stale of [reviews[0]!, unsent]) {
        await expect(restarted.submit(stale)).rejects.toThrow("cannot tell whether");
        expect(await f.journal.heldOther(f.scope, stale)).toBeUndefined();
      }
      expect(f.send).toHaveBeenCalledTimes(102);
      // A fresh review is still new work.
      await restarted.submit(next(reviews[101]!));
      expect(f.send).toHaveBeenCalledTimes(103);
    });

    it("keeps the journal in the format an older app reads, and no command in the launch history", async () => {
      const f = fixture();
      f.settled.mockResolvedValue(true);
      await f.controller.submit(f.review);
      const second = next(f.review);
      await f.controller.submit(second);
      const rows = JSON.parse(decrypted(f, f.path)) as IntentRecord[];
      // Orrery 0.8 accepts only retained and abandoned rows, and reviews without reviewId or reviewedAt.
      expect(rows.map((r) => r.state)).toEqual(["retained"]);
      expect(Object.keys(rows[0]!.guided!.review)).not.toContain("reviewId");
      expect(Object.keys(rows[0]!.guided!.review)).not.toContain("reviewedAt");
      const text = decrypted(f, launchHistoryPath(f.path));
      for (const needle of ["private task needle", "sample", f.scope.principalId, f.scope.target])
        expect(text).not.toContain(needle);
      expect(Object.keys(history(f).find((r) => r.state === "settled")!).sort()).toEqual([
        "reviewId",
        "reviewedAt",
        "state",
      ]);
      // A retained launch's review comes back with its identity, so resubmitting it is a retry.
      const [held] = await f.journal.guidedList(f.scope);
      expect(await f.journal.guidedReview(f.scope, held!.intentId)).toEqual(second);
    });

    it("after a downgrade and upgrade, treats what the older app retained as a launch without a review", async () => {
      const f = fixture();
      f.settled.mockResolvedValue(true);
      const first = await f.controller.submit(f.review);
      // The older app abandons the launch and retains a new one: it rewrites the journal and never the history.
      const rows = JSON.parse(decrypted(f, f.path)) as IntentRecord[];
      const older = { ...rows[0]!, id: randomUUID(), idempotencyKey: randomUUID() };
      writeFileSync(f.path, f.encryption.encryptString(JSON.stringify([older])));
      const upgraded = new AdmissionIntents(f.path, f.encryption);
      const controller = new GuidedLaunchController(upgraded, async () => f.connection);
      // Its review has no identity: reopening it only retries it, with its own retry key.
      const restored = await upgraded.guidedReview(f.scope, older.id);
      expect(restored.reviewId).toBeUndefined();
      expect((await controller.submit(restored)).intent.intentId).toBe(older.id);
      expect(f.send.mock.calls.at(-1)![0].idempotencyKey).toBe(older.idempotencyKey);
      // A fresh review releases the older app's launch once its run ended, and only its own identity is kept.
      const review = next(f.review);
      const fresh = await controller.submit(review);
      expect(fresh.intent.intentId).not.toBe(older.id);
      expect(history(f).filter((r) => r.state === "identity")).toEqual([
        { state: "identity", intentId: fresh.intent.intentId, ...identity(review) },
      ]);
      expect(history(f).some((r) => r.state === "identity" && r.intentId === first.intent.intentId)).toBe(false);
    });

    it("refuses the review if the journal write is lost after the history recorded it as settled", async () => {
      const f = fixture();
      const first = await f.controller.submit(f.review);
      const before = readFileSync(f.path);
      f.settled.mockResolvedValue(true);
      await f.controller.submit(next(f.review));
      // As if the process died between the two writes: the history is new, the journal old.
      writeFileSync(f.path, before);
      const restarted = new GuidedLaunchController(
        new AdmissionIntents(f.path, f.encryption),
        async () => f.connection,
      );
      await expect(restarted.submit(f.review)).rejects.toThrow("already launched");
      expect((await f.journal.guidedList(f.scope)).map((r) => r.intentId)).toEqual([first.intent.intentId]);
    });

    it("does not ask about a launch whose send is still pending here", async () => {
      const f = fixture();
      let release!: (value: LaunchResponse) => void;
      f.send.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
      const first = f.controller.submit(f.review);
      await vi.waitFor(() => expect(f.send).toHaveBeenCalledTimes(1));
      f.settled.mockResolvedValue(true);
      await expect(f.controller.submit(next(f.review))).rejects.toThrow("is still held because");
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
    const record = await f.journal.retainGuided(f.scope, f.review);
    await expect(f.journal.guided({ ...f.scope, principalId: "bob" }, record.id)).rejects.toThrow("unavailable");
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
    expect((await f.journal.guided(f.scope, record.id)).guided!.operationId).toBeUndefined();
  });
  it("validates nested receipt kind and protects old palette records from guided replay", async () => {
    const f = fixture();
    const old = await f.journal.retain(f.scope, "other");
    expect(await new AdmissionIntents(f.path, f.encryption).retain(f.scope, "other")).toEqual(old);
    const record = await f.journal.retainGuided(f.scope, f.review);
    await expect(f.journal.retain(f.scope, "sample")).rejects.toThrow("guided intent");
    expect(await f.journal.list(f.scope)).toEqual([{ id: old.id, workflowId: "other" }]);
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
    expect(await restored.guidedReview(f.scope, intent.intentId)).toEqual(f.review);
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

  describe("while a journal operation is held open (#1293)", () => {
    /** A retained intent whose send lost its answer, as after a crash or a dropped connection. */
    async function retainedAfterLostAnswer(f: ReturnType<typeof fixture>) {
      f.send.mockRejectedValueOnce(new Error("response lost"));
      await expect(f.controller.submit(f.review)).rejects.toThrow("response lost");
      const id = (await f.journal.guidedList(f.scope))[0]!.intentId;
      return { id, key: (await f.journal.guided(f.scope, id)).idempotencyKey };
    }
    function heldConfirm() {
      let answer!: (yes: boolean) => void;
      const asked = vi.fn(() => new Promise<boolean>((resolve) => (answer = resolve)));
      return { asked, answer: (yes: boolean) => answer(yes) };
    }

    it("a submit waiting for the journal never sends an intent whose abandon was confirmed meanwhile", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      f.send.mockClear();
      const confirm = heldConfirm();
      const abandoning = f.controller.abandon(original.id, confirm.asked);
      await settle();
      expect(confirm.asked).toHaveBeenCalled();
      // The submit reaches the journal and waits there; the abandon is confirmed while it does.
      f.gate.close();
      const submitting = f.controller.submit(f.review);
      await settle();
      confirm.answer(true);
      await settle();
      f.gate.open();
      await expect(submitting).rejects.toThrow("changed while review was pending");
      await expect(abandoning).resolves.toEqual({ abandoned: true });
      // The original key was never sent again, and nothing new was retained for the stale submit.
      expect(f.send).not.toHaveBeenCalled();
      expect(await f.journal.guidedList(f.scope)).toEqual([]);
      // A submit after the abandon is the person's new work: one send, with a new key.
      await f.controller.submit(f.review);
      expect(f.send).toHaveBeenCalledOnce();
      expect(f.send.mock.calls[0]![0].idempotencyKey).not.toBe(original.key);
    });

    it("an abandon confirmed while a submit already holds the intent refuses, and the one send keeps its key", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      f.send.mockClear();
      let answer!: (value: LaunchResponse) => void;
      f.send.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
      const confirm = heldConfirm();
      const abandoning = f.controller.abandon(original.id, confirm.asked);
      await settle();
      const submitting = f.controller.submit(f.review);
      await settle();
      expect(f.send).toHaveBeenCalledOnce();
      confirm.answer(true);
      await expect(abandoning).rejects.toThrow("pending");
      answer({
        kind: "direct",
        receipt: { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" },
      });
      await submitting;
      expect(f.send.mock.calls[0]![0].idempotencyKey).toBe(original.key);
      expect(await f.journal.guidedList(f.scope)).toHaveLength(1);
    });

    it("a recovery waiting for the journal holds off an abandon confirmed meanwhile", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      const confirm = heldConfirm();
      const abandoning = f.controller.abandon(original.id, confirm.asked);
      await settle();
      f.gate.close();
      const recovering = f.controller.recover(original.id, "inspect");
      await settle();
      confirm.answer(true);
      await expect(abandoning).rejects.toThrow("pending");
      f.gate.open();
      await recovering;
      expect(f.recover).toHaveBeenCalledOnce();
      expect(f.recover.mock.calls[0]![0].idempotencyKey).toBe(original.key);
      expect(await f.journal.guidedList(f.scope)).toHaveLength(1);
    });

    it("a recovery started after an abandon is queued finds the intent gone and sends nothing", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      const confirm = heldConfirm();
      const abandoning = f.controller.abandon(original.id, confirm.asked);
      await settle();
      f.gate.close();
      confirm.answer(true);
      await settle();
      await expect(f.controller.recover(original.id, "inspect")).rejects.toThrow("being abandoned");
      f.gate.open();
      await expect(abandoning).resolves.toEqual({ abandoned: true });
      await expect(f.controller.recover(original.id, "inspect")).rejects.toThrow("unavailable");
      expect(f.recover).not.toHaveBeenCalled();
    });

    it("a recovery whose connection changed during the journal lookup sends nothing", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      let stale = false;
      f.connection.assertCurrent = () => {
        if (stale) throw new Error("stale target");
      };
      f.gate.close();
      const recovering = f.controller.recover(original.id, "inspect");
      await settle();
      stale = true;
      f.gate.open();
      await expect(recovering).rejects.toThrow("stale target");
      expect(f.verifyRecovery).not.toHaveBeenCalled();
      expect(f.recover).not.toHaveBeenCalled();
    });

    it("an abandon waits for every overlapping recovery of the intent, not just the first to finish", async () => {
      const f = fixture("direct", true);
      const original = await retainedAfterLostAnswer(f);
      const answers: ((value: LaunchResponse) => void)[] = [];
      f.recover.mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
      const first = f.controller.recover(original.id, "inspect");
      const second = f.controller.recover(original.id, "inspect");
      await settle();
      expect(answers).toHaveLength(2);
      const inProgress: LaunchResponse = {
        kind: "retry",
        receipt: { state: "in-progress", operationId: "operation", recovery: "inspect-or-retry" },
      };
      answers[0]!(inProgress);
      await first;
      // One recovery is still in flight, so the abandon is refused.
      await expect(f.controller.abandon(original.id, async () => true)).rejects.toThrow("pending original intent");
      answers[1]!(inProgress);
      await second;
      await expect(f.controller.abandon(original.id, async () => true)).resolves.toEqual({ abandoned: true });
    });

    it("a submit whose connection changed while the journal asked the keyring retains nothing", async () => {
      const f = fixture("direct", true);
      let stale = false;
      f.connection.assertCurrent = () => {
        if (stale) throw new Error("stale target");
      };
      await f.journal.retain(f.scope, "other");
      f.gate.close();
      const submitting = f.controller.submit(f.review);
      await settle();
      stale = true;
      f.gate.open();
      await expect(submitting).rejects.toThrow("stale target");
      expect(f.send).not.toHaveBeenCalled();
      expect(await f.journal.guidedList(f.scope)).toEqual([]);
    });

    it("a submit whose connection changed while its new intent was encrypted retains nothing", async () => {
      const f = fixture("direct", true);
      let stale = false;
      f.connection.assertCurrent = () => {
        if (stale) throw new Error("stale target");
      };
      // Hold only the write: the read of the (absent) journal and the key check go through.
      let release!: () => void;
      const encrypt = f.encryption.encryptStringAsync!.bind(f.encryption);
      let calls = 0;
      f.encryption.encryptStringAsync = async (value: string) => {
        // The first call is the key check; the second encrypts the new intent.
        if (++calls === 2) await new Promise<void>((resolve) => (release = resolve));
        return encrypt(value);
      };
      const submitting = f.controller.submit(f.review);
      await settle();
      expect(calls).toBe(2);
      stale = true;
      release();
      await expect(submitting).rejects.toThrow("stale target");
      expect(f.send).not.toHaveBeenCalled();
      expect(existsSync(f.path)).toBe(false);
      stale = false;
      expect(await f.journal.guidedList(f.scope)).toEqual([]);
    });
  });
});
