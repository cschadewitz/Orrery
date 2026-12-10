/**
 * Protected intake payloads (#450, feedback triggers #1852): content-addressed, encrypted and
 * verified, bounded, and written before the journal record that names them. The kill-point cases
 * run one scan in a real child process that SIGKILLs itself at each boundary (payload, record,
 * checkpoint), then rerun the same scan in a fresh store handle, as a restarted daemon would.
 */
import { execFile } from "node:child_process";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import {
  feedbackContentDigest,
  InMemoryIntakePayloadStore,
  inMemoryIntakeJournal,
  INTAKE_PAYLOAD_DIR,
  INTAKE_PAYLOAD_MAX_BYTES,
  jsonlIntakeJournal,
  observeWithPayload,
  ProtectedIntakePayloadStore,
  type FeedbackPayload,
  type IntakePayloadStore,
} from "@orrery/store";
import { SCAN, scanCheckpoint, scanObservation } from "./fixtures/intake-scan.js";

const REPO = 2_000;
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function storeDir() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-intake-payloads-"));
  dirs.push(dir);
  return dir;
}

const review = (body: string, nativeId = 501): FeedbackPayload => ({
  kind: "review",
  nativeId,
  state: "CHANGES_REQUESTED",
  body,
});

describe.each([
  ["memory", async () => new InMemoryIntakePayloadStore() as IntakePayloadStore],
  ["protected files", async () => new ProtectedIntakePayloadStore(await storeDir()) as IntakePayloadStore],
])("intake payloads: %s", (_name, open) => {
  it("names a payload by its content digest, writes it once and reads it back", async () => {
    const store = await open();
    const first = await store.put(REPO, review("please fix"));
    expect(first.contentDigest).toBe(feedbackContentDigest(review("please fix")));
    expect(first.payloadRef).toBe(`github-${REPO}/${first.contentDigest.slice(7)}`);
    expect(first.fresh).toBe(true);
    expect(
      await store.put(REPO, { body: "please fix", state: "CHANGES_REQUESTED", nativeId: 501, kind: "review" }),
    ).toEqual({ ...first, fresh: false });
    expect(await store.get(first.payloadRef)).toEqual(review("please fix"));
    expect(await store.get(`github-${REPO}/${"0".repeat(64)}`)).toBeUndefined();
    await expect(store.get("../../etc/passwd")).rejects.toMatchObject({ details: { reason: "payload-ref" } });
  });

  it("refuses a payload over the bound, or one that is not feedback, before writing anything", async () => {
    const store = await open();
    await expect(store.put(REPO, review("x".repeat(INTAKE_PAYLOAD_MAX_BYTES)))).rejects.toMatchObject({
      code: "INBOX_INVALID",
      details: { reason: "payload-too-large" },
    });
    await expect(store.put(REPO, { kind: "review", nativeId: 1 } as never)).rejects.toMatchObject({
      details: { reason: "payload" },
    });
  });

  it("journals the payload first, then the record naming it", async () => {
    const store = await open();
    const [first, second] = SCAN;
    const journal = inMemoryIntakeJournal();
    const { event } = await observeWithPayload({ journal, payloads: store }, scanObservation(first), first.payload);
    expect(event.contentDigest).toBe(feedbackContentDigest(first.payload));
    expect(await store.get(event.payloadRef!)).toEqual(first.payload);
    await expect(
      observeWithPayload({ journal, payloads: store }, scanObservation(first), second.payload),
    ).rejects.toMatchObject({ details: { reason: "payload" } });
  });
});

describe("protected intake payloads on disk", () => {
  it("keeps no reviewer text in plain sight, and refuses a payload that does not match its name", async () => {
    const dir = await storeDir();
    const store = new ProtectedIntakePayloadStore(dir);
    const { payloadRef } = await store.put(REPO, review("a secret-looking sentence"));
    const sourceDir = join(dir, INTAKE_PAYLOAD_DIR, `github-${REPO}`);
    const names = await readdir(sourceDir);
    const [file] = names.filter((n) => n.endsWith(".json"));
    expect(await readFile(join(sourceDir, file!), "utf8")).not.toContain("secret-looking");
    // Another payload's record under this name: authenticated by the name, so it is refused.
    const other = await store.put(REPO, review("something else", 502));
    const otherFile = `${other.payloadRef.split("/")[1]}.json`;
    await writeFile(join(sourceDir, file!), await readFile(join(sourceDir, otherFile)));
    await expect(store.get(payloadRef)).rejects.toThrow();
  });
});

