/** The private folder of files handed to other programs (#2542): what is in it, and what leaves. */
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { unlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { NotMarked, type CheckedFile } from "../../src/main/files/copies.js";
import { OPENED_COPY_MAX_AGE_MS, OpenedCopies } from "../../src/main/files/opened-copies.js";
import { sha256 } from "./fake-daemon.js";
import { refusedMarks } from "./fake-marks.js";

const signal = new AbortController().signal;
const bytes = Buffer.from("a picture");
const FILE: CheckedFile = {
  size: bytes.length,
  contentHash: sha256(bytes),
  read: (offset, length) => Promise.resolve(bytes.subarray(offset, offset + length)),
};
const tomorrow = () => Date.now() + OPENED_COPY_MAX_AGE_MS + 60_000;
let root: string;
let dir: string;

beforeEach(() => {
  root = mkdtempSync(join(tmpdir(), "orrery-opened-"));
  dir = join(root, "opened-files");
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

it("lays a read-only copy in a folder of its own", async () => {
  const copies = new OpenedCopies({ dir });
  const [one, two] = [await copies.add(FILE, "plot.png", signal), await copies.add(FILE, "plot.png", signal)];
  expect([basename(one), basename(two)]).toEqual(["plot.png", "plot.png"]);
  expect(dirname(one)).not.toBe(dirname(two));
  expect(readFileSync(one)).toEqual(bytes);
  expect(statSync(one).mode & 0o222).toBe(0);
  if (process.platform === "win32") return;
  expect(statSync(one).mode & 0o777).toBe(0o400);
  expect(statSync(dirname(one)).mode & 0o777).toBe(0o700);
  expect(statSync(dir).mode & 0o777).toBe(0o700);
});

it("makes a folder that others could read private again", async () => {
  mkdirSync(dir);
  chmodSync(dir, 0o755);
  await new OpenedCopies({ dir }).add(FILE, "plot.png", signal);
  if (process.platform !== "win32") expect(statSync(dir).mode & 0o777).toBe(0o700);
});

it.skipIf(process.platform === "win32")("does not follow a link where its folder should be", async () => {
  const elsewhere = join(root, "elsewhere");
  mkdirSync(elsewhere);
  symlinkSync(elsewhere, dir);
  await expect(new OpenedCopies({ dir }).add(FILE, "plot.png", signal)).rejects.toThrow();
  await new OpenedCopies({ dir, now: tomorrow }).clean();
  expect(readdirSync(elsewhere)).toEqual([]);
});

it("leaves nothing behind for a file it cannot mark", async () => {
  const copies = new OpenedCopies({ dir, marks: refusedMarks("darwin") });
  await expect(copies.add(FILE, "plot.png", signal)).rejects.toThrow(NotMarked);
  expect(readdirSync(dir)).toEqual([]);
});

it("deletes a copy after a day and nothing that is not one", async () => {
  const path = await new OpenedCopies({ dir }).add(FILE, "plot.png", signal);
  writeFileSync(join(dir, "note.txt"), "somebody's");
  mkdirSync(join(dir, "folder"));
  await new OpenedCopies({ dir, now: () => Date.now() + OPENED_COPY_MAX_AGE_MS - 60_000 }).clean();
  expect(existsSync(path)).toBe(true);
  await new OpenedCopies({ dir, now: tomorrow }).clean();
  expect(readdirSync(dir).sort()).toEqual(["folder", "note.txt"]);
});

it("keeps a copy the system says is in use, still read-only, and deletes it when it is not", async () => {
  const path = await new OpenedCopies({ dir }).add(FILE, "plot.png", signal);
  const other = await new OpenedCopies({ dir }).add(FILE, "other.png", signal);
  // How Windows answers for a file another program holds open.
  const remove = (each: string) =>
    each === path ? Promise.reject(Object.assign(new Error("in use"), { code: "EBUSY" })) : unlink(each);
  await new OpenedCopies({ dir, now: tomorrow, remove }).clean();
  expect(existsSync(other)).toBe(false);
  expect(statSync(path).mode & 0o222).toBe(0);
  // It is looked at again by its own age, not from the time it could not be deleted.
  const before = new Date(Date.now() - 1000);
  utimesSync(dirname(path), before, before);
  await new OpenedCopies({ dir, now: tomorrow }).clean();
  expect(readdirSync(dir)).toEqual([]);
});

it("runs every change on disk inside the app's writer barrier", async () => {
  let inside = 0;
  const write = async <T>(work: () => Promise<T>): Promise<T> => {
    inside += 1;
    return work();
  };
  const copies = new OpenedCopies({ dir, write, now: tomorrow });
  await copies.add(FILE, "plot.png", signal);
  expect(inside).toBe(2);
  await copies.clean();
  expect(inside).toBe(3);
  await expect(
    new OpenedCopies({ dir, write: () => Promise.reject(new Error("paused")) }).add(FILE, "a", signal),
  ).rejects.toThrow("paused");
  expect(readdirSync(dir)).toEqual([]);
});
