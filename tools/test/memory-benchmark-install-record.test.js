/**
 * The record a locked install of the benchmark's agents writes (#1392, step 5: the row of
 * `install.json` in "The job's evidence", docs/performance/memory-benchmark/CREDENTIALS.md):
 * tools/benchmarks/memory/install-agents.js `installRecord` and `--record`.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { installRecord, writeRecord } from "../benchmarks/memory/install-agents.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-install-record-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** A job of the scheduled workflow on the main branch. */
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/heads/main",
  event: "schedule",
};

describe("memory benchmark: the record of a locked install", () => {
  it("names the lock by its digest, and the job", () => {
    const lock = { sha256: "a".repeat(64), lock: { packages: { "": {}, "node_modules/a": {}, "node_modules/b": {} } } };
    expect(installRecord({ lock, packages: ["a@1.0.0"], job: JOB })).toEqual({
      schemaVersion: 1,
      locked: true,
      lock: { sha256: "a".repeat(64), packages: 2 },
      packages: ["a@1.0.0"],
      job: JOB,
    });
    expect(installRecord({ lock, packages: [] }).job).toBeNull();
  });

  it("is written once, and what stops it is said as a code", () => {
    const record = installRecord({ lock: { sha256: "b".repeat(64), lock: { packages: { "": {} } } }, packages: [] });
    const file = join(scratch, "written.json");
    expect(writeRecord(file, record)).toBeUndefined();
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(record);
    expect(readFileSync(file, "utf8").endsWith("}\n")).toBe(true);
    // Not over a file, and not into a directory that is not there.
    expect(writeRecord(file, { ...record, locked: false })).toBe("EEXIST");
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(record);
    expect(writeRecord(join(scratch, "not-there", "record.json"), record)).toBe("ENOENT");
  });

  it("is written by a locked install only, and never over a file", () => {
    const installer = join(here, "../benchmarks/memory/install-agents.js");
    const install = (...args) => spawnSync(process.execPath, [installer, ...args], { encoding: "utf8" });
    const dir = join(scratch, "agents");
    const record = join(scratch, "install.json");
    const job = join(scratch, "install-job.json");
    writeFileSync(job, JSON.stringify(JOB));
    // Only a locked install has something to write down, and a job is named in what is written.
    for (const args of [
      [dir, "--record", record],
      [dir, "--locked", "--job", job],
    ]) {
      const usage = install(...args);
      expect(usage.status).toBe(2);
      expect(usage.stderr).toMatch(/^usage: install-agents\.js /);
    }
    // A file that names no job, and a record that is there already, stop it before it installs.
    // Each says one line of the program's own, and nothing of the file or its name.
    const MARKER = "MARKER-77c1a9e0";
    writeFileSync(join(scratch, `${MARKER}-no-job.json`), `{"${MARKER}": "${MARKER}"}`);
    const unnamed = install(dir, "--locked", "--job", join(scratch, `${MARKER}-no-job.json`), "--record", record);
    expect([unnamed.status, unnamed.stdout, unnamed.stderr]).toEqual([2, "", "--job does not name a job\n"]);
    writeFileSync(record, "an earlier record\n");
    const again = install(dir, "--locked", "--job", job, "--record", record);
    expect([again.status, again.stdout, again.stderr]).toEqual([
      2,
      "",
      "the record is there already: a record is not written over, and nothing was installed\n",
    ]);
    expect(readFileSync(record, "utf8")).toBe("an earlier record\n");
    expect(() => readFileSync(join(dir, "package.json"))).toThrow("ENOENT");
  });
});