describe("kill points: payload, record, checkpoint (crash-resume child)", () => {
  const script = fileURLToPath(new URL("./fixtures/intake-scan-writer.ts", import.meta.url));
  const bundle = () => childBundle("intake-scan-writer", { entries: { writer: script } })?.writer;
  async function scanInChild(dir: string, stop: string) {
    const entry = bundle();
    try {
      const { stdout } = await promisify(execFile)(
        process.execPath,
        [...(entry ? [entry] : ["--import", "tsx", script]), dir, stop],
        { timeout: 30_000 },
      );
      return { killed: false, stdout };
    } catch (error) {
      const e = error as { signal?: string; code?: number };
      if (e.signal === "SIGKILL" || e.code === 87) return { killed: true, stdout: "" };
      throw error;
    }
  }
  /** The same scan again, in this process, on fresh handles: what a restarted daemon does. */
  async function rescan(dir: string) {
    const stores = { journal: jsonlIntakeJournal(dir), payloads: new ProtectedIntakePayloadStore(dir) };
    const fresh: boolean[] = [];
    for (const r of SCAN) fresh.push((await observeWithPayload(stores, scanObservation(r), r.payload)).fresh);
    const generation = (await stores.journal.checkpoint(REPO))?.generation ?? 0;
    await stores.journal.writeCheckpoint(scanCheckpoint(), generation);
    return { fresh, stores };
  }
  /** What every boundary must leave: no checkpoint without both records, and every record's payload readable. */
  async function consistent(dir: string) {
    const journal = jsonlIntakeJournal(dir);
    const payloads = new ProtectedIntakePayloadStore(dir);
    const events = await journal.events(REPO);
    const checkpoint = await journal.checkpoint(REPO);
    if (checkpoint) expect(events.map((e) => e.event.nativeId)).toEqual([501, 502]);
    for (const { event } of events) expect(await payloads.get(event.payloadRef!)).toBeDefined();
    return { events, checkpoint };
  }

  it("after the payload: an orphan payload, no record, no checkpoint; the rescan journals both", async () => {
    const dir = await storeDir();
    expect((await scanInChild(dir, "after-payload")).killed).toBe(true);
    const left = await consistent(dir);
    expect(left).toMatchObject({ events: [], checkpoint: undefined });
    const { fresh, stores } = await rescan(dir);
    expect(fresh).toEqual([true, true]);
    expect((await stores.journal.events(REPO)).map((e) => e.event.observationSeq)).toEqual([0, 1]);
    expect(await stores.journal.checkpoint(REPO)).toMatchObject({ generation: 1 });
  });

  it("after the records: both records, no checkpoint; the rescan adds nothing but the checkpoint", async () => {
    const dir = await storeDir();
    expect((await scanInChild(dir, "after-record")).killed).toBe(true);
    const left = await consistent(dir);
    expect(left.events).toHaveLength(2);
    expect(left.checkpoint).toBeUndefined();
    const { fresh, stores } = await rescan(dir);
    expect(fresh).toEqual([false, false]);
    expect(await stores.journal.events(REPO)).toHaveLength(2);
    expect(await stores.journal.checkpoint(REPO)).toMatchObject({ generation: 1 });
  });

  it("after the checkpoint: everything; the rescan only closes a second scan", async () => {
    const dir = await storeDir();
    expect((await scanInChild(dir, "after-checkpoint")).killed).toBe(true);
    const left = await consistent(dir);
    expect(left.checkpoint).toMatchObject({ generation: 1 });
    const { fresh, stores } = await rescan(dir);
    expect(fresh).toEqual([false, false]);
    expect(await stores.journal.checkpoint(REPO)).toMatchObject({ generation: 2 });
  });

  it("without a crash: the scan completes in the child", async () => {
    const dir = await storeDir();
    expect(await scanInChild(dir, "none")).toEqual({ killed: false, stdout: "done" });
    expect((await consistent(dir)).checkpoint).toMatchObject({ generation: 1 });
  });
});
