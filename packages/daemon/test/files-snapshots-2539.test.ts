/** The private folder whole copies of workspace files are kept in (#2539): `files/snapshots.ts`. */
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { sha256 } from "@orrery/core";
import { Snapshots, workspaceCopiesDir } from "@orrery/daemon";

const posix = process.platform !== "win32";
let root: string;
let dir: string;
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-copies-"));
  dir = join(root, "cache", "copies");
});
afterEach(async () => {
  vi.useRealTimers();
  await rm(root, { recursive: true, force: true });
});

const keep = async (copies: Snapshots, ...pieces: string[]) => {
  const staged = await copies.stage();
  for (const piece of pieces) await staged.write(Buffer.from(piece));
  return staged.keep();
};

describe("copies of workspace files", () => {
  it("are kept whole under their hash, in a folder and in files only this account may open", async () => {
    const copies = new Snapshots(dir);
    const staged = await copies.stage();
    await staged.write(Buffer.from("one "));
    const [name] = await readdir(dir);
    expect(name).toMatch(/^staged-/);
    if (posix) {
      expect((await lstat(dir)).mode & 0o777).toBe(0o700);
      expect((await lstat(join(dir, name!))).mode & 0o777).toBe(0o600);
    }
    await staged.write(Buffer.from("two"));
    const hash = await staged.keep();
    expect(hash).toBe(sha256("one two"));
    expect(await readdir(dir)).toEqual([hash]);
    if (posix) expect((await lstat(join(dir, hash))).mode & 0o777).toBe(0o600);
    expect((await copies.read(hash))?.toString()).toBe("one two");
    expect(copies.heldBytes).toBe(7);
    // The same bytes again are the same copy.
    expect(await keep(copies, "one two")).toBe(hash);
    expect(copies.heldBytes).toBe(7);
  });

  it("leave nothing of one that was started again or given up", async () => {
    const copies = new Snapshots(dir);
    const again = await copies.stage();
    await again.write(Buffer.from("a longer first try"));
    await again.restart();
    await again.write(Buffer.from("second"));
    const hash = await again.keep();
    expect(await readFile(join(dir, hash), "utf8")).toBe("second");
    const dropped = await copies.stage();
    await dropped.write(Buffer.from("never"));
    await dropped.discard();
    expect(await readdir(dir)).toEqual([hash]);
    expect(copies.heldBytes).toBe(6);
  });

  it("go when the next daemon starts, with what a killed one was writing, and nothing else goes", async () => {
    await mkdir(dir, { recursive: true });
    const old = sha256("left behind");
    const inert = "staged-00000000-0000-4000-8000-000000000000";
    // Capitals of another hash: on Windows and macOS those of `old` would be the same file.
    const others = ["notes.txt", "staged-by-someone", `${old}.bak`, sha256("in capitals").toUpperCase()];
    for (const name of [old, inert, ...others]) await writeFile(join(dir, name), "left behind");
    await mkdir(join(dir, sha256("a folder")));
    await writeFile(join(root, "aimed-at"), "kept");
    if (posix) await symlink(join(root, "aimed-at"), join(dir, sha256("a link")));
    const copies = new Snapshots(dir);
    // Before anything is written, also when nobody asked for it.
    const hash = await keep(copies, "new");
    expect((await readdir(dir)).sort()).toEqual([...others, sha256("a folder"), hash].sort());
    expect(await readFile(join(root, "aimed-at"), "utf8")).toBe("kept");
    expect(copies.has(old)).toBe(false);
    // Once: a staging file that turns up while it runs is another daemon's.
    await writeFile(join(dir, inert), "of another");
    await copies.empty();
    await keep(copies, "newer");
    expect(await readFile(join(dir, inert), "utf8")).toBe("of another");
  });

  it("are not written through a link, and a folder others could enter is closed to them first", async (context) => {
    if (!posix) return context.skip("no modes or plain links on Windows");
    await mkdir(join(root, "elsewhere"));
    await mkdir(join(root, "cache"));
    await writeFile(join(root, "elsewhere", sha256("x")), "x");
    await symlink(join(root, "elsewhere"), dir);
    const copies = new Snapshots(dir);
    await expect(copies.stage()).rejects.toMatchObject({ code: "INTERNAL" });
    expect(await readdir(join(root, "elsewhere"))).toEqual([sha256("x")]);

    const open = join(root, "open");
    await mkdir(open);
    await chmod(open, 0o755);
    await keep(new Snapshots(open), "x");
    expect((await lstat(open)).mode & 0o777).toBe(0o700);
  });

  it("make room by letting the least recently used go", async () => {
    const copies = new Snapshots(dir, { maxBytes: 10 });
    const [a, b] = [await keep(copies, "aaaa"), await keep(copies, "bbbb")];
    await copies.read(a);
    const c = await keep(copies, "cccc");
    expect([a, b, c].map((hash) => copies.has(hash))).toEqual([true, false, true]);
    expect((await readdir(dir)).sort()).toEqual([a, c].sort());
    expect(await copies.read(b)).toBeUndefined();
    // Nothing is left to let go: what is being written fills it.
    const first = await copies.stage();
    await first.write(Buffer.from("12345678"));
    const second = await copies.stage();
    await expect(second.write(Buffer.from("123"))).rejects.toMatchObject({ code: "RUN_STATE" });
    await second.discard();
    await first.discard();
    expect(copies.heldBytes).toBe(0);
    expect(await readdir(dir)).toEqual([]);
  });

  it("never fill more than they may, however many are written at once", async () => {
    const copies = new Snapshots(dir, { maxBytes: 100 });
    const onDisk = async () => {
      const size = (name: string) =>
        lstat(join(dir, name)).then(
          (stats) => stats.size,
          () => 0,
        );
      const sizes = await Promise.all((await readdir(dir)).map(size));
      return sizes.reduce((sum, size) => sum + size, 0);
    };
    // Two that are kept, and room for one more piece without letting them go.
    const old = [await keep(copies, "a".repeat(30)), await keep(copies, "b".repeat(30))];
    const staged = await Promise.all(Array.from({ length: 8 }, () => copies.stage()));
    let most = 0;
    const written = await Promise.allSettled(
      staged.map(async (one, i) => {
        await one.write(Buffer.alloc(40, i));
        most = Math.max(most, copies.heldBytes, await onDisk());
      }),
    );
    expect(written.filter(({ status }) => status === "fulfilled")).toHaveLength(2);
    for (const one of written) if (one.status === "rejected") expect(one.reason).toMatchObject({ code: "RUN_STATE" });
    expect(most).toBeLessThanOrEqual(100);
    expect(old.map((hash) => copies.has(hash))).toEqual([false, false]);
    expect([copies.heldBytes, await onDisk()]).toEqual([80, 80]);

    // What is given up, started again or could not be written is free for the next one.
    const [first, second, ...others] = staged;
    await expect(others[0]!.write(Buffer.alloc(40))).rejects.toMatchObject({ code: "RUN_STATE" });
    await first!.restart();
    await others[0]!.write(Buffer.alloc(40, 9));
    await second!.discard();
    await others[1]!.write(Buffer.alloc(40, 9));
    expect([copies.heldBytes, await onDisk()]).toEqual([80, 80]);
    // Kept at once, and of the same bytes: one copy, counted once.
    const [one, other] = await Promise.all([others[0]!.keep(), others[1]!.keep()]);
    expect(one).toBe(other);
    expect([copies.heldBytes, await onDisk()]).toEqual([40, 40]);
    await Promise.all([first!, ...others.slice(2)].map((rest) => rest.discard()));
    // Given up twice, or after it was kept, changes nothing.
    await Promise.all([first!, others[0]!].map((rest) => rest.discard()));
    expect([copies.heldBytes, await readdir(dir)]).toEqual([40, [one]]);
  });

  it("give their room back when they could not be put in their place", async () => {
    const copies = new Snapshots(dir, { maxBytes: 10 });
    const bytes = "12345678";
    // A folder that is in the way of the copy.
    await mkdir(join(dir, sha256(bytes), "in-the-way"), { recursive: true });
    await expect(keep(copies, bytes)).rejects.toThrow();
    expect([copies.heldBytes, await readdir(dir)]).toEqual([0, [sha256(bytes)]]);
    expect(copies.has(await keep(copies, "1234567890"))).toBe(true);
  });

  it("go when nobody has read them for a while", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const copies = new Snapshots(dir, { idleMs: 1000 });
    const [a, b] = [await keep(copies, "a"), await keep(copies, "b")];
    vi.advanceTimersByTime(600);
    await copies.read(a);
    vi.advanceTimersByTime(600);
    await vi.waitFor(async () => expect(await readdir(dir)).toEqual([a]));
    expect([copies.has(a), copies.has(b)]).toEqual([true, false]);
  });

  it("go sooner when there is a newer version of their file, unless they are kept anew (#2545)", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const copies = new Snapshots(dir, { idleMs: 1000, oldIdleMs: 100 });
    const [a, b, c] = [await keep(copies, "a"), await keep(copies, "b"), await keep(copies, "c")];
    for (const hash of [a, b]) copies.old(hash);
    vi.advanceTimersByTime(60);
    // Read meanwhile, from memory or from here: it goes that much later.
    expect(await copies.use(b)).toBe(true);
    await keep(copies, "a");
    vi.advanceTimersByTime(60);
    expect([a, b, c].map((hash) => copies.has(hash))).toEqual([true, true, true]);
    vi.advanceTimersByTime(60);
    await vi.waitFor(async () => expect((await readdir(dir)).sort()).toEqual([a, c].sort()));
    expect(copies.heldBytes).toBe(2);
  });

  it("are found while the same bytes are kept again", async () => {
    const copies = new Snapshots(dir);
    const hash = await keep(copies, "the same bytes");
    for (let i = 0; i < 20; i++) {
      let kept = false;
      const again = keep(copies, "the same bytes").then(() => (kept = true));
      while (!kept) expect(await copies.use(hash)).toBe(true);
      await again;
    }
  });

  it("are left in place when the same bytes are kept again, as somebody may have them open", async () => {
    const copies = new Snapshots(dir);
    const hash = await keep(copies, "the same bytes");
    const { ino } = await lstat(join(dir, hash));
    expect(await keep(copies, "the same bytes")).toBe(hash);
    expect((await lstat(join(dir, hash))).ino).toBe(ino);
    expect(await readdir(dir)).toEqual([hash]);
    expect(copies.heldBytes).toBe(14);
    // Cut short meanwhile, it is replaced.
    await writeFile(join(dir, hash), "the same");
    expect(await keep(copies, "the same bytes")).toBe(hash);
    expect((await copies.read(hash))?.toString()).toBe("the same bytes");
    expect(copies.heldBytes).toBe(14);
  });

  it("are not given when they are not what they were", async () => {
    const copies = new Snapshots(dir);
    const hash = await keep(copies, "as it was");
    await writeFile(join(dir, hash), "as it is!");
    expect(await copies.read(hash)).toBeUndefined();
    expect(copies.has(hash)).toBe(false);
  });

  it("live in the account's cache, one folder for each store, outside the store", () => {
    const store = join(root, ".orrery");
    const env = { XDG_CACHE_HOME: join(root, "cache") };
    expect(workspaceCopiesDir(store, env)).toBe(
      join(root, "cache", "orrery", "workspace-files", sha256(store).slice(0, 32)),
    );
    expect(workspaceCopiesDir(`${store}2`, env)).not.toBe(workspaceCopiesDir(store, env));
    for (const cache of [undefined, "", "relative"])
      expect(workspaceCopiesDir(store, { XDG_CACHE_HOME: cache })).toContain(join(homedir(), ".cache", "orrery"));
  });
});
