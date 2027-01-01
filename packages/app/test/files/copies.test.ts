/**
 * Copies on their way to a person's folders (#2542): a name is only ever given to a whole, checked
 * file, no other file is replaced or removed, and a copy that fails or is cancelled leaves nothing.
 */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  copyOut,
  identityOf,
  NameTaken,
  NoFreeName,
  NotMarked,
  type CheckedFile,
} from "../../src/main/files/copies.js";
import { FileFailure } from "../../src/main/files/failure.js";
import { sha256 } from "./fake-daemon.js";
import { fakeMarks, refusedMarks } from "./fake-marks.js";

/** Runs right before the system call, and can throw in its place. */
const before = vi.hoisted(() => ({
  link: undefined as ((to: string) => void) | undefined,
  rename: undefined as ((to: string) => void) | undefined,
}));
vi.mock("node:fs/promises", async (original) => {
  const real = await original<typeof import("node:fs/promises")>();
  return {
    ...real,
    link: (from: string, to: string) => Promise.resolve(before.link?.(to)).then(() => real.link(from, to)),
    rename: (from: string, to: string) => Promise.resolve(before.rename?.(to)).then(() => real.rename(from, to)),
  };
});
const fault = (code: string) => Object.assign(new Error(code), { code });

const MB = 1024 * 1024;
/** Somebody's file under the name a staging file has, and nothing this app made. */
const INERT = `.orrery-${"0".repeat(32)}.part`;
const signal = new AbortController().signal;
let folder: string;

beforeEach(() => {
  folder = mkdtempSync(join(tmpdir(), "orrery-copies-"));
  writeFileSync(join(folder, INERT), "inert");
});
afterEach(() => {
  before.link = before.rename = undefined;
  vi.unstubAllGlobals();
  expect(readFileSync(join(folder, INERT), "utf8")).toBe("inert");
  rmSync(folder, { recursive: true, force: true });
});

const checked = (bytes: Buffer, before: (offset: number) => void = () => {}): CheckedFile => ({
  size: bytes.length,
  contentHash: sha256(bytes),
  read: (offset, length) => {
    before(offset);
    return Promise.resolve(bytes.subarray(offset, offset + length));
  },
});
const there = () => readdirSync(folder).filter((name) => name !== INERT);
const text = (name: string) => readFileSync(join(folder, name), "utf8");
const free = { how: "free", name: "plot.png" } as const;

it("picks a name nobody has, and never replaces a file", async () => {
  writeFileSync(join(folder, "plot.png"), "mine");
  writeFileSync(join(folder, "plot (1).png"), "mine too");
  const bytes = randomBytes(2 * MB + 5);
  const copy = await copyOut(checked(bytes), { ...free, folder }, { signal });
  expect(copy).toMatchObject({ name: "plot (2).png", path: join(folder, "plot (2).png") });
  expect(readFileSync(copy.path)).toEqual(bytes);
  expect(there().sort()).toEqual(["plot (1).png", "plot (2).png", "plot.png"]);
  expect([text("plot.png"), text("plot (1).png")]).toEqual(["mine", "mine too"]);
});

it("gives two saves at once two names", async () => {
  const names = await Promise.all(
    ["a", "b", "c", "d"].map((each) => copyOut(checked(Buffer.from(each)), { ...free, folder }, { signal })),
  );
  expect(new Set(names.map(({ name }) => name)).size).toBe(4);
  expect(there().map(text).sort()).toEqual(["a", "b", "c", "d"]);
});

it("leaves nothing when it is cancelled, wherever it had got to", async () => {
  for (const at of [0, MB, 2 * MB]) {
    const stop = new AbortController();
    const file = checked(randomBytes(3 * MB), (offset) => {
      if (offset !== at) return;
      // The half that is there has a name that says so, and no other name.
      expect(there()).toEqual([expect.stringMatching(/^\.orrery-[0-9a-f]{32}\.part$/)]);
      stop.abort();
    });
    await expect(copyOut(file, { ...free, folder }, { signal: stop.signal })).rejects.toThrow();
    expect(there()).toEqual([]);
  }
  await expect(
    copyOut(checked(Buffer.from("a")), { ...free, folder }, { signal: AbortSignal.abort() }),
  ).rejects.toThrow();
  expect(there()).toEqual([]);
});

