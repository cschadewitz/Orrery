import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ownRollbackState } from "@orrery/protocol/update-go-back";
import {
  ATTEMPTS_DIR,
  GoBackRecordSchema,
  PREDECESSOR_FILE,
  prepareGoBack,
  RECORD_FILE,
  type PrepareGoBackInput,
} from "../src/main/update-go-back-prepare.js";

let root: string;
let provenance: string;
let cache: string;
const bytes = "the 0.9.0 installer";
const sha = (text: string) => createHash("sha512").update(text).digest("base64");
const handoff = { reservationId: "1b4e28ba-2fa1-41d2-883f-0016d3cca427", claimHash: "a".repeat(64) };

/** A provenance record for 0.9.0, as a stage 3 promotion would leave it. */
function provenanceFor(state: "known-good" | "pending", digest = sha(bytes), size = bytes.length) {
  mkdirSync(provenance, { recursive: true });
  writeFileSync(
    join(provenance, "0.9.0-x64.json"),
    JSON.stringify({
      version: 1,
      kind: "orrery-installer-provenance",
      appVersion: "0.9.0",
      arch: "x64",
      sha512: digest,
      size,
      origin: "https://feed.example",
      installedIdentity: { sha512: sha("0.9.0 manifest"), files: 120 },
      state,
      recordedAt: "2026-12-01T00:00:00.000Z",
      ...(state === "known-good" ? { knownGoodAt: "2026-12-02T00:00:00.000Z" } : {}),
    }),
  );
}
const input = (patch: Partial<PrepareGoBackInput> = {}): PrepareGoBackInput => ({
  root,
  provenanceDir: provenance,
  cacheInstaller: cache,
  from: "0.9.0",
  to: "0.9.1",
  arch: "x64",
  state: ownRollbackState("45.5.0"),
  handoff,
  now: () => new Date("2026-12-08T05:00:00Z"),
  ...patch,
});
const attempts = () => (existsSync(join(root, ATTEMPTS_DIR)) ? readdirSync(join(root, ATTEMPTS_DIR)) : []);

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "orrery-go-back-"));
  provenance = join(root, "provenance");
  cache = join(root, "cache-installer.exe");
  writeFileSync(cache, bytes);
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

describe("go-back preparation (#995 stage 2)", () => {
  it("copies the known-good installer privately and writes the record", async () => {
    provenanceFor("known-good");
    const result = await prepareGoBack(input());
    expect(result.outcome).toBe("prepared");
    if (result.outcome !== "prepared") return;
    expect(GoBackRecordSchema.parse(JSON.parse(readFileSync(join(result.directory, RECORD_FILE), "utf8")))).toEqual(
      result.record,
    );
    expect(result.record).toMatchObject({
      from: "0.9.0",
      to: "0.9.1",
      arch: "x64",
      predecessor: { sha512: sha(bytes), size: bytes.length },
      state: { storeEpoch: "operator-journals-v4", electronMajor: 45 },
      handoff,
      createdAt: "2026-12-08T05:00:00.000Z",
    });
    expect(readFileSync(join(result.directory, PREDECESSOR_FILE), "utf8")).toBe(bytes);
    // The cache changing afterwards does not change the checked copy.
    writeFileSync(cache, "something else");
    expect(readFileSync(join(result.directory, PREDECESSOR_FILE), "utf8")).toBe(bytes);
  });

  it("never trusts the cache on its own: pending or missing provenance writes nothing", async () => {
    expect(await prepareGoBack(input())).toEqual({ outcome: "skipped", reason: "no-known-good" });
    provenanceFor("pending");
    expect(await prepareGoBack(input())).toEqual({ outcome: "skipped", reason: "no-known-good" });
    expect(attempts()).toEqual([]);
  });

  it("leaves nothing behind when the cache holds other bytes or nothing", async () => {
    provenanceFor("known-good");
    writeFileSync(cache, "a different installer");
    expect(await prepareGoBack(input())).toEqual({ outcome: "skipped", reason: "mismatch" });
    rmSync(cache);
    expect(await prepareGoBack(input())).toEqual({ outcome: "skipped", reason: "no-cache-installer" });
    expect(attempts()).toEqual([]);
  });

  it.each([
    ["no handoff", { handoff: undefined }, "no-handoff"],
    ["a malformed handoff", { handoff: { reservationId: "x", claimHash: "y" } }, "no-handoff"],
    ["an unknown state", { state: undefined }, "invalid"],
    ["the same version", { to: "0.9.0" }, "invalid"],
    ["an unsupported arch", { arch: "ia32" }, "invalid"],
    ["a version that is a path", { to: "../0.9.1" }, "invalid"],
  ] as const)("skips with %s", async (_name, patch, reason) => {
    provenanceFor("known-good");
    expect(await prepareGoBack(input(patch as Partial<PrepareGoBackInput>))).toEqual({ outcome: "skipped", reason });
    expect(attempts()).toEqual([]);
  });

  it("never replaces a record: each preparation gets its own directory", async () => {
    provenanceFor("known-good");
    const first = await prepareGoBack(input());
    const second = await prepareGoBack(input());
    expect(first.outcome === "prepared" && second.outcome === "prepared").toBe(true);
    expect(attempts()).toHaveLength(2);
  });
});

