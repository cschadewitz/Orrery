// Feedback trigger bindings (#449; experimental `feedback-triggers`, #1852): one binding per
// repository per workspace, revisioned, durable, failing closed on a damaged file.
import { mkdtemp, readFile, rm, stat, writeFile, mkdir } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding } from "@orrery/core";
import {
  FEEDBACK_BINDINGS_FILE,
  FileFeedbackBindingStore,
  InMemoryFeedbackBindingStore,
  newFeedbackBindingId,
  type FeedbackBindingStore,
} from "../src/feedback-binding-store.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;

const binding = (patch: Partial<FeedbackBinding> = {}): FeedbackBinding =>
  FeedbackBindingSchema.parse({
    v: 1,
    bindingId: "fb-0000000000000001",
    revision: 1,
    provider: "github",
    repositoryId: 7001,
    repositoryName: "acme/widgets",
    workspaceId: "ws_1",
    state: "enrolling",
    reviewers: [{ id: 5001, login: "reviewer-a" }],
    tokenAccountId: 6001,
    sourceSecret: "gh-read",
    publishSecret: "gh-write",
    workflowId: "address-feedback",
    agentId: "codex",
    verify: [["pnpm", "test"]],
    profileDigest: digest("d"),
    ...patch,
  });

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-feedback-bindings-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const backends: [string, () => FeedbackBindingStore][] = [
  ["memory", () => new InMemoryFeedbackBindingStore()],
  ["file", () => FileFeedbackBindingStore.forConfigDir(dir)],
];

describe.each(backends)("FeedbackBindingStore (%s)", (_name, open) => {
  it("creates at revision 1 and reads it back by id and by repository", async () => {
    const store = open();
    expect(await store.list()).toEqual([]);
    await store.create(binding());
    expect(await store.get("fb-0000000000000001")).toEqual(binding());
    expect(await store.forRepository("ws_1", 7001)).toEqual(binding());
    expect(await store.forRepository("ws_2", 7001)).toBeUndefined();
  });

  it("holds one binding per repository per workspace, and one per id", async () => {
    const store = open();
    await store.create(binding());
    await expect(store.create(binding({ bindingId: "fb-0000000000000002" }))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringContaining("one binding per repository"),
    });
    await expect(store.create(binding({ repositoryId: 7002 }))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    // The same repository in another workspace is another binding.
    await store.create(binding({ bindingId: "fb-0000000000000003", workspaceId: "ws_2" }));
    expect(await store.list()).toHaveLength(2);
  });

  it("refuses a new binding that is not at revision 1", async () => {
    await expect(open().create(binding({ revision: 2 }))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("updates by compare-and-swap on the revision", async () => {
    const store = open();
    await store.create(binding());
    const next = await store.update("fb-0000000000000001", 1, (b) => ({ ...b, sourceSecret: "gh-read-2" }));
    expect(next).toMatchObject({ revision: 2, sourceSecret: "gh-read-2" });
    await expect(store.update("fb-0000000000000001", 1, (b) => b)).rejects.toMatchObject({ code: "REVISION_STALE" });
    expect(await store.get("fb-0000000000000001")).toMatchObject({ revision: 2 });
  });

  it("never lets a change alter the binding's identity or break its schema", async () => {
    const store = open();
    await store.create(binding());
    for (const patch of [{ repositoryId: 7002 }, { workspaceId: "ws_2" }, { bindingId: "fb-x" }])
      await expect(store.update("fb-0000000000000001", 1, (b) => ({ ...b, ...patch }))).rejects.toMatchObject({
        code: "CONFIG_INVALID",
      });
    // An enabled binding needs a baseline.
    await expect(store.update("fb-0000000000000001", 1, (b) => ({ ...b, state: "enabled" }))).rejects.toThrow();
    expect(await store.get("fb-0000000000000001")).toEqual(binding());
  });

  it("removes at the expected revision only", async () => {
    const store = open();
    await store.create(binding());
    await expect(store.remove("fb-0000000000000001", 2)).rejects.toMatchObject({ code: "REVISION_STALE" });
    await store.remove("fb-0000000000000001", 1);
    expect(await store.list()).toEqual([]);
    await expect(store.remove("fb-0000000000000001", 1)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("hands out copies", async () => {
    const store = open();
    await store.create(binding());
    const read = (await store.get("fb-0000000000000001"))!;
    read.reviewers.push({ id: 1, login: "x" });
    expect((await store.get("fb-0000000000000001"))!.reviewers).toHaveLength(1);
  });
});

describe("FileFeedbackBindingStore", () => {
  const file = () => join(dir, "auth", FEEDBACK_BINDINGS_FILE);

  it("writes owner-only, in the auth directory beside the config", async () => {
    await FileFeedbackBindingStore.forConfigDir(dir).create(binding());
    if (process.platform !== "win32") {
      expect((await stat(file())).mode & 0o777).toBe(0o600);
      expect((await stat(join(dir, "auth"))).mode & 0o777).toBe(0o700);
    }
    expect(JSON.parse(await readFile(file(), "utf8"))).toEqual({ version: 1, bindings: [binding()] });
  });

  it("reads without writing: no directory, no file, no lock", async () => {
    const store = FileFeedbackBindingStore.forConfigDir(dir);
    expect(await store.list()).toEqual([]);
    expect(await store.get("fb-0000000000000001")).toBeUndefined();
    expect(existsSync(join(dir, "auth"))).toBe(false);
  });

  it("fails closed on a damaged file, for reads and writes alike", async () => {
    await mkdir(join(dir, "auth"));
    const store = FileFeedbackBindingStore.forConfigDir(dir);
    for (const text of ["{", JSON.stringify({ version: 1, bindings: [{ ...binding(), state: "enabled" }] })]) {
      await writeFile(file(), text);
      await expect(store.list()).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      await expect(store.create(binding({ bindingId: "fb-2", repositoryId: 9 }))).rejects.toMatchObject({
        code: "CONFIG_INVALID",
      });
      expect(await readFile(file(), "utf8")).toBe(text);
    }
  });

  it("lets one of two writers at the same revision win, and refuses the other", async () => {
    const a = FileFeedbackBindingStore.forConfigDir(dir);
    const b = FileFeedbackBindingStore.forConfigDir(dir);
    await a.create(binding());
    const results = await Promise.allSettled([
      a.update("fb-0000000000000001", 1, (x) => ({ ...x, sourceSecret: "a" })),
      b.update("fb-0000000000000001", 1, (x) => ({ ...x, sourceSecret: "b" })),
    ]);
    expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
    expect(results.find((r) => r.status === "rejected")).toMatchObject({ reason: { code: "REVISION_STALE" } });
    expect(await a.get("fb-0000000000000001")).toMatchObject({ revision: 2 });
  });
});

describe("newFeedbackBindingId", () => {
  it("is short enough to name a principal and never repeats", () => {
    const ids = new Set(Array.from({ length: 100 }, newFeedbackBindingId));
    expect(ids.size).toBe(100);
    for (const id of ids) expect(id).toMatch(/^fb-[0-9a-f]{16}$/);
  });
});
