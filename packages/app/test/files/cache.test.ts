/** Files this computer already fetched (#2537), on a real folder. */
import { randomBytes } from "node:crypto";
import {
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FileCache, type FileCacheOptions } from "../../src/main/files/cache.js";
import { sha256 } from "./fake-daemon.js";

let dir: string;
const reports: string[] = [];
beforeEach(() => {
  dir = join(mkdtempSync(join(tmpdir(), "orrery-files-")), "cache");
  reports.length = 0;
});
afterEach(() => rmSync(join(dir, ".."), { recursive: true, force: true }));

const cache = (options: Partial<FileCacheOptions> = {}) =>
  new FileCache({ dir, onError: (message) => reports.push(message), ...options });

/** Put `bytes` in, as a transfer does, and let go of them. */
async function keep(into: FileCache, bytes: Buffer, holder = "one"): Promise<string> {
  const hash = sha256(bytes);
  const staged = await into.stage(hash, bytes.length, holder);
  await staged.write(0, bytes);
  expect(await staged.finish()).toBe(true);
  await staged.close();
  return hash;
}

async function contents(from: FileCache, hash: string, size: number, holder = "one"): Promise<Buffer | undefined> {
  const file = await from.open(hash, size, holder);
  if (!file) return undefined;
  const bytes = await file.read(0, size);
  await file.close();
  return bytes;
}

const files = () => readdirSync(dir).filter((name) => name !== "index.json");
const posix = process.platform !== "win32";

describe("what enters the cache", () => {
  it("keeps a file under its hash once all of it matches, private to the user, and finds it after a restart", async () => {
    const bytes = randomBytes(3_000_000);
    const first = cache();
    const staged = await first.stage(sha256(bytes), bytes.length, "one");
    await staged.write(1_000_000, bytes.subarray(1_000_000));
    expect(existsSync(join(dir, sha256(bytes)))).toBe(false);
    if (posix) expect(statSync(join(dir, files()[0]!)).mode & 0o777).toBe(0o600);
    await staged.write(0, bytes.subarray(0, 1_000_000));
    expect(await staged.finish()).toBe(true);
    // Still readable by whoever fetched it.
    expect(await staged.read(5, 10)).toEqual(bytes.subarray(5, 15));
    await staged.close();
    await first.close();

    expect(files()).toEqual([sha256(bytes)]);
    if (posix) {
      expect(statSync(dir).mode & 0o777).toBe(0o700);
      expect(statSync(join(dir, sha256(bytes))).mode & 0o777).toBe(0o600);
      expect(statSync(join(dir, "index.json")).mode & 0o777).toBe(0o600);
    }
    expect(await contents(cache(), sha256(bytes), bytes.length)).toEqual(bytes);
  });

  it("keeps nothing of a file whose hash is wrong", async () => {
    const one = cache();
    const staged = await one.stage(sha256(Buffer.from("right")), 5, "one");
    await staged.write(0, Buffer.from("wrong"));
    expect(await staged.finish()).toBe(false);
    await staged.close();
    expect(files()).toEqual([]);
    expect(await one.open(sha256(Buffer.from("right")), 5, "one")).toBeUndefined();
  });

  it("removes a file that was not finished when it is let go", async () => {
    const one = cache();
    const staged = await one.stage(sha256(Buffer.from("right")), 5, "one");
    await staged.write(0, Buffer.from("rig"));
    expect(files()).toHaveLength(1);
    await staged.close();
    expect(files()).toEqual([]);
  });

  it("lets two fetches of the same bytes both finish", async () => {
    const bytes = Buffer.from("same bytes");
    const hash = sha256(bytes);
    const one = cache();
    const [a, b] = [await one.stage(hash, bytes.length, "one"), await one.stage(hash, bytes.length, "two")];
    await Promise.all([a.write(0, bytes), b.write(0, bytes)]);
    expect(await Promise.all([a.finish(), b.finish()])).toEqual([true, true]);
    expect(await b.read(0, bytes.length)).toEqual(bytes);
    await Promise.all([a.close(), b.close()]);
    expect(files()).toEqual([hash]);
    // Both connections hold it now.
    await one.forget("one");
    expect(files()).toEqual([hash]);
    await one.forget("two");
    expect(files()).toEqual([]);
  });

  it("leaves a staging file it did not make, and removes the ones an earlier run of its own left", async () => {
    const bytes = Buffer.from("half");
    const crashed = cache();
    const staged = await crashed.stage(sha256(bytes), bytes.length, "one");
    await staged.write(0, bytes);
    const [left] = files();
    // Not in any index: the same shape of name, from a run this folder never recorded.
    const foreign = `${sha256(bytes)}.${"a".repeat(32)}.${"b".repeat(32)}.part`;
    writeFileSync(join(dir, foreign), "someone else's");
    writeFileSync(join(dir, `index.json.${"a".repeat(32)}.${"b".repeat(32)}.tmp`), "{}");
    writeFileSync(join(dir, "notes.txt"), "mine");

    const next = cache();
    expect(await next.open(sha256(bytes), bytes.length, "one")).toBeUndefined();
    expect(existsSync(join(dir, left!))).toBe(false);
    expect(readFileSync(join(dir, foreign), "utf8")).toBe("someone else's");
    expect(files().sort()).toEqual([foreign, `index.json.${"a".repeat(32)}.${"b".repeat(32)}.tmp`, "notes.txt"].sort());
    // And it is in nobody's way.
    await keep(next, bytes);
    expect(await contents(next, sha256(bytes), bytes.length)).toEqual(bytes);
    expect(readFileSync(join(dir, foreign), "utf8")).toBe("someone else's");
    await staged.close();
  });
});

