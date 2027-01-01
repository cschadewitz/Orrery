import { afterEach, describe, expect, it, vi } from "vitest";
import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  AdmissionIntents,
  AdmissionIntentController,
  type IntentEncryption,
  type IntentRecord,
  type IntentScope,
} from "../src/main/admission-intents.js";
import { intentTarget } from "../src/main/intent-target.js";
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-intent-"));
  dirs.push(dir);
  const path = join(dir, "intent.enc");
  const key = randomBytes(32);
  const encryption: IntentEncryption = {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: () => "gnome_libsecret",
    encryptString: (value) => {
      const nonce = randomBytes(12),
        cipher = createCipheriv("aes-256-gcm", key, nonce);
      const bytes = Buffer.concat([cipher.update(value, "utf8"), cipher.final()]);
      return Buffer.concat([nonce, cipher.getAuthTag(), bytes]);
    },
    decryptString: (value) => {
      const cipher = createDecipheriv("aes-256-gcm", key, value.subarray(0, 12));
      cipher.setAuthTag(value.subarray(12, 28));
      return Buffer.concat([cipher.update(value.subarray(28)), cipher.final()]).toString("utf8");
    },
  };
  const scope: IntentScope = { target: "https://daemon.example", workspaceId: "workspace", principalId: "alice" };
  return { path, encryption, scope, journal: new AdmissionIntents(path, encryption) };
}
it("retains the same protected intent across renderer and process reconstruction and credential rotation", async () => {
  const f = fixture();
  const first = await f.journal.retain(f.scope, "workflow-private");
  expect(await new AdmissionIntents(f.path, f.encryption).retain(f.scope, "workflow-private")).toEqual(first);
  expect(await f.journal.retain({ ...f.scope }, "workflow-private")).toEqual(first); // no credential or daemon-instance component
  const bytes = readFileSync(f.path).toString("utf8");
  for (const secret of [first.idempotencyKey, first.workflowId, first.principalId, first.workspaceId, first.target])
    expect(bytes).not.toContain(secret);
});
it("refuses implicit new work under changed principal, workspace or endpoint", async () => {
  const f = fixture();
  await f.journal.retain(f.scope, "workflow");
  for (const scope of [
    { ...f.scope, principalId: "bob" },
    { ...f.scope, workspaceId: "other" },
    { ...f.scope, target: "https://other.example" },
  ]) {
    await expect(f.journal.retain(scope, "workflow")).rejects.toThrow("another target or principal");
    expect(await f.journal.list(scope)).toEqual([]);
    await expect(f.journal.abandon(scope, (await f.journal.list(f.scope))[0]!.id)).rejects.toThrow("changed");
  }
});
it("never replaces a corrupt or undecryptable journal with an empty namespace", async () => {
  const f = fixture();
  await f.journal.retain(f.scope, "workflow");
  writeFileSync(f.path, "corrupt");
  await expect(f.journal.retain(f.scope, "workflow")).rejects.toThrow("could not be verified");
  expect(readFileSync(f.path, "utf8")).toBe("corrupt");
});
it.each(["unavailable", "basic_text"])(
  "blocks admission when secure storage is %s, without plaintext fallback",
  async (backend) => {
    const f = fixture();
    f.encryption.isEncryptionAvailable = () => backend !== "unavailable";
    f.encryption.getSelectedStorageBackend = () => backend;
    const admit = vi.fn();
    const controller = new AdmissionIntentController(f.journal, async () => ({
      scope: f.scope,
      assertCurrent() {},
      admit,
    }));
    await expect(controller.start("workflow")).rejects.toThrow("Secure run-intent storage is unavailable");
    expect(admit).not.toHaveBeenCalled();
  },
);
it("lost acknowledgement, concurrent clicks and a reconstructed controller reuse exactly one admission", async () => {
  const f = fixture(),
    ids = new Set<string>();
  let lose = true;
  const admit = vi.fn(async (params: { idempotencyKey: string }) => {
    ids.add(params.idempotencyKey);
    if (lose) {
      lose = false;
      throw new Error("lost acknowledgement");
    }
    return { state: "accepted" as const, operationId: "operation", admissionId: "admission", runId: "run" };
  });
  const connect = async () => ({ scope: f.scope, assertCurrent() {}, admit });
  await expect(new AdmissionIntentController(f.journal, connect).start("workflow")).rejects.toThrow(
    "lost acknowledgement",
  );
  const reopened = new AdmissionIntentController(new AdmissionIntents(f.path, f.encryption), connect);
  expect(await Promise.all([reopened.start("workflow"), reopened.start("workflow")])).toEqual([
    { runId: "run" },
    { runId: "run" },
  ]);
  expect(ids.size).toBe(1);
  expect(admit.mock.calls[1]?.[0]).toMatchObject({ expectedScope: { principalId: "alice", workspaceId: "workspace" } });
});
it("cancel keeps the original intent; explicit abandon is durable and enables intentional new work", async () => {
  const f = fixture(),
    admit = vi.fn(async () => ({
      state: "accepted" as const,
      operationId: "operation",
      admissionId: "admission",
      runId: "run",
    }));
  const c = new AdmissionIntentController(f.journal, async () => ({ scope: f.scope, assertCurrent() {}, admit }));
  const first = await f.journal.retain(f.scope, "workflow");
  expect(await c.abandon(first.id, async () => false)).toEqual({ abandoned: false });
  expect((await f.journal.retain(f.scope, "workflow")).idempotencyKey).toBe(first.idempotencyKey);
  await c.abandon(first.id, async () => true);
  expect((await new AdmissionIntents(f.path, f.encryption).retain(f.scope, "workflow")).idempotencyKey).not.toBe(
    first.idempotencyKey,
  );
  expect(admit).not.toHaveBeenCalled();
});
it("fences stale connection before admission and after confirmation", async () => {
  const f = fixture(),
    admit = vi.fn();
  let stale = false;
  const c = new AdmissionIntentController(f.journal, async () => ({
    scope: f.scope,
    assertCurrent() {
      if (stale) throw new Error("stale target");
    },
    admit,
  }));
  const intent = await f.journal.retain(f.scope, "workflow");
  await expect(
    c.abandon(intent.id, async () => {
      stale = true;
      return true;
    }),
  ).rejects.toThrow("stale target");
  await expect(c.start("workflow")).rejects.toThrow("stale target");
  expect(await f.journal.retain(f.scope, "workflow")).toEqual(intent);
  expect(admit).not.toHaveBeenCalled();
});
it("current expired/revoked authority blocks before a durable intent or admission is created", async () => {
  const f = fixture();
  const c = new AdmissionIntentController(f.journal, async () => {
    throw new Error("AUTH_INVALID");
  });
  await expect(c.start("workflow")).rejects.toThrow("AUTH_INVALID");
  expect(await f.journal.list(f.scope)).toEqual([]);
});
it("does not turn an earlier retry delayed in discovery into new work after abandon", async () => {
  const f = fixture();
  const intent = await f.journal.retain(f.scope, "workflow");
  const admit = vi.fn(async () => ({
    state: "accepted" as const,
    operationId: "operation",
    admissionId: "admission",
    runId: "run",
  }));
  let release!: () => void;
  const delayed = new Promise<void>((resolve) => {
    release = resolve;
  });
  let first = true;
  const c = new AdmissionIntentController(f.journal, async () => {
    if (first) {
      first = false;
      await delayed;
    }
    return { scope: f.scope, assertCurrent() {}, admit };
  });
  const pending = c.start("workflow");
  await c.abandon(intent.id, async () => true);
  release();
  await expect(pending).rejects.toThrow("Run intent changed");
  expect(admit).not.toHaveBeenCalled();
  expect(await f.journal.list(f.scope)).toEqual([]);
  await c.start("workflow");
  expect(admit).toHaveBeenCalledOnce();
});
it("a start waiting for the journal does not reuse or replace an intent whose abandon was confirmed meanwhile (#1293)", async () => {
  const f = fixture();
  // Electron's asynchronous calls on Linux, each of which waits while the gate is closed.
  let gate: Promise<void> = Promise.resolve(),
    open = () => {};
  const async = {
    ...f.encryption,
    isAsyncEncryptionAvailable: async () => true,
    encryptStringAsync: async (value: string) => {
      await gate;
      return Buffer.concat([Buffer.from("v11"), f.encryption.encryptString(value)]);
    },
    decryptStringAsync: async (bytes: Buffer) => {
      await gate;
      return { result: f.encryption.decryptString(bytes.subarray(3)), shouldReEncrypt: false };
    },
  };
  const journal = new AdmissionIntents(f.path, async, "linux");
  const original = await journal.retain(f.scope, "workflow");
  const admit = vi.fn(async () => ({
    state: "accepted" as const,
    operationId: "operation",
    admissionId: "admission",
    runId: "run",
  }));
  const c = new AdmissionIntentController(journal, async () => ({ scope: f.scope, assertCurrent() {}, admit }));
  let answer!: (yes: boolean) => void;
  const abandoning = c.abandon(original.id, () => new Promise((resolve) => (answer = resolve)));
  await new Promise((resolve) => setTimeout(resolve, 20));
  gate = new Promise((resolve) => (open = resolve));
  const starting = c.start("workflow");
  await new Promise((resolve) => setTimeout(resolve, 20));
  answer(true);
  await new Promise((resolve) => setTimeout(resolve, 20));
  open();
  await expect(starting).rejects.toThrow("Run intent changed");
  await expect(abandoning).resolves.toEqual({ abandoned: true });
  expect(admit).not.toHaveBeenCalled();
  expect(await journal.list(f.scope)).toEqual([]);
  // Starting again afterwards is new work: one admission, with a new key.
  await c.start("workflow");
  expect(admit).toHaveBeenCalledOnce();
  expect((admit.mock.calls[0] as unknown as [{ idempotencyKey: string }])[0].idempotencyKey).not.toBe(
    original.idempotencyKey,
  );
});
it("rechecks current principal after abandon confirmation and permits same-principal credential rotation", async () => {
  const f = fixture();
  const intent = await f.journal.retain(f.scope, "workflow");
  let scope = f.scope,
    revoked = false;
  const c = new AdmissionIntentController(f.journal, async () => {
    if (revoked) throw new Error("AUTH_INVALID");
    return { scope, assertCurrent() {}, admit: vi.fn() };
  });
  await expect(
    c.abandon(intent.id, async () => {
      scope = { ...scope, principalId: "bob" };
      return true;
    }),
  ).rejects.toThrow("scope changed");
  scope = f.scope;
  await expect(
    c.abandon(intent.id, async () => {
      revoked = true;
      return true;
    }),
  ).rejects.toThrow("AUTH_INVALID");
  revoked = false;
  expect(await f.journal.list(f.scope)).toHaveLength(1);
  await expect(
    c.abandon(intent.id, async () => {
      scope = { ...f.scope };
      return true;
    }),
  ).resolves.toEqual({ abandoned: true });
});
/** Decrypt the journal as stored, to see which records a write kept. */
function stored(f: ReturnType<typeof fixture>): IntentRecord[] {
  return JSON.parse(f.encryption.decryptString(readFileSync(f.path))) as IntentRecord[];
}
/** Write a journal directly, abandoned records included, as an earlier version could leave it. */
function seed(f: ReturnType<typeof fixture>, records: IntentRecord[]): void {
  writeFileSync(f.path, f.encryption.encryptString(JSON.stringify(records)), { mode: 0o600 });
}
function record(f: ReturnType<typeof fixture>, i: number, state: IntentRecord["state"]): IntentRecord {
  return { ...f.scope, workflowId: `workflow-${i}`, id: randomUUID(), idempotencyKey: randomUUID(), state };
}
it("keeps starting runs past 1000 start/abandon cycles across workspaces, holding only live intents", async () => {
  const f = fixture();
  const scopes = [f.scope, { ...f.scope, workspaceId: "other" }, { ...f.scope, target: "https://other.example" }];
  let scope = f.scope;
  const keys = new Set<string>();
  const admit = vi.fn(async (params: { idempotencyKey: string }) => {
    keys.add(params.idempotencyKey);
    return { state: "accepted" as const, operationId: "operation", admissionId: "admission", runId: "run" };
  });
  const c = new AdmissionIntentController(f.journal, async () => ({ scope, assertCurrent() {}, admit }));
  for (let i = 0; i < 1100; i++) {
    scope = scopes[i % scopes.length]!;
    await expect(c.start(`workflow-${i % 7}`)).resolves.toEqual({ runId: "run" });
    const [intent] = await f.journal.list(scope);
    await expect(c.abandon(intent!.id, async () => true)).resolves.toEqual({ abandoned: true });
  }
  expect(admit).toHaveBeenCalledTimes(1100);
  expect(keys.size).toBe(1100);
  expect(stored(f)).toEqual([]);
  // The compacted journal is still the encrypted one, and survives a restart.
  scope = f.scope;
  await c.start("workflow");
  const live = await f.journal.retain(f.scope, "workflow");
  expect(stored(f)).toEqual([live]);
  expect(await new AdmissionIntents(f.path, f.encryption).retain(f.scope, "workflow")).toEqual(live);
  for (const plain of [live.idempotencyKey, live.workflowId, live.principalId]) {
    expect(readFileSync(f.path).toString("utf8")).not.toContain(plain);
  }
});
it("compacts a journal an earlier version filled with abandoned records, keeping every unresolved one", async () => {
  const f = fixture();
  const unresolved = [record(f, 0, "retained"), record(f, 500, "retained"), record(f, 999, "retained")];
  seed(
    f,
    Array.from(
      { length: 1000 },
      (_, i) => unresolved.find((r) => r.workflowId === `workflow-${i}`) ?? record(f, i, "abandoned"),
    ),
  );
  const fresh = await f.journal.retain(f.scope, "new-workflow");
  expect(stored(f)).toEqual([...unresolved, fresh]);
  // Each unresolved intent still retries with its original key, from a reopened journal too.
  const reopened = new AdmissionIntents(f.path, f.encryption);
  for (const r of unresolved) expect(await reopened.retain(f.scope, r.workflowId)).toEqual(r);
  expect((await reopened.list(f.scope)).map((r) => r.id)).toEqual([...unresolved, fresh].map((r) => r.id));
});
it("never prunes unresolved intents: at the live cap it refuses new work and says why", async () => {
  const f = fixture();
  const live = Array.from({ length: 1000 }, (_, i) => record(f, i, "retained"));
  seed(f, live);
  const before = readFileSync(f.path);
  let message = "";
  try {
    await f.journal.retain(f.scope, "one-too-many");
  } catch (error) {
    message = (error as Error).message;
  }
  expect(message).toMatch(/Too many retained run intents \(1000\)/);
  expect(message).toMatch(/No run was submitted/);
  expect(message).not.toMatch(/keychain/i);
  expect(readFileSync(f.path).equals(before)).toBe(true);
  // An unresolved intent is still reachable for retry at the cap.
  expect(await f.journal.retain(f.scope, "workflow-7")).toEqual(live[7]);
  // Abandoning one frees exactly one place; the other 999 keep their keys.
  await f.journal.abandon(f.scope, live[3]!.id);
  const fresh = await f.journal.retain(f.scope, "one-too-many");
  expect(stored(f)).toEqual([...live.filter((_, i) => i !== 3), fresh]);
  await expect(f.journal.retain(f.scope, "and-another")).rejects.toThrow("Too many retained run intents");
});
it.each(["prepared", "recoverable-failure"] as const)(
  "retains unresolved %s through restart and retries the same key",
  async (state) => {
    const f = fixture();
    const keys: string[] = [];
    const connect = async () => ({
      scope: f.scope,
      assertCurrent() {},
      admit: async (params: { idempotencyKey: string }) => {
        keys.push(params.idempotencyKey);
        return { state, operationId: "operation", admissionId: "admission" };
      },
    });
    for (let i = 0; i < 2; i++) {
      const c = new AdmissionIntentController(new AdmissionIntents(f.path, f.encryption), connect);
      await expect(c.start("workflow")).rejects.toThrow("unresolved");
    }
    expect(keys).toHaveLength(2);
    expect(new Set(keys).size).toBe(1);
    expect(await f.journal.list(f.scope)).toHaveLength(1);
  },
);