it("leaves nothing when reading fails or the bytes are not the file's", async () => {
  const bytes = randomBytes(2 * MB);
  const fails = checked(bytes, (offset) => {
    if (offset === MB) throw new Error("the disk is gone");
  });
  await expect(copyOut(fails, { ...free, folder }, { signal })).rejects.toThrow("the disk is gone");
  const other = { ...checked(bytes), contentHash: sha256(Buffer.from("another file")) };
  const damaged = await copyOut(other, { ...free, folder }, { signal }).catch((error: unknown) => error);
  expect(damaged).toBeInstanceOf(FileFailure);
  expect(damaged).toMatchObject({ kind: "damaged" });
  expect(there()).toEqual([]);
});

it("replaces the file the person said yes to", async () => {
  const path = join(folder, "plot.png");
  writeFileSync(path, "old");
  const replace = (await identityOf(path))!;
  await copyOut(checked(Buffer.from("new")), { how: "named", folder, name: "plot.png", replace }, { signal });
  expect(text("plot.png")).toBe("new");
  expect(there()).toEqual(["plot.png"]);
});

it("keeps the old file whole when a save over it is cancelled", async () => {
  const path = join(folder, "plot.png");
  writeFileSync(path, "old");
  const replace = (await identityOf(path))!;
  const stop = new AbortController();
  const file = checked(randomBytes(2 * MB), () => stop.abort());
  const to = { how: "named", folder, name: "plot.png", replace } as const;
  await expect(copyOut(file, to, { signal: stop.signal })).rejects.toThrow();
  expect(text("plot.png")).toBe("old");
  expect(there()).toEqual(["plot.png"]);
});

it("does not replace a file that appeared after the question", async () => {
  const path = join(folder, "plot.png");
  const appears = checked(Buffer.from("new"), () => writeFileSync(path, "somebody else's"));
  await expect(copyOut(appears, { how: "named", folder, name: "plot.png" }, { signal })).rejects.toThrow(NameTaken);
  expect(text("plot.png")).toBe("somebody else's");

  // The same name, and another file than the one the question was about.
  const replace = (await identityOf(path))!;
  const swapped = checked(Buffer.from("new"), () => {
    renameSync(path, join(folder, "moved.png"));
    writeFileSync(path, "a third one");
  });
  const to = { how: "named", folder, name: "plot.png", replace } as const;
  await expect(copyOut(swapped, to, { signal })).rejects.toThrow(NameTaken);
  expect(there().sort()).toEqual(["moved.png", "plot.png"]);
  expect([text("moved.png"), text("plot.png")]).toEqual(["somebody else's", "a third one"]);
});

it("marks the copy before it has its name, and says when it could not", async () => {
  const marks = fakeMarks("darwin");
  const file = checked(Buffer.from("a"));
  await expect(copyOut(file, { ...free, folder }, { signal, marks })).resolves.toMatchObject({ mark: "marked" });
  expect([...marks.written.keys()]).toEqual([expect.stringMatching(/\.orrery-[0-9a-f]{32}\.part$/)]);
  const saved = await copyOut(file, { ...free, folder }, { signal, marks: refusedMarks("win32") });
  expect(saved).toMatchObject({ name: "plot (1).png", mark: "failed" });
  const must = { signal, marks: refusedMarks("win32"), mustMark: true };
  await expect(copyOut(file, { ...free, folder }, must)).rejects.toThrow(NotMarked);
  expect(there().sort()).toEqual(["plot (1).png", "plot.png"]);
});

