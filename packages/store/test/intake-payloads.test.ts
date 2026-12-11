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
  type IntakePayloadOwner,
  type IntakePayloadStore,
} from "@orrery/store";
import type { FeedbackDigest } from "@orrery/core";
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

/** The journal event a stored payload belongs to, as a reader would hold it. */
const ownerOf = (
  payload: FeedbackPayload,
  stored: { payloadRef: string; contentDigest: FeedbackDigest },
  overrides: Partial<IntakePayloadOwner> = {},
): IntakePayloadOwner => ({
  source: { provider: "github", bindingId: "b1", repositoryId: REPO },
  kind: payload.kind,
  nativeId: payload.nativeId,
  contentDigest: stored.contentDigest,
  payloadRef: stored.payloadRef,
  ...(payload.kind === "review" ? { reviewState: payload.state } : {}),
  ...(payload.kind === "review_comment" && payload.reviewId !== null ? { reviewId: payload.reviewId } : {}),
  ...overrides,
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
    expect(await store.get(ownerOf(review("please fix"), first))).toEqual(review("please fix"));
    const absent = {
      payloadRef: `github-${REPO}/${"0".repeat(64)}`,
      contentDigest: `sha256:${"0".repeat(64)}` as const,
    };
    expect(await store.get(ownerOf(review("please fix"), absent))).toBeUndefined();
    await expect(
      store.get(ownerOf(review("please fix"), { ...first, payloadRef: "../../etc/passwd" })),
    ).rejects.toMatchObject({ details: { reason: "payload-ref" } });
  });

  it("reads a payload only for the event it belongs to, checked before anything is opened", async () => {
    const store = await open();
    const payload = review("please fix");
    const stored = await store.put(REPO, payload);
    const other = await store.put(REPO, review("something else", 502));
    const elsewhere = await store.put(3_000, payload);
    const refused = (owner: IntakePayloadOwner, reason: string) =>
      expect(store.get(owner)).rejects.toMatchObject({ code: "INBOX_INVALID", details: { reason } });
    // A reference to another repository's copy of the very same content: refused by the event's repository.
    await refused(ownerOf(payload, { ...stored, payloadRef: elsewhere.payloadRef }), "payload-ref");
    // The event's repository is another one than the reference names.
    await refused(
      ownerOf(payload, stored, { source: { provider: "github", bindingId: "b1", repositoryId: 3_000 } }),
      "payload-ref",
    );
    // A reference to another payload than the event's recorded digest.
    await refused(ownerOf(payload, { ...stored, payloadRef: other.payloadRef }), "payload-ref");
    await refused(ownerOf(payload, { ...stored, contentDigest: other.contentDigest }), "payload-ref");
    await refused(ownerOf(payload, stored, { payloadRef: undefined }), "payload-ref");
    // A consistent reference, but the event is another one than the feedback stored under it.
    await refused(ownerOf(payload, stored, { nativeId: 999 }), "payload-mismatch");
    await refused(ownerOf(payload, stored, { reviewState: "COMMENTED" }), "payload-mismatch");
    await refused(ownerOf(payload, stored, { kind: "issue_comment", reviewState: undefined }), "payload-mismatch");

    const inline: FeedbackPayload = {
      kind: "review_comment",
      nativeId: 7,
      reviewId: 501,
      path: "a.ts",
      line: 1,
      body: "x",
    };
    const inlineStored = await store.put(REPO, inline);
    expect(await store.get(ownerOf(inline, inlineStored))).toEqual(inline);
    await refused(ownerOf(inline, inlineStored, { reviewId: 502 }), "payload-mismatch");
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
    expect(await store.get(event)).toEqual(first.payload);
    await expect(
      observeWithPayload({ journal, payloads: store }, scanObservation(first), second.payload),
    ).rejects.toMatchObject({ details: { reason: "payload" } });
  });

  it("refuses at the write a payload whose review state or parent review is not the observation's", async () => {
    const store = await open();
    const journal = inMemoryIntakeJournal();
    const [first] = SCAN;
    const stores = { journal, payloads: store };
    // Same kind and id, another state: the observation would say CHANGES_REQUESTED over COMMENTED text.
    await expect(
      observeWithPayload(stores, scanObservation(first), { ...first.payload, state: "COMMENTED" }),
    ).rejects.toMatchObject({ code: "INBOX_INVALID", details: { reason: "payload" } });
    const inline = {
      ...scanObservation(first),
      kind: "review_comment" as const,
      nativeId: 9,
      reviewState: undefined,
      reviewId: 501,
    };
    const body = { kind: "review_comment" as const, nativeId: 9, path: "a.ts", line: 3, body: "here" };
    for (const reviewId of [502, null])
      await expect(observeWithPayload(stores, inline, { ...body, reviewId })).rejects.toMatchObject({
        details: { reason: "payload" },
      });
    expect(await journal.events(REPO)).toEqual([]);
    expect((await observeWithPayload(stores, inline, { ...body, reviewId: 501 })).fresh).toBe(true);
  });
});

describe("protected intake payloads on disk", () => {
  it("keeps no reviewer text in plain sight, and refuses a payload that does not match its name", async () => {
    const dir = await storeDir();
    const store = new ProtectedIntakePayloadStore(dir);
    const stored = await store.put(REPO, review("a secret-looking sentence"));
    const sourceDir = join(dir, INTAKE_PAYLOAD_DIR, `github-${REPO}`);
    const names = await readdir(sourceDir);
    const [file] = names.filter((n) => n.endsWith(".json"));
    expect(await readFile(join(sourceDir, file!), "utf8")).not.toContain("secret-looking");
    // Another payload's record under this name: authenticated by the name, so it is refused.
    const other = await store.put(REPO, review("something else", 502));
    const otherFile = `${other.payloadRef.split("/")[1]}.json`;
    await writeFile(join(sourceDir, file!), await readFile(join(sourceDir, otherFile)));
    await expect(store.get(ownerOf(review("a secret-looking sentence"), stored))).rejects.toThrow();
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
    for (const { event } of events) expect(await payloads.get(event)).toBeDefined();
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