it("says why a hook refused a start and keeps nothing of it (#2682)", async () => {
  const f = fixture();
  const keys: string[] = [];
  const controller = new AdmissionIntentController(f.journal, async () => ({
    scope: f.scope,
    assertCurrent() {},
    admit: async (params: { idempotencyKey: string }) => {
      keys.push(params.idempotencyKey);
      const failure = { code: "HOOK_REFUSED", message: "run.admit gate daemon/hg refused the run" };
      return { state: "recoverable-failure", operationId: "operation", admissionId: "admission", failure } as const;
    },
  }));
  for (let i = 0; i < 2; i++)
    await expect(controller.start("workflow")).rejects.toThrow(
      "A hook refused this launch and no run was created: run.admit gate daemon/hg refused the run.",
    );
  expect(await f.journal.list(f.scope)).toEqual([]);
  // The second start is new work, not the refused one again.
  expect(new Set(keys).size).toBe(2);
});

describe("intents started over SSH (#2396)", () => {
  const profile = { id: "prof-1", name: "lab", destination: "orrery@build-host" };
  const endpoint = { id: "prof-1", server: "orrery@build-host:22", remotePort: 6722, pins: "pins-v1" };
  /** The scope of one connection: a new tunnel port each time, the same verified server. */
  const over = (f: ReturnType<typeof fixture>, port: number, changed: Partial<typeof endpoint> = {}): IntentScope => ({
    ...f.scope,
    target: intentTarget({ source: "saved", url: `http://127.0.0.1:${port}`, profile }, "/unused", {
      ...endpoint,
      ...changed,
    }),
  });
  const start = (f: ReturnType<typeof fixture>, scope: IntentScope, keys: string[]) =>
    new AdmissionIntentController(new AdmissionIntents(f.path, f.encryption), async () => ({
      scope,
      assertCurrent() {},
      admit: async (params) => {
        keys.push(params.idempotencyKey);
        return { state: "accepted", operationId: "operation", admissionId: "admission", runId: "run" };
      },
    }));

  it("starts the same workflow again after a restart gave the tunnel another port", async () => {
    const f = fixture();
    const keys: string[] = [];
    await start(f, over(f, 40001), keys).start("workflow");
    expect(await start(f, over(f, 40517), keys).start("workflow")).toEqual({ runId: "run" });
    expect(new Set(keys).size).toBe(1);
  });

  it("neither sends nor abandons an intent an earlier release named by a tunnel address, and says why", async () => {
    const f = fixture();
    const keys: string[] = [];
    // The same workspace and principal: that is still no proof of which server it was sent to.
    const old = await f.journal.retain({ ...f.scope, target: "http://127.0.0.1:40001" }, "workflow");
    const app = start(f, over(f, 40517), keys);
    await expect(app.start("workflow")).rejects.toThrow("did not record which server it used");
    expect(await app.list()).toEqual([]);
    const confirm = vi.fn(async () => true);
    await expect(app.abandon(old.id, confirm)).rejects.toThrow("unavailable in this connection");
    await expect(f.journal.abandon(over(f, 40517), old.id)).rejects.toThrow("changed");
    expect(confirm).not.toHaveBeenCalled();
    expect(keys).toEqual([]);
    // Held as it was, and in nobody else's way.
    expect(await f.journal.retain({ ...f.scope, target: "http://127.0.0.1:40001" }, "workflow")).toEqual(old);
    expect(await app.start("other-workflow")).toEqual({ runId: "run" });
  });

  it("does not take over an intent of another address or server", async () => {
    const f = fixture();
    const tunnel = "http://127.0.0.1:40001";
    const held: [IntentScope, IntentScope][] = [
      [{ ...f.scope, target: "http://10.0.0.5:6722" }, over(f, 40517)],
      [{ ...f.scope, target: "bundled:/work" }, over(f, 40517)],
      [over(f, 40001), over(f, 40001, { pins: "pins-v2" })],
      // A direct loopback daemon still names itself by its port.
      [
        { ...f.scope, target: tunnel },
        { ...f.scope, target: "http://127.0.0.1:40517" },
      ],
    ];
    for (const [n, [retained, scope]] of held.entries()) {
      await f.journal.retain(retained, `workflow-${n}`);
      await expect(f.journal.retain(scope, `workflow-${n}`)).rejects.toThrow("another target or principal");
      expect((await f.journal.list(scope)).map((row) => row.workflowId)).not.toContain(`workflow-${n}`);
    }
  });
});

describe("a start the daemon refused (#2595)", () => {
  const refused = async (neverAdmitted?: () => Promise<boolean>) => {
    const f = fixture();
    const controller = new AdmissionIntentController(f.journal, async () => ({
      scope: f.scope,
      assertCurrent() {},
      admit: async () => {
        throw new Error("Input task is required");
      },
      ...(neverAdmitted ? { neverAdmitted } : {}),
    }));
    await expect(controller.start("workflow")).rejects.toThrow("Input task is required");
    expect(f.journal.starting.size).toBe(0);
    return f.journal.list(f.scope);
  };
  it("is not kept once the daemon confirms it admitted nothing", async () => {
    expect(await refused(async () => true)).toEqual([]);
  });
  it("is kept when that is not confirmed", async () => {
    expect(await refused()).toHaveLength(1);
    expect(await refused(async () => false)).toHaveLength(1);
    expect(
      await refused(async () => {
        throw new Error("connection lost");
      }),
    ).toHaveLength(1);
  });
});