describe("go-back preparation bounds and ownership (#995 stage 2, Cal's review)", () => {
  it("publishes nothing once the updater gave up, and removes only its own directory", async () => {
    provenanceFor("known-good");
    const abort = new AbortController();
    abort.abort();
    expect(await prepareGoBack(input({ signal: abort.signal }))).toEqual({ outcome: "skipped", reason: "aborted" });
    // Aborted while it was copying and hashing: the record is never published later.
    const late = new AbortController();
    const pending = prepareGoBack(input({ signal: late.signal }));
    late.abort();
    expect(await pending).toEqual({ outcome: "skipped", reason: "aborted" });
    // Aborted after the copy was made and checked, right before publishing: still nothing, and
    // the directory it created is gone.
    const lastMoment = new AbortController();
    const now = () => {
      lastMoment.abort();
      return new Date("2026-12-08T05:00:00Z");
    };
    expect(await prepareGoBack(input({ signal: lastMoment.signal, now }))).toEqual({
      outcome: "skipped",
      reason: "aborted",
    });
    expect(attempts()).toEqual([]);
  });

  it("keeps a stalled final publication off the event loop, so the updater's deadline still fires", async () => {
    provenanceFor("known-good");
    let published = false;
    const publish = vi.fn(() => new Promise<void>(() => undefined)); // the filesystem stalls here
    void prepareGoBack(input({ publish })).then(() => (published = true));
    // Wait until the stalled publication has begun, with timers still firing meanwhile.
    for (let turn = 0; turn < 200 && publish.mock.calls.length === 0; turn++)
      await new Promise((resolve) => setTimeout(resolve, 5));
    expect(publish).toHaveBeenCalledOnce();
    const fired = await Promise.race([
      new Promise((resolve) => setTimeout(() => resolve("timer fired"), 10)),
      new Promise(() => undefined),
    ]);
    expect(fired).toBe("timer fired");
    expect(published).toBe(false);
    // Nothing reached the record's path: a record that does land late is no evidence (stage 3).
    const [id] = attempts();
    expect(existsSync(join(root, ATTEMPTS_DIR, id!, RECORD_FILE))).toBe(false);
  });

  it("never removes an attempt it did not create", async () => {
    provenanceFor("known-good");
    const id = "6f1c2a7e-3b4d-4e5f-8a9b-0c1d2e3f4a5b";
    const existing = join(root, ATTEMPTS_DIR, id);
    mkdirSync(existing, { recursive: true });
    writeFileSync(join(existing, RECORD_FILE), "an earlier record");
    writeFileSync(join(existing, PREDECESSOR_FILE), "an earlier copy");
    expect(await prepareGoBack(input({ newId: () => id }))).toEqual({ outcome: "skipped", reason: "failed" });
    expect(readFileSync(join(existing, RECORD_FILE), "utf8")).toBe("an earlier record");
    expect(readFileSync(join(existing, PREDECESSOR_FILE), "utf8")).toBe("an earlier copy");
  });
});