describe("a damaged cache", () => {
  it("drops a file whose bytes changed on disk, and says so without its path", async () => {
    const one = cache();
    const hash = await keep(one, Buffer.from("original"));
    writeFileSync(join(dir, hash), "tampered");
    expect(await one.open(hash, 8, "one")).toBeUndefined();
    expect(files()).toEqual([]);
    expect(reports).toEqual(["A cached file was dropped"]);
    // Fetched again, it is kept again.
    await keep(one, Buffer.from("original"));
    expect(await contents(one, hash, 8)).toEqual(Buffer.from("original"));
  });

  it("does not follow a link put in a file's place", async () => {
    if (!posix) return;
    const one = cache();
    const bytes = Buffer.from("original");
    const hash = await keep(one, bytes);
    writeFileSync(join(dir, "elsewhere"), bytes);
    rmSync(join(dir, hash));
    symlinkSync(join(dir, "elsewhere"), join(dir, hash));
    expect(await one.open(hash, bytes.length, "one")).toBeUndefined();
    expect(readFileSync(join(dir, "elsewhere"))).toEqual(bytes);
  });

  it.each([
    ["not JSON", "{"],
    ["another shape", '{"version":1,"files":"all of them"}'],
    ["a later version", '{"version":3}'],
  ])("starts empty when the index is %s, and works again", async (_what, text) => {
    const hash = await keep(cache(), Buffer.from("orphan"));
    writeFileSync(join(dir, "index.json"), text);
    const one = cache();
    expect(await one.open(hash, 6, "one")).toBeUndefined();
    expect(files()).toEqual([]);
    expect(reports).toEqual(["The file cache's index could not be read, so the cache was emptied"]);
    await keep(one, Buffer.from("orphan"));
    expect(await contents(one, hash, 6)).toEqual(Buffer.from("orphan"));
  });

  it("starts empty after an index whose holders may only have named a file, and says nothing", async () => {
    const first = cache();
    const hash = await keep(first, Buffer.from("named by two"));
    await first.close();
    const index = JSON.parse(readFileSync(join(dir, "index.json"), "utf8")) as { runs: string[]; files: object[] };
    const old = { ...index, version: 1, files: index.files.map((file) => ({ ...file, holders: ["one", "two"] })) };
    writeFileSync(join(dir, "index.json"), JSON.stringify(old));
    writeFileSync(join(dir, `${hash}.${index.runs[0]}.${"b".repeat(32)}.part`), "half");
    writeFileSync(join(dir, "not-the-caches.txt"), "stays");
    const one = cache();
    for (const holder of ["one", "two"]) expect(await one.open(hash, 12, holder)).toBeUndefined();
    expect(files()).toEqual(["not-the-caches.txt"]);
    expect(reports).toEqual([]);
    await keep(one, Buffer.from("named by two"));
    await one.close();
    expect(await contents(cache(), hash, 12)).toEqual(Buffer.from("named by two"));
  });

  it("forgets a file that is gone, and deletes one the index does not name", async () => {
    const first = cache();
    const [gone, stays] = [await keep(first, Buffer.from("gone")), await keep(first, Buffer.from("stays"))];
    await first.close();
    rmSync(join(dir, gone));
    const stray = sha256(Buffer.from("stray"));
    writeFileSync(join(dir, stray), "stray");
    const one = cache();
    expect(await one.open(gone, 4, "one")).toBeUndefined();
    expect(await one.open(stray, 5, "one")).toBeUndefined();
    expect(files()).toEqual([stays]);
  });

  it("refuses to start in a folder it cannot use, and tries again the next time", async () => {
    writeFileSync(join(dir, "..", "blocked"), "a file");
    const one = cache({ dir: join(dir, "..", "blocked") });
    await expect(one.stage(sha256(Buffer.from("x")), 1, "one")).rejects.toThrow();
    rmSync(join(dir, "..", "blocked"));
    await (await one.stage(sha256(Buffer.from("x")), 1, "one")).close();
  });
});

