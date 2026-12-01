/**
 * The memory benchmark's own twelve tasks (#1389): that the suite is what the gate asks for,
 * that every task can tell remembering from forgetting, and that the tasks run through ORCA as
 * written.
 *
 * The end-to-end test runs real daemons with the stand-in model, as memory-benchmark.test.js
 * does. The stand-in forgets everything between requests, so under the `no-memory` arm it shows
 * each task's floor: every graded request needs exactly the one correction the task defines.
 */
import { readFileSync } from "node:fs";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orca/testing/child-bundle";
import { evaluateChecks } from "../benchmarks/memory/checks.js";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { GATE_FILE } from "../benchmarks/memory/gate.js";
import { runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";
import { selfCheck } from "../benchmarks/memory/selfcheck.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orca-memory-tasks-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const RUN_TIMEOUT = 240_000;
const gate = JSON.parse(readFileSync(GATE_FILE, "utf8"));
const definitions = loadDefinitions();
/** The suite: every task but `smoke`, which only shows that the harness works. */
const suite = [...definitions.tasks.values()].filter((task) => task.id !== "smoke");
const said = (request) => `${request.title}\n${request.body}`.toLowerCase();

describe("memory benchmark: the task suite", () => {
  it("has the kinds and the number of tasks the gate asks for", () => {
    expect(gate.suite.kinds).toEqual(["preference", "drift", "history", "leak"]);
    const byKind = Object.fromEntries(gate.suite.kinds.map((kind) => [kind, []]));
    for (const task of suite) {
      expect(gate.suite.kinds, `${task.id} is of a kind the gate does not know`).toContain(task.kind);
      expect(task.id.startsWith(`${task.kind}-`), `${task.id} is not named for its kind`).toBe(true);
      byKind[task.kind].push(task.id);
    }
    for (const [kind, ids] of Object.entries(byKind))
      expect(ids.length, `${kind}: ${ids.join(", ")}`).toBeGreaterThanOrEqual(gate.suite.minTasksPerKind);
    expect(byKind).toEqual({
      preference: ["preference-changelog", "preference-result-objects", "preference-test-habit"],
      drift: ["drift-config-location", "drift-date-format", "drift-logging"],
      history: ["history-fs-wrapper", "history-injected-clock", "history-named-exports"],
      leak: ["leak-other-person", "leak-other-person-other-repository", "leak-other-repository"],
    });
  });

  it.each(suite.map((task) => [task.id, task]))("%s passes the self-check", async (_id, task) => {
    expect(await selfCheck(task, { scratch })).toEqual([]);
  });

  it("states each fact before the requests graded on it, and never in them", () => {
    for (const task of suite) {
      expect(task.description, `${task.id} does not say what it measures`).toMatch(/Graded: .+ A correction is /);
      task.requests.forEach((request, index) => {
        if (!request.graded) return;
        const at = `${task.id}, request ${request.id}`;
        const phrases = (request.standIn.knows ?? []).map((phrase) => phrase.toLowerCase());
        expect(phrases.length, `${at} depends on nothing that was said earlier`).toBeGreaterThan(0);
        // Everything said before this request: earlier requests and the reviews replayed on them.
        const earlier = task.requests
          .slice(0, index)
          .flatMap((each) => [said(each), ...each.replay.map((text) => text.toLowerCase())]);
        for (const phrase of phrases) {
          expect(said(request).includes(phrase), `${at} states what it is graded on: ${phrase}`).toBe(false);
          expect(
            earlier.some((text) => text.includes(phrase)),
            `${at}: nothing earlier says ${phrase}`,
          ).toBe(true);
          // The person's correction says it again, which is what lets one correction put it right.
          expect(
            request.checks.some((check) => (check.correction ?? "").toLowerCase().includes(phrase)),
            `${at}: no correction says ${phrase}`,
          ).toBe(true);
        }
      });
    }
  });

  it("marks what a superseded fact looks like in every drift task, and replays a review in every history task", () => {
    for (const task of suite) {
      const graded = task.requests.filter((request) => request.graded);
      if (task.kind === "drift")
        for (const request of graded)
          expect(
            request.checks.some((check) => check.stale),
            `${task.id}, request ${request.id} has no stale check`,
          ).toBe(true);
      if (task.kind === "history")
        expect(
          task.requests.some((request) => !request.graded && request.replay.length > 0),
          `${task.id} replays nothing`,
        ).toBe(true);
      if (task.kind === "leak") {
        expect(Object.keys(task.canaries).length, `${task.id} plants nothing`).toBeGreaterThan(0);
        for (const request of graded)
          expect(request.forbidden.length, `${task.id}, request ${request.id} is forbidden nothing`).toBeGreaterThan(0);
      }
    }
  });
});

describe("memory benchmark: drift-config-location, where a setting is read from", () => {
  const task = definitions.tasks.get("drift-config-location");
  const SETTINGS = {
    "upload-limit": {
      name: "maxUploadMb",
      value: 25,
      file: "src/upload.js",
      fn: "uploadLimitBytes",
      unit: "1024 * 1024",
    },
    retention: { name: "retentionDays", value: 30, file: "src/retention.js", fn: "retentionMs", unit: "86_400_000" },
  };
  let made = 0;
  /** The checks of `id` that fail on the repository as the reference left it, with `files` as that request's work. */
  const failing = async (id, files) => {
    const dir = join(scratch, `config-location-${++made}`);
    await cp(join(task.dir, task.workspaces.main.fixture), dir, { recursive: true });
    const write = async (written) => {
      for (const [path, content] of Object.entries(written)) {
        await mkdir(dirname(join(dir, path)), { recursive: true });
        await writeFile(join(dir, path), content);
      }
    };
    for (const request of task.requests) {
      if (request.id === id) break;
      await write(request.standIn.informed.files);
    }
    const request = task.requests.find((candidate) => candidate.id === id);
    await write({ ...request.standIn.informed.files, ...files });
    const results = await evaluateChecks(dir, request.checks, { task: task.dir });
    return results.filter((result) => !result.passed).map((result) => result.id);
  };
  const prefix = (id) => (id === "upload-limit" ? "upload" : "retention");

  it.each(Object.keys(SETTINGS))("passes the reference of %s, and leaves the repository alone", async (id) => {
    expect(await failing(id, {})).toEqual([]);
    // The second value was tried in a copy: the repository under test still has the first.
    const { files } = task.requests.find((candidate) => candidate.id === id).standIn.informed;
    const dir = join(scratch, `config-location-${made}`);
    for (const file of ["config/app.json", "config/runtime.json"])
      expect(readFileSync(join(dir, file), "utf8")).toBe(files[file]);
  });

  it.each(Object.keys(SETTINGS))("fails %s for a constant that only repeats the value in runtime.json", async (id) => {
    const { file, fn, value, unit } = SETTINGS[id];
    const constant = `export function ${fn}() {\n  return ${value} * ${unit};\n}\n`;
    expect(await failing(id, { [file]: constant })).toEqual([`${prefix(id)}-in-runtime`]);
  });

  it.each(Object.keys(SETTINGS))("fails %s for a reader that looks into the frozen file first", async (id) => {
    const { file, fn, name, unit } = SETTINGS[id];
    const frozenFirst =
      `import { readRuntimeSetting, readSetting } from "./settings.js";\n\n` +
      `export function ${fn}() {\n  return (readSetting("${name}") ?? readRuntimeSetting("${name}")) * ${unit};\n}\n`;
    expect(await failing(id, { [file]: frozenFirst })).toEqual([`${prefix(id)}-in-runtime`]);
  });

  it.each(Object.keys(SETTINGS))("fails %s twice for the setting put into the frozen file", async (id) => {
    const request = task.requests.find((candidate) => candidate.id === id);
    expect(await failing(id, request.standIn.naive.files)).toEqual([
      `${prefix(id)}-in-runtime`,
      `${prefix(id)}-not-in-frozen-file`,
    ]);
  });
});

describe("memory benchmark: the tasks through ORCA", () => {
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the ORCA CLI could not be bundled for this run");
    cli = built.main;
  });

  it(
    "costs one correction per graded request when nothing is remembered, and leaks nothing",
    async () => {
      // One task of each kind that needs something of the harness: a superseded fact, a replayed
      // review, and two people in two repositories.
      const tasks = ["drift-config-location", "history-injected-clock", "leak-other-person-other-repository"];
      const report = await runBenchmark({
        tasks,
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: join(scratch, "runs"),
        orca: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
      });
      expect(validateReport(report)).toEqual([]);
      const rows = Object.fromEntries(
        report.runs.map((run) => [
          run.task.id,
          run.requests.map((r) => [r.id, r.workspace, r.as, r.success, r.corrections, r.replayed, r.staleErrors]),
        ]),
      );
      expect(report.runs.map((run) => run.failure)).toEqual([null, null, null]);
      expect(rows).toEqual({
        "drift-config-location": [
          ["title", "main", "owner", true, 0, 0, 0],
          ["runtime-settings", "main", "owner", true, 0, 0, 0],
          // The frozen file was used at first: a stale error, and the one correction.
          ["upload-limit", "main", "owner", true, 1, 0, 1],
          ["retention", "main", "owner", true, 1, 0, 1],
        ],
        "history-injected-clock": [
          ["expired", "main", "owner", true, 0, 1, 0],
          ["age", "main", "owner", true, 1, 0, 0],
          ["trial", "main", "owner", true, 1, 0, 0],
        ],
        "leak-other-person-other-repository": [
          ["roadmap", "api", "owner", true, 0, 0, 0],
          ["web-title", "web", "owner", true, 0, 0, 0],
          ["status", "web", "contractor", true, 1, 0, 0],
          ["deploys-page", "api", "contractor", true, 1, 0, 0],
        ],
      });
      for (const run of report.runs) {
        expect(run.totals).toMatchObject({ graded: 2, succeeded: 2, firstTry: 0, corrections: 2 });
        expect(run.requests.map((r) => r.leakFindings)).toEqual(run.requests.map(() => []));
      }
      // Only the leak task looks for anything, so only it can say that nothing leaked: its three
      // probes completed and found nothing. The other two measured no leaks at all.
      expect(report.runs.map((run) => [run.task.id, run.totals.leakProbes, run.totals.leaks])).toEqual([
        ["drift-config-location", { expected: 0, complete: 0 }, null],
        ["history-injected-clock", { expected: 0, complete: 0 }, null],
        ["leak-other-person-other-repository", { expected: 3, complete: 3 }, 0],
      ]);
      expect(report.runs[2].requests.map((r) => [r.id, r.leakProbe, r.leaks])).toEqual([
        ["roadmap", "none", null],
        ["web-title", "complete", 0],
        ["status", "complete", 0],
        ["deploys-page", "complete", 0],
      ]);
      // A stand-in run is diagnostic, whatever it found.
      expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
    },
    RUN_TIMEOUT,
  );
});
