/** Competing dead-owner recovery must never remove a newly acquired mutex. */
import { lstatSync, renameSync, type PathLike } from "node:fs";
import { mkdir, mkdtemp, readdir, rename, rm, unlink, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { marked, withFileLock } from "../src/file-lock.js";

vi.mock("node:fs/promises", async (original) => {
  const actual = await original<typeof import("node:fs/promises")>();
  return { ...actual, rename: vi.fn(actual.rename), unlink: vi.fn(actual.unlink) };
});
vi.mock("node:fs", async (original) => {
  const actual = await original<typeof import("node:fs")>();
  return { ...actual, renameSync: vi.fn(actual.renameSync) };
});
const signal = () => {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => {
    resolve = r;
  });
  return { promise, resolve };
};

it("a delayed stale remover cannot unlink a successor after another remover won", async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-race-"));
  const lock = join(dir, "x.lock");
  const dead = join(lock, "owner.2147483647.dead-beef.json");
  await mkdir(lock);
  await writeFile(dead, JSON.stringify({ pid: 2147483647, at: 0, host: hostname() }));
  const bothRead = signal();
  const ownerEntered = signal();
  const releaseOwner = signal();
  const actual = await vi.importActual<typeof import("node:fs/promises")>("node:fs/promises");
  let removers = 0;
  vi.mocked(unlink).mockImplementation(async (path) => {
    if (path === dead) {
      if (++removers === 1) await bothRead.promise;
      else {
        bothRead.resolve();
        await ownerEntered.promise;
      }
    }
    return actual.unlink(path);
  });
  let inside = 0;
  const contender = () =>
    withFileLock(
      lock,
      async () => {
        expect(inside++).toBe(0);
        ownerEntered.resolve();
        await releaseOwner.promise;
        inside--;
      },
      { timeoutMs: 0 },
    );
  try {
    const first = contender();
    const second = contender();
    // Register both rejection handlers before releasing the delayed remover.
    const settled = Promise.allSettled([first, second]);
    await ownerEntered.promise;
    await expect(
      withFileLock(
        lock,
        async () => {
          throw new Error("overlap");
        },
        { timeoutMs: 0 },
      ),
    ).rejects.toMatchObject({ code: "STORE_LOCK_TIMEOUT" });
    // Both contenders saw the same obsolete token; its delayed unlink cannot touch
    // the successor's differently named token or remove its directory.
    expect(removers).toBe(2);
    expect(await readdir(lock)).toHaveLength(1);
    await expect(Promise.race([first, second])).rejects.toMatchObject({ code: "STORE_LOCK_TIMEOUT" });
    releaseOwner.resolve();
    const results = await settled;
    expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
    expect(results.filter((r) => r.status === "rejected")).toHaveLength(1);
  } finally {
    releaseOwner.resolve();
    vi.mocked(unlink).mockRestore();
    await rm(dir, { recursive: true, force: true });
  }
});

const failure = (code: string) => Object.assign(new Error(code), { code });
const inFolder = async (run: (dir: string, lock: string) => Promise<void>) => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-rename-"));
  try {
    await run(dir, join(dir, "x.lock"));
  } finally {
    vi.mocked(rename).mockReset();
    vi.mocked(renameSync).mockReset();
    await rm(dir, { recursive: true, force: true });
  }
};

it("publishes with one rename where a rename never replaces a directory (#2491)", () =>
  inFolder(async (dir, lock) => {
    const actual = await vi.importActual<typeof import("node:fs")>("node:fs");
    const replacing = vi.fn((from: PathLike, to: PathLike) => {
      if (lstatSync(to, { throwIfNoEntry: false })) throw failure("EEXIST");
      actual.renameSync(from, to);
    });
    vi.mocked(renameSync).mockImplementation(replacing);
    expect(await withFileLock(lock, () => readdir(dir))).toEqual(["x.lock"]);
    expect(await readdir(dir)).toEqual([]);
  }));

it.skipIf(process.platform === "win32")("still locks where every rename of a directory is refused (#2491)", () =>
  inFolder(async (dir, lock) => {
    vi.mocked(rename).mockRejectedValue(failure("EPERM"));
    vi.mocked(renameSync).mockImplementation(() => {
      throw failure("EPERM");
    });
    const held = await withFileLock(lock, async (stillHeld) => {
      await stillHeld();
      return await readdir(dir);
    });
    expect(held).toEqual(["x.lock"]);
    expect(await readdir(dir)).toEqual([]);
  }),
);