describe("the size cap", () => {
  const bytes = (fill: string) => Buffer.alloc(1000, fill);

  it("drops the files used longest ago first, also as a restart remembers it", async () => {
    const first = cache({ maxBytes: 3000 });
    const [a, b, c] = [await keep(first, bytes("a")), await keep(first, bytes("b")), await keep(first, bytes("c"))];
    await contents(first, a, 1000);
    await first.close();

    const one = cache({ maxBytes: 3000 });
    const d = await keep(one, bytes("d"));
    expect(files().sort()).toEqual([a, c, d].sort());
    expect(await one.open(b, 1000, "one")).toBeUndefined();
  });

  it("never drops a file that is open, and trims once it is closed", async () => {
    const one = cache({ maxBytes: 1000 });
    const a = await keep(one, bytes("a"));
    const open = (await one.open(a, 1000, "one"))!;
    const staged = await one.stage(sha256(bytes("b")), 1000, "one");
    await staged.write(0, bytes("b"));
    expect(await staged.finish()).toBe(true);
    expect(await open.read(0, 1000)).toEqual(bytes("a"));
    expect(files()).toContain(a);
    await open.close();
    await staged.close();
    await one.close();
    expect(files()).toEqual([sha256(bytes("b"))]);
  });
});

describe("whose files they are", () => {
  it("deletes what only a removed connection held, now and at the next start", async () => {
    const first = cache();
    const [mine, shared] = [await keep(first, Buffer.from("mine")), await keep(first, Buffer.from("shared"))];
    await keep(first, Buffer.from("shared"), "two");
    await first.close();
    const one = cache();
    await one.forget("one");
    expect(files()).toEqual([shared]);
    expect(await one.open(mine, 4, "one")).toBeUndefined();
    await one.close();
    await cache().keepOnly(new Set(["three"]));
    expect(files()).toEqual([]);
  });

  it("does not give a connection a file that only another one brought", async () => {
    const one = cache();
    const hash = await keep(one, Buffer.from("mine"));
    expect(await one.open(hash, 4, "two")).toBeUndefined();
    expect(await one.holds(hash, 4, "two")).toBe(false);
    await keep(one, Buffer.from("mine"), "two");
    expect(await contents(one, hash, 4, "two")).toEqual(Buffer.from("mine"));
    expect(files()).toEqual([hash]);
  });

  it("makes no folder when there is nothing to forget", async () => {
    await cache().forget("one");
    await cache().keepOnly(new Set());
    expect(existsSync(dir)).toBe(false);
  });

  it("does not keep a file for a connection that was forgotten while it was fetched", async () => {
    const one = cache();
    const bytes = Buffer.from("late");
    const staged = await one.stage(sha256(bytes), bytes.length, "one");
    await staged.write(0, bytes);
    await one.keepOnly(new Set(["two"]));
    expect(await staged.finish()).toBe(true);
    expect(await staged.read(0, 4)).toEqual(bytes);
    await staged.close();
    expect(files()).toEqual([]);
  });
});
