/**
 * #1293: on Linux the run-intent journal asks the keyring through Electron's asynchronous
 * safeStorage calls, so the main process keeps running while the unlock prompt is open.
 *
 * The fake below behaves as Electron 45 was measured to on `gnome_libsecret`: every call waits
 * for the prompt; Unlock gives the keyring key (`v11`); Cancel still reports encryption
 * available and encrypts with Chromium's fixed fallback key (`v10`). The synchronous calls
 * throw, because on Linux the journal must never make them.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCipheriv, createDecipheriv, createHash, randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  AdmissionIntents,
  ProtectedStorageRefusal,
  type IntentEncryption,
  type IntentScope,
} from "../src/main/admission-intents.js";
import { RecoveryIntents } from "../src/main/recovery-intents.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** Chromium's publicly known Linux fallback key stands in as any fixed key here. */
const FALLBACK_KEY = createHash("sha256").update("peanuts").digest();

function seal(prefix: string, key: Buffer, value: string): Buffer {
  const iv = randomBytes(16),
    cipher = createCipheriv("aes-256-cbc", key, iv);
  return Buffer.concat([Buffer.from(prefix), iv, cipher.update(value, "utf8"), cipher.final()]);
}
function open(key: Buffer, bytes: Buffer): string {
  const decipher = createDecipheriv("aes-256-cbc", key, bytes.subarray(3, 19));
  return Buffer.concat([decipher.update(bytes.subarray(19)), decipher.final()]).toString("utf8");
}

/** One process's view of a locked GNOME keyring that holds Orrery's key. */
function keyring(keyringKey: Buffer, options: { backend?: string; delayMs?: () => number } = {}) {
  let answer!: (action: "unlock" | "cancel") => void;
  const answered = new Promise<"unlock" | "cancel">((resolve) => (answer = resolve));
  let prompts = 0;
  const ask = async () => {
    prompts = Math.max(prompts, 1);
    const action = await answered;
    if (options.delayMs) await new Promise((resolve) => setTimeout(resolve, options.delayMs!()));
    return action;
  };
  const encryption = {
    getSelectedStorageBackend: vi.fn(() => options.backend ?? "gnome_libsecret"),
    isEncryptionAvailable: vi.fn((): boolean => {
      throw new Error("synchronous keyring call on Linux");
    }),
    encryptString: vi.fn((): Buffer => {
      throw new Error("synchronous keyring call on Linux");
    }),
    decryptString: vi.fn((): string => {
      throw new Error("synchronous keyring call on Linux");
    }),
    isAsyncEncryptionAvailable: vi.fn(async () => {
      await ask();
      return true;
    }),
    encryptStringAsync: vi.fn(async (value: string) =>
      (await ask()) === "unlock" ? seal("v11", keyringKey, value) : seal("v10", FALLBACK_KEY, value),
    ),
    decryptStringAsync: vi.fn(async (bytes: Buffer) => {
      const action = await ask();
      const prefix = bytes.subarray(0, 3).toString();
      if (prefix === "v10") return { result: open(FALLBACK_KEY, bytes), shouldReEncrypt: false };
      if (action !== "unlock") throw new Error("Error while decrypting the ciphertext provided to safeStorage.");
      return { result: open(keyringKey, bytes), shouldReEncrypt: false };
    }),
  } satisfies IntentEncryption;
  return { encryption, answer, prompted: () => prompts > 0 };
}

/** What 0.8.x used: the synchronous calls, with the same keyring key once unlocked. */
function synchronous(keyringKey: Buffer): IntentEncryption {
  return {
    getSelectedStorageBackend: () => "gnome_libsecret",
    isEncryptionAvailable: () => true,
    encryptString: (value) => seal("v11", keyringKey, value),
    decryptString: (bytes) => open(keyringKey, bytes),
  };
}

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-intent-async-"));
  dirs.push(dir);
  const scope: IntentScope = { target: "bundled:/workspace", workspaceId: "workspace", principalId: "local" };
  return { dir, path: join(dir, "admission-intents.enc"), key: randomBytes(32), scope };
}

