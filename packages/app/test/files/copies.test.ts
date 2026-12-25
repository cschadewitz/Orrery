/**
 * Copies on their way to a person's folders (#2542): a name is only ever given to a whole, checked
 * file, no other file is replaced or removed, and a copy that fails or is cancelled leaves nothing.
 */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { copyOut, identityOf, NameTaken, NotMarked, type CheckedFile } from "../../src/main/files/copies.js";
import { FileFailure } from "../../src/main/files/failure.js";
import { sha256 } from "./fake-daemon.js";
import { fakeMarks, refusedMarks } from "./fake-marks.js";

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
