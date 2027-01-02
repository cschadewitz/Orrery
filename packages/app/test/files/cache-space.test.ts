/** The space the person allows, clearing it, and what is remembered of each file (#2546), on a real folder. */
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { FileRef, FileView } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FileCache, type FileCacheOptions } from "../../src/main/files/cache.js";
import { MAX_REMEMBERED } from "../../src/main/files/remembered.js";
import { sha256 } from "./fake-daemon.js";

let dir: string;
const reports: string[] = [];
beforeEach(() => {
  dir = join(mkdtempSync(join(tmpdir(), "orrery-files-")), "cache");
  reports.length = 0;
});
afterEach(() => {
  rmSync(join(dir, ".."), { recursive: true, force: true });
  expect(reports).toEqual([]);
});

const cache = (options: Partial<FileCacheOptions> = {}) =>
  new FileCache({ dir, onError: (message) => reports.push(message), ...options });
const bytes = (fill: string) => Buffer.alloc(1000, fill);
const files = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));
const artifact = (id: string): FileRef => ({ kind: "artifact", artifactId: id });
const view = (id: string, content: Buffer): FileView => ({
  ref: artifact(id),
  name: `${id}.png`,
  mediaType: "image/png",
  size: content.length,
  contentHash: sha256(content),
});

async function keep(into: FileCache, content: Buffer, holder = "one"): Promise<string> {
  const hash = sha256(content);
  const staged = await into.stage(hash, content.length, holder);
  await staged.write(0, content);
  expect(await staged.finish()).toBe(true);
  await staged.close();
  return hash;
}
/** A file that is here, and that `workspace` gave this connection as the record `id`. */
async function given(into: FileCache, id: string, holder = "one", workspace = "w", at = 5): Promise<FileView> {
  const file = view(id, bytes(id));
  await keep(into, bytes(id), holder);
  await into.remember(holder, workspace, file, at);
  return file;
}

describe("the space for files", () => {
  it("evicts at once when it is lowered, the files used longest ago first", async () => {
    const one = cache();
    const [a, b] = [await keep(one, bytes("a")), await keep(one, bytes("b"))];
    expect(await one.usedBytes()).toBe(2000);
    await one.setMaxBytes(1999);
    expect(files()).toEqual([b]);
    expect(await one.usedBytes()).toBe(1000);
    expect(await one.holds(a, 1000, "one")).toBe(false);
  });

  it("never evicts a file that is being read, and evicts it when it is closed", async () => {
    const one = cache();
    const a = await keep(one, bytes("a"));
    const open = (await one.open(a, 1000, "one"))!;
    await one.setMaxBytes(0);
    expect(files()).toEqual([a]);
    expect(await open.read(0, 1000)).toEqual(bytes("a"));
    await open.close();
    await vi.waitFor(() => expect(files()).toEqual([]));
  });

  it("keeps nothing with none, not even an empty file, once what showed it is closed", async () => {
    const one = cache({ maxBytes: 0 });
    for (const content of [bytes("a"), Buffer.alloc(0)]) {
      const staged = await one.stage(sha256(content), content.length, "one");
      await staged.write(0, content);
      expect(await staged.finish()).toBe(true);
      expect(await staged.read(0, content.length)).toEqual(content);
      await staged.close();
      await vi.waitFor(() => expect(files()).toEqual([]));
    }
  });

  it("applies a lower one that was chosen while the app was closed", async () => {
    const first = cache();
    await keep(first, bytes("a"));
    await first.close();
    const one = cache({ maxBytes: 10 });
    expect(await one.usedBytes()).toBe(0);
    expect(files()).toEqual([]);
  });

  it("clears what nobody reads now, what somebody reads when they are done, and what was being fetched", async () => {
    const one = cache();
    const [a] = [await keep(one, bytes("a")), await keep(one, bytes("b"))];
    const open = (await one.open(a, 1000, "one"))!;
    const staged = await one.stage(sha256(bytes("c")), 1000, "one");
    await staged.write(0, bytes("c"));
    await one.clear();
    expect(files()).toEqual([a]);
    expect(await open.read(0, 1000)).toEqual(bytes("a"));
    expect(await staged.finish()).toBe(true);
    await staged.close();
    await open.close();
    await vi.waitFor(() => expect(files()).toEqual([]));
    // And it keeps files again from there.
    await keep(one, bytes("d"));
    expect(files()).toEqual([sha256(bytes("d"))]);
  });

  it("makes no folder to say that nothing is kept", async () => {
    const one = cache();
    expect(await one.usedBytes()).toBe(0);
    await one.setMaxBytes(0);
    await one.clear();
    expect(existsSync(dir)).toBe(false);
  });
});

