/** Lists of every run look for each run's private records: they share listings, and never an old one (#2683). */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { readdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { privateJsonNames } from "../src/protected-file.js";

vi.mock("node:fs/promises", async (original) => {
  const fs = await original<typeof import("node:fs/promises")>();
  return { ...fs, readdir: vi.fn(fs.readdir) };
});

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "private-names-"));
  for (const name of ["a.1.json", "a.2.json", "b.1.json"]) writeFileSync(join(dir, name), "{}");
  vi.mocked(readdir).mockClear();
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

it("sees what changed after another call's listing began", async () => {
  const first = privateJsonNames(dir, "a.");
  // Long enough for that listing to be over before its answer is taken.
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
  rmSync(join(dir, "a.1.json"));
  writeFileSync(join(dir, "a.3.json"), "{}");
  const second = privateJsonNames(dir, "a.");
  expect((await second).sort()).toEqual(["a.2.json", "a.3.json"]);
  expect((await first).sort()).toEqual(["a.1.json", "a.2.json"]);
});

it("lists once more for all who ask while a listing runs", async () => {
  const asked = Array.from({ length: 50 }, (_, i) => privateJsonNames(dir, i % 2 ? "a." : "b."));
  expect((await Promise.all(asked)).map((names) => names.length)).toEqual(asked.map((_, i) => (i % 2 ? 2 : 1)));
  expect(vi.mocked(readdir)).toHaveBeenCalledTimes(2);
});

it("says that there are none once the directory is gone, and that it cannot be read", async () => {
  rmSync(dir, { recursive: true });
  expect(await Promise.all([privateJsonNames(dir, "a."), privateJsonNames(dir, "a.")])).toEqual([[], []]);
  writeFileSync(dir, "a file");
  const asked = [privateJsonNames(dir, "a."), privateJsonNames(dir, "a.")];
  for (const names of asked) await expect(names).rejects.toThrow();
});