it.skipIf(process.platform === "win32").each([
  ["another contender's token is in it", undefined],
  ["that is seen only once its own token is there too", "EPERM"],
])("waits when its new directory was filled first, and %s (#2491)", (_, refusal) =>
  inFolder(async (dir, lock) => {
    const actual = await vi.importActual<typeof import("node:fs")>("node:fs");
    const other = `owner.${process.pid}.other.json`;
    let released = false;
    vi.mocked(renameSync).mockImplementation((from, to) => {
      if (to === lock && !released && !actual.existsSync(join(lock, other))) {
        actual.chmodSync(lock, 0o700);
        const holder = { pid: process.pid, host: hostname(), at: Date.now() };
        actual.writeFileSync(join(lock, other), JSON.stringify(holder));
        setTimeout(() => {
          released = true;
          actual.rmSync(lock, { recursive: true });
        }, 50);
      }
      if (refusal && !released) throw failure(refusal);
      actual.renameSync(from, to);
    });
    const held = await withFileLock(lock, async () => ({ released, names: await readdir(lock) }));
    expect(held.released).toBe(true);
    expect(held.names).toHaveLength(1);
    expect(held.names).not.toContain(other);
    expect(await readdir(dir)).toEqual([]);
  }),
);

it.each([
  ["two ended processes", (dead: string) => [dead, dead]],
  ["an ended process and one cut off while it was written", (dead: string) => [dead, ""]],
])("never clears a lock holding the records of %s, and says how to (#2491)", (_, records) =>
  inFolder(async (dir, lock) => {
    const dead = JSON.stringify({ pid: 2 ** 22 + 1, host: hostname(), at: 1 });
    await mkdir(lock);
    const names = ["owner.1.a.json", "owner.2.b.json"];
    for (const [i, record] of records(dead).entries()) await writeFile(join(lock, names[i]!), record);
    const refused = withFileLock(lock, () => Promise.resolve(), { timeoutMs: 50 });
    await expect(refused).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      message: expect.stringMatching(/holds 2 entries.*Stop every Orrery process.*remove that whole lock directory/),
    });
    expect((await readdir(lock)).sort()).toEqual(names);
    expect(await readdir(dir)).toEqual(["x.lock"]);
    // What the message asks for is enough.
    await rm(lock, { recursive: true });
    expect(await withFileLock(lock, () => Promise.resolve("taken"))).toBe("taken");
  }),
);

it("on Windows never publishes part of a lock while the claim stays open (#2491)", () =>
  inFolder(async (dir, lock) => {
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    vi.mocked(rename).mockRejectedValue(failure("EPERM"));
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      let ran = false;
      const refused = withFileLock(lock, async () => void (ran = true), { timeoutMs: 100 });
      await expect(refused).rejects.toMatchObject({ code: "STORE_LOCK_TIMEOUT" });
      expect(ran).toBe(false);
      // Nothing for a later start to wait on: neither the lock nor the claim.
      expect(await readdir(dir)).toEqual([]);
    } finally {
      Object.defineProperty(process, "platform", platform);
    }
  }));

it("knows a directory of this protocol from any an older release can make (#2491)", () => {
  // An older release's mode is 0777 less the umask, whatever that is, and setgid if inherited.
  for (let umask = 0; umask <= 0o777; umask++)
    for (const inherited of [0, 0o2000]) {
      expect(marked((0o777 & ~umask) | inherited, 0, "linux")).toBe(false);
      expect(marked((0o777 & ~umask) | inherited, 1000, "linux")).toBe(false);
      expect(marked((0o777 & ~umask) | inherited, 0, "darwin")).toBe(false);
    }
  expect(marked(0o1500, 0, "linux")).toBe(true);
  expect(marked(0o600, 1000, "darwin")).toBe(true);
  expect(marked(0o500, 1000, "darwin")).toBe(true);
  expect(marked(0o700, 1000, "darwin")).toBe(false);
  expect(marked(0o1500, 1000, "win32")).toBe(false);
});