describe("Linux run-intent journal on the asynchronous keyring API (#1293)", () => {
  it("keeps the main process running while the unlock prompt is open, and never makes a synchronous call", async () => {
    const f = fixture();
    const k = keyring(f.key);
    const journal = new AdmissionIntents(f.path, k.encryption, "linux");
    let settled = false;
    const retained = journal.retain(f.scope, "workflow").finally(() => (settled = true));
    // The prompt is up: timers and other work still run, and the intent is not written yet.
    let ticks = 0;
    for (let i = 0; i < 5; i++) await new Promise((resolve) => setTimeout(() => resolve(ticks++), 5));
    expect(ticks).toBe(5);
    expect(k.prompted()).toBe(true);
    expect(settled).toBe(false);
    expect(existsSync(f.path)).toBe(false);
    k.answer("unlock");
    const intent = await retained;
    expect(readFileSync(f.path).subarray(0, 3).toString()).toBe("v11");
    expect(await journal.retain(f.scope, "workflow")).toEqual(intent);
    expect(k.encryption.isEncryptionAvailable).not.toHaveBeenCalled();
    expect(k.encryption.encryptString).not.toHaveBeenCalled();
    expect(k.encryption.decryptString).not.toHaveBeenCalled();
  });

  it("after Cancel on a fresh install: refused before send, and no journal bytes are produced", async () => {
    const f = fixture();
    const k = keyring(f.key);
    const journal = new AdmissionIntents(f.path, k.encryption, "linux");
    const retained = journal.retain(f.scope, "workflow");
    k.answer("cancel");
    const refusal = await retained.catch((error: unknown) => error);
    expect(refusal).toBeInstanceOf(ProtectedStorageRefusal);
    expect(refusal).toMatchObject({ reason: "keyring-locked", stage: "before-send" });
    expect((refusal as Error).message).toMatch(/No run was submitted/);
    // Nothing at all on disk: not the journal, not a temporary file of it.
    expect(readdirSync(f.dir)).toEqual([]);
    // Opening Launch work reads the absent journal: the same before-send refusal.
    await expect(journal.list(f.scope)).rejects.toMatchObject({ reason: "keyring-locked", stage: "before-send" });
    // The asynchronous API did encrypt, with the fallback key; none of it was kept.
    expect(k.encryption.encryptStringAsync).toHaveBeenCalled();
    expect(readdirSync(f.dir)).toEqual([]);
  });

  it("after Cancel with a journal on disk: recovery only, and the journal is left exactly as it was", async () => {
    const f = fixture();
    const earlier = new AdmissionIntents(f.path, synchronous(f.key), "linux");
    await earlier.retain(f.scope, "workflow");
    const before = readFileSync(f.path);
    const k = keyring(f.key);
    const journal = new AdmissionIntents(f.path, k.encryption, "linux");
    k.answer("cancel");
    await expect(journal.retain(f.scope, "other")).rejects.toMatchObject({
      reason: "keyring-locked",
      stage: "unconfirmed",
    });
    await expect(journal.guidedList(f.scope)).rejects.toMatchObject({ stage: "unconfirmed" });
    expect(readFileSync(f.path).equals(before)).toBe(true);
    expect(readdirSync(f.dir)).toEqual(["admission-intents.enc"]);
  });

  it("does not trust a journal encrypted with the fallback key", async () => {
    const f = fixture();
    writeFileSync(f.path, seal("v10", FALLBACK_KEY, "[]"));
    const k = keyring(f.key);
    k.answer("unlock");
    await expect(new AdmissionIntents(f.path, k.encryption, "linux").list(f.scope)).rejects.toThrow(
      "could not be verified",
    );
  });

  it("refuses basic_text without asking the keyring at all", async () => {
    const f = fixture();
    const k = keyring(f.key, { backend: "basic_text" });
    k.answer("unlock");
    await expect(new AdmissionIntents(f.path, k.encryption, "linux").retain(f.scope, "workflow")).rejects.toMatchObject(
      { reason: "no-keyring", stage: "before-send" },
    );
    expect(k.encryption.isAsyncEncryptionAvailable).not.toHaveBeenCalled();
    expect(k.encryption.encryptStringAsync).not.toHaveBeenCalled();
    expect(readdirSync(f.dir)).toEqual([]);
  });

  it("reads a journal 0.8.x wrote, and 0.8.x reads the one it writes", async () => {
    const f = fixture();
    const old = await new AdmissionIntents(f.path, synchronous(f.key), "linux").retain(f.scope, "from-0.8");
    const k = keyring(f.key);
    k.answer("unlock");
    const journal = new AdmissionIntents(f.path, k.encryption, "linux");
    expect(await journal.retain(f.scope, "from-0.8")).toEqual(old);
    const fresh = await journal.retain(f.scope, "from-0.9");
    expect(await new AdmissionIntents(f.path, synchronous(f.key), "linux").list(f.scope)).toEqual([
      { id: old.id, workflowId: "from-0.8" },
      { id: fresh.id, workflowId: "from-0.9" },
    ]);
  });

  it("never loses or duplicates an intent when journal operations overlap", async () => {
    const f = fixture();
    // Every keyring call answers after a random delay, so unqueued calls would interleave.
    const k = keyring(f.key, { delayMs: () => Math.floor(Math.random() * 4) });
    const journal = new AdmissionIntents(f.path, k.encryption, "linux");
    const same = Array.from({ length: 6 }, () => journal.retain(f.scope, "same-work"));
    const distinct = Array.from({ length: 6 }, (_, i) => journal.retain(f.scope, `work-${i}`));
    k.answer("unlock");
    const sameIntents = await Promise.all(same);
    const distinctIntents = await Promise.all(distinct);
    // Exactly one intent for the same work, whichever call got there first.
    expect(new Set(sameIntents.map((intent) => intent.id)).size).toBe(1);
    const listed = await journal.list(f.scope);
    expect(listed).toHaveLength(7);
    expect(new Set(listed.map((intent) => intent.id))).toEqual(
      new Set([sameIntents[0]!.id, ...distinctIntents.map((intent) => intent.id)]),
    );
    // An abandon overlapping a retain of other work loses neither change.
    await Promise.all([
      journal.abandon(f.scope, distinctIntents[0]!.id),
      journal.retain(f.scope, "late-work"),
      journal.abandon(f.scope, distinctIntents[1]!.id),
    ]);
    const after = (await journal.list(f.scope)).map((intent) => intent.workflowId).sort();
    expect(after).toEqual(["late-work", "same-work", "work-2", "work-3", "work-4", "work-5"]);
  });

  it("keeps one recovery intent per source run when recovery calls overlap", async () => {
    const f = fixture();
    const k = keyring(f.key, { delayMs: () => Math.floor(Math.random() * 4) });
    const recoveries = new RecoveryIntents(join(f.dir, "recovery-intents.enc"), k.encryption, "linux");
    const calls = Array.from({ length: 6 }, () => recoveries.retain(f.scope, "run-src", "checkpoint"));
    k.answer("unlock");
    const intents = await Promise.all(calls);
    expect(new Set(intents.map((intent) => intent.id)).size).toBe(1);
    expect(await recoveries.list(f.scope, "run-src")).toHaveLength(1);
  });

  it("keeps the synchronous calls on macOS and Windows", async () => {
    const f = fixture();
    for (const platform of ["darwin", "win32"] as const) {
      const k = keyring(f.key);
      k.answer("unlock");
      await expect(new AdmissionIntents(f.path, k.encryption, platform).list(f.scope)).rejects.toThrow(
        "synchronous keyring call on Linux",
      );
      expect(k.encryption.isAsyncEncryptionAvailable).not.toHaveBeenCalled();
    }
  });
});
