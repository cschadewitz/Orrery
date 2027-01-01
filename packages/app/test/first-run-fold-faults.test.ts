/**
 * A fold of configuration bindings (#2605) that a crash or a full disk stops at any step. Until its record is whole and
 * in place every binding stays, and the next bind finishes what was left.
 */
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { afterEach, expect, it, vi } from "vitest";
import {
  FOLDED_REBIND,
  hash,
  inspectFirstRunOwnership,
  MAX_REBINDS,
  OWNERSHIP_DIRECTORY,
  reserveFirstRunOwnership,
  STAGED_REBIND,
} from "../src/main/first-run/ownership.js";
import { bindQuiescentConfiguration } from "../src/main/first-run/recovery.js";
import { syntheticFirstRunWriter } from "./fixtures/synthetic-first-run-writer.js";

/** Counts the steps that change the disk while `at` is set, and stops the one it names. */
const fault = vi.hoisted(() => ({ at: 0, steps: 0, log: [] as string[], written: 0 }));
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  const step = (what: string) => {
    if (!fault.at) return;
    fault.log.push(what);
    if (++fault.steps >= fault.at) throw Object.assign(new Error("ENOSPC: injected"), { code: "ENOSPC" });
  };
  return {
    ...fs,
    writeFileSync: (file: number, text: string) => {
      try {
        step("write");
      } catch (error) {
        fs.writeFileSync(file, text.slice(0, Math.floor(text.length * fault.written)));
        throw error;
      }
      fs.writeFileSync(file, text);
    },
    renameSync: (from: string, to: string) => {
      step(`rename ${basename(from)} ${basename(to)}`);
      fs.renameSync(from, to);
    },
    unlinkSync: (path: string) => {
      step(`unlink ${basename(path)}`);
      fs.unlinkSync(path);
    },
  };
});

const roots: string[] = [];
afterEach(async () => {
  fault.at = 0;
  for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true });
});

const text = (n: number) => `synthetic config ${n}\n`;
/** A workspace whose journal is full, with one more save on disk that is not bound. */
async function full() {
  const path = await mkdtemp(join(tmpdir(), "orrery-fold-faults-"));
  roots.push(path);
  const config = join(path, "orrery.config.yaml");
  await writeFile(config, text(0));
  const owner = reserveFirstRunOwnership(path);
  syntheticFirstRunWriter(path, 123);
  owner.attach({ url: "http://127.0.0.1:7654", pid: 123, tokenFile: "", exited: false, stop: async () => {} });
  const save = async (n: number) => {
    await writeFile(config, text(n));
    owner.rebindConfig!(hash(text(n - 1)), hash(text(n)));
  };
  for (let n = 1; n <= MAX_REBINDS; n++) await save(n);
  await mkdir(join(path, ".orrery"), { recursive: true });
  const attempt = join(path, OWNERSHIP_DIRECTORY, "000001");
  const files = async () =>
    Object.fromEntries(
      await Promise.all(
        (await readdir(attempt)).sort().map(async (n) => [n, await readFile(join(attempt, n), "utf8")]),
      ),
    ) as Record<string, string>;
  const bound = () => inspectFirstRunOwnership(path, true, true).effectiveHash;
  const recover = async () => {
    await writeFile(config, text(MAX_REBINDS + 1));
    await bindQuiescentConfiguration(path, hash(text(MAX_REBINDS)), hash(text(MAX_REBINDS + 1)), () => {});
  };
  return { path, attempt, save, files, bound, recover };
}
const LAST = hash(text(MAX_REBINDS));
const NEXT = hash(text(MAX_REBINDS + 1));
const bindingsOf = (files: object) => Object.keys(files).filter((name) => name.startsWith("config-rebind-"));

it.each([
  { stopped: "with nothing of its record written", at: 1, written: 0, kept: MAX_REBINDS },
  { stopped: "with half of its record written", at: 1, written: 0.5, kept: MAX_REBINDS },
  { stopped: "before its record is in place", at: 2, written: 1, kept: MAX_REBINDS },
  { stopped: "before the first binding leaves", at: 3, written: 1, kept: MAX_REBINDS },
  { stopped: "between two bindings", at: 10, written: 1, kept: MAX_REBINDS - 7 },
  { stopped: "before its record takes the first one's name", at: 34, written: 1, kept: 1 },
])("a fold stopped $stopped loses no binding, and the next bind finishes it", async ({ at, written, kept }) => {
  const f = await full();
  const before = await f.files();
  Object.assign(fault, { at, written, steps: 0, log: [] });
  await expect(f.save(MAX_REBINDS + 1)).rejects.toThrow();
  fault.at = 0;

  const left = await f.files();
  const ordinary = bindingsOf(left).filter((name) => name !== FOLDED_REBIND && name !== STAGED_REBIND);
  expect(ordinary).toHaveLength(kept);
  for (const name of ordinary) expect(left[name]).toBe(before[name]);
  expect(f.bound()).toBe(LAST);

  await f.recover();
  expect(f.bound()).toBe(NEXT);
  expect(bindingsOf(await f.files())).toEqual(["config-rebind-000001.json", "config-rebind-000002.json"]);
});

it("removes nothing before its record was renamed into place", async () => {
  const f = await full();
  Object.assign(fault, { at: 1000, steps: 0, log: [] });
  await f.save(MAX_REBINDS + 1);
  expect(fault.log.slice(0, 3)).toEqual([
    "write",
    `rename ${STAGED_REBIND} ${FOLDED_REBIND}`,
    "unlink config-rebind-000032.json",
  ]);
  expect(fault.log.slice(-3)).toEqual([
    "unlink config-rebind-000002.json",
    `rename ${FOLDED_REBIND} config-rebind-000001.json`,
    "write",
  ]);
});

it("goes on in the same window after a fold that a full disk stopped", async () => {
  const f = await full();
  Object.assign(fault, { at: 1, written: 0.5, steps: 0, log: [] });
  await expect(f.save(MAX_REBINDS + 1)).rejects.toThrow();
  fault.at = 0;
  await f.save(MAX_REBINDS + 1);
  expect(f.bound()).toBe(NEXT);
});

it.each([
  ["empty", () => ""],
  ["cut off", (whole: string) => whole.slice(0, 40)],
  ["for another configuration", (whole: string) => whole.replace(LAST, hash("other"))],
])("refuses a folded record that is %s and removes nothing", async (_, damaged) => {
  const f = await full();
  const last = JSON.parse((await f.files())["config-rebind-000032.json"]!) as object;
  await writeFile(
    join(f.attempt, FOLDED_REBIND),
    damaged(JSON.stringify({ ...last, previousHash: hash(text(0)) }) + "\n"),
  );
  const before = await f.files();
  expect(f.bound).toThrow();
  await expect(f.recover()).rejects.toThrow();
  expect(await f.files()).toEqual(before);
});
