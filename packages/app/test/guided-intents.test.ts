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
    await expect(f.controller.submit(changed)).rejects.toThrow("retained command changed");
    expect(f.send).toHaveBeenCalledTimes(1);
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
    expect((await restored.guided(f.scope, intent.intentId)).guided!.review).toEqual(f.review);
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