it.skipIf(process.platform === "win32")(
  "is a file like the person's others, and private until it is whole",
  async () => {
    const path = join(folder, "own.txt");
    writeFileSync(path, "own");
    const file = checked(Buffer.from("a"), () => {
      const staging = there().find((name) => name.endsWith(".part"))!;
      expect(statSync(join(folder, staging)).mode & 0o777).toBe(0o600);
    });
    const copy = await copyOut(file, { ...free, folder }, { signal });
    expect(statSync(copy.path).mode & 0o777).toBe(statSync(path).mode & 0o777);
  },
);

describe("when another program writes at the same moment", () => {
  const asWindows = () => vi.stubGlobal("process", Object.create(process, { platform: { value: "win32" } }));

  it("leaves a file that takes the free name right before the copy does", async () => {
    before.link = (to) => {
      if (to.endsWith("plot.png")) writeFileSync(to, "somebody else's");
    };
    const copy = await copyOut(checked(Buffer.from("new")), { ...free, folder }, { signal });
    expect(copy.name).toBe("plot (1).png");
    expect([text("plot.png"), text("plot (1).png")]).toEqual(["somebody else's", "new"]);
    expect(there()).toHaveLength(2);
  });

  it("leaves one that takes it between two tries on Windows", async () => {
    asWindows();
    let tries = 0;
    before.link = (to) => {
      if (!to.endsWith("plot.png") || ++tries > 1) return;
      writeFileSync(to, "somebody else's");
      throw fault("EBUSY");
    };
    const copy = await copyOut(checked(Buffer.from("new")), { ...free, folder }, { signal });
    expect([tries, copy.name, text("plot.png")]).toEqual([2, "plot (1).png", "somebody else's"]);
  });

  it("does not try again into a file that took the place of the one to replace", async () => {
    asWindows();
    const path = join(folder, "plot.png");
    writeFileSync(path, "old");
    const replace = (await identityOf(path))!;
    let tries = 0;
    before.rename = () => {
      tries += 1;
      renameSync(path, join(folder, "moved.png"));
      writeFileSync(path, "a third one");
      throw fault("EPERM");
    };
    const to = { how: "named", folder, name: "plot.png", replace } as const;
    await expect(copyOut(checked(Buffer.from("new")), to, { signal })).rejects.toThrow(NameTaken);
    expect([tries, text("plot.png"), text("moved.png")]).toEqual([1, "a third one", "old"]);
    expect(there()).toHaveLength(2);
  });

  it("asks before every try whether the copy may still have its name", async () => {
    asWindows();
    const path = join(folder, "old.png");
    writeFileSync(path, "old");
    const replace = (await identityOf(path))!;
    for (const to of [
      { ...free, folder },
      { how: "named", folder, name: "old.png", replace },
    ] as const) {
      const stop = new AbortController();
      let tries = 0;
      before.link = before.rename = () => {
        tries += 1;
        stop.abort();
        throw fault("EBUSY");
      };
      await expect(copyOut(checked(Buffer.from("new")), to, { signal: stop.signal })).rejects.toThrow("aborted");
      expect(tries).toBe(1);
    }
    const still = () => {
      throw new Error("the connection changed");
    };
    before.link = undefined;
    const late = copyOut(checked(Buffer.from("new")), { ...free, folder }, { signal, still });
    await expect(late).rejects.toThrow("the connection changed");
    expect(there()).toEqual(["old.png"]);
    expect(text("old.png")).toBe("old");
  });

  it("saves nothing under a new name on a disk without links, and can still replace there", async () => {
    before.link = () => {
      throw fault("EPERM");
    };
    await expect(copyOut(checked(Buffer.from("new")), { ...free, folder }, { signal })).rejects.toThrow(NoFreeName);
    expect(there()).toEqual([]);
    const path = join(folder, "old.png");
    writeFileSync(path, "old");
    const replace = (await identityOf(path))!;
    await copyOut(checked(Buffer.from("new")), { how: "named", folder, name: "old.png", replace }, { signal });
    expect(text("old.png")).toBe("new");
  });
});