describe("what a connection was last given", () => {
  it("is found again after a restart, for that connection, that record and that workspace", async () => {
    const first = cache();
    const file = await given(first, "a");
    await first.close();
    const one = cache();
    expect(await one.recall("one", artifact("a"), "w")).toMatchObject({ view: file, checkedAt: 5 });
    // Before a daemon said who it is, the connection's own last one is what there is.
    expect(await one.recall("one", artifact("a"), undefined)).toMatchObject({ view: file, checkedAt: 5 });
    expect(await one.recall("two", artifact("a"), "w")).toBeUndefined();
    expect(await one.recall("one", artifact("b"), "w")).toBeUndefined();
    expect(await one.recall("one", { kind: "media", runId: "a", mediaId: "a" }, "w")).toBeUndefined();
    expect(await one.recall("one", artifact("a"), "another")).toBeUndefined();
  });

  it("is not there for a file that is not, and goes with it", async () => {
    const one = cache();
    await keep(one, bytes("a"), "two");
    await one.remember("one", "w", view("a", bytes("a")), 5);
    expect(await one.recall("one", artifact("a"), "w")).toBeUndefined();

    await given(one, "b");
    await one.clear();
    expect(await one.recall("one", artifact("b"), "w")).toBeUndefined();
    await given(one, "c");
    await one.setMaxBytes(0);
    expect(await one.recall("one", artifact("c"), "w")).toBeUndefined();
    await one.setMaxBytes(5000);
    await given(one, "d");
    await one.forget("one");
    expect(await one.recall("one", artifact("d"), "w")).toBeUndefined();
  });

  it("goes with its file when the daemon gives the record no more, unless another record is the same file", async () => {
    const one = cache();
    const file = await given(one, "a");
    await one.remember("one", "w", { ...file, ref: artifact("same") }, 6);
    await one.disown("one", artifact("a"));
    expect(await one.recall("one", artifact("a"), "w")).toBeUndefined();
    expect(files()).toHaveLength(1);
    await one.disown("one", artifact("same"));
    expect(files()).toEqual([]);
  });

  it("goes when the connection turns out to lead to another workspace", async () => {
    const one = cache();
    await given(one, "a");
    await given(one, "b", "two");
    await one.rememberOnly("one", "another");
    expect(await one.recall("one", artifact("a"), undefined)).toBeUndefined();
    expect(await one.recall("two", artifact("b"), "w")).toBeDefined();
  });

  it("is written privately and whole, in words only for the file's own name, past a staging file it did not make", async () => {
    const inert = `index.json.${"a".repeat(32)}.${"b".repeat(32)}.tmp`;
    const first = cache();
    await given(first, "a", "one", "the-workspace");
    writeFileSync(join(dir, inert), "someone else's");
    await first.close();
    const index = readFileSync(join(dir, "index.json"), "utf8");
    expect(index).toContain("a.png");
    expect(index).not.toContain("the-workspace");
    expect(index).not.toContain("artifactId");
    expect(JSON.parse(index)).toMatchObject({
      version: 2,
      remembered: [[expect.stringMatching(/^[0-9a-f]{64}$/), {}]],
    });
    if (process.platform !== "win32") expect(statSync(join(dir, "index.json")).mode & 0o777).toBe(0o600);
    expect(readdirSync(dir).filter((name) => name.endsWith(".tmp"))).toEqual([inert]);
    expect(readFileSync(join(dir, inert), "utf8")).toBe("someone else's");
  });

  it("is bounded: the ones the daemon was asked about longest ago go first", async () => {
    const one = cache();
    const file = await given(one, "a", "one", "w", 1_000_000);
    for (let i = 0; i < MAX_REMEMBERED + 5; i += 1)
      await one.remember("one", "w", { ...file, ref: artifact(`r${i}`) }, i);
    await one.close();
    const { remembered } = JSON.parse(readFileSync(join(dir, "index.json"), "utf8")) as { remembered: unknown[] };
    expect(remembered).toHaveLength(MAX_REMEMBERED);
    const next = cache();
    expect(await next.recall("one", artifact("r0"), "w")).toBeUndefined();
    expect(await next.recall("one", artifact(`r${MAX_REMEMBERED + 4}`), "w")).toBeDefined();
    expect(await next.recall("one", artifact("a"), "w")).toBeDefined();
  });

  it("reads an index from before it, which remembered nothing", async () => {
    const first = cache();
    const hash = await keep(first, bytes("a"));
    await first.close();
    const path = join(dir, "index.json");
    const { remembered: _, ...before } = JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>;
    writeFileSync(path, JSON.stringify(before));
    const one = cache();
    expect(await one.holds(hash, 1000, "one")).toBe(true);
    expect(await one.recall("one", artifact("a"), "w")).toBeUndefined();
  });
});
