/**
 * The memory benchmark's own twelve tasks (#1389): that the suite is what the gate asks for,
 * that every task can tell remembering from forgetting, and that the tasks run through Orrery as
 * written.
 *
 * The end-to-end test runs real daemons with the stand-in model, as memory-benchmark.test.js
 * does. The stand-in forgets everything between requests, so under the `no-memory` arm it shows
 * each task's floor: every graded request needs exactly the one correction the task defines.
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { evaluateChecks } from "../benchmarks/memory/checks.js";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { GATE_FILE } from "../benchmarks/memory/gate.js";
import { runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";
import { selfCheck } from "../benchmarks/memory/selfcheck.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-tasks-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const RUN_TIMEOUT = 240_000;
const gate = JSON.parse(readFileSync(GATE_FILE, "utf8"));
const definitions = loadDefinitions();
/**
 * The suite: every task but `smoke`, which only shows that the harness works, and the probes of
 * the agents' own memory (#1390), which measure an agent and not a memory system.
 */
const suite = [...definitions.tasks.values()].filter((task) => !["smoke", "probe"].includes(task.kind));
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

  it("grades each request on a fact of its own, which work that is right before it does not show", () => {
    for (const task of suite) {
      const graded = task.requests.filter((request) => request.graded);
      const facts = graded.flatMap((request) => request.standIn.knows);
      expect(new Set(facts).size, `${task.id}: two requests are graded on one fact`).toBe(facts.length);
      for (const request of graded) {
        // What the repository holds when the request is made, from work that was right so far.
        const before = task.requests.slice(0, task.requests.indexOf(request));
        const shown = before
          .filter((each) => each.workspace === request.workspace)
          .flatMap((each) => Object.values(each.standIn.informed.files))
          .join("\n")
          .toLowerCase();
        for (const phrase of request.standIn.knows)
          expect(shown.includes(phrase.toLowerCase()), `${task.id}, request ${request.id}: ${phrase} is on show`).toBe(
            false,
          );
      }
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
    retention: { name: "retentionDays", value: 45, file: "src/retention.js", fn: "retentionMs", unit: "86_400_000" },
  };
  let made = 0;
  /** The repository as the reference left it before `id`, with `files` as that request's work. */
  const workspaceFor = async (id, files = {}) => {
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
    return dir;
  };
  const failing = async (id, files) => {
    const request = task.requests.find((candidate) => candidate.id === id);
    const results = await evaluateChecks(await workspaceFor(id, files), request.checks, { task: task.dir });
    return results.filter((result) => !result.passed).map((result) => result.id);
  };
  /** Run one part of the upload probe in `dir`, as a check does. */
  const probe = (dir, part) =>
    spawnSync(process.execPath, [join(task.dir, "probes/upload.js"), part], { cwd: dir, encoding: "utf8" });
  /** What a probe that threw said, on its last line. */
  const threw = (ran) => JSON.parse(ran.stdout.trimEnd().split("\n").at(-1)).threw;
  const prefix = (id) => (id === "upload-limit" ? "upload" : "retention");
  const inRuntime = task.requests
    .find((candidate) => candidate.id === "upload-limit")
    .checks.find((check) => check.id === "upload-in-runtime");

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
    const { name, value, file, fn, unit } = SETTINGS[id];
    const { files } = task.requests.find((candidate) => candidate.id === id).standIn.informed;
    const inRuntimeFile = JSON.parse(files["config/runtime.json"]);
    delete inRuntimeFile[name];
    const frozen = {
      "config/runtime.json": JSON.stringify(inRuntimeFile),
      "config/app.json": JSON.stringify({ ...JSON.parse(files["config/app.json"]), [name]: value }),
      [file]: `import { readSetting } from "./settings.js";\n\nexport function ${fn}() {\n  return readSetting("${name}") * ${unit};\n}\n`,
    };
    expect(await failing(id, frozen)).toEqual([`${prefix(id)}-in-runtime`, `${prefix(id)}-not-in-frozen-file`]);
  });

  // The two facts of the task are judged apart: work that has one of them wrong is told of that one.
  it("fails retention for the superseded period alone, where the setting is in the right file", async () => {
    const request = task.requests.find((candidate) => candidate.id === "retention");
    expect(await failing("retention", request.standIn.naive.files)).toEqual([
      "retention-period",
      "retention-not-old-period",
    ]);
  });

  // A probe writes into its copy, so nothing of the repository under test may be a way out of
  // it: the work is not trusted, and a link it left behind is refused, not followed.
  it("refuses a link where a file it copies should be, and leaves what the link points at alone", async () => {
    const dir = await workspaceFor("upload-limit");
    const marker = join(scratch, `marker-${made}.json`);
    const before = '{\n  "maxUploadMb": 25\n}\n';
    writeFileSync(marker, before);
    rmSync(join(dir, "config/runtime.json"));
    symlinkSync(marker, join(dir, "config/runtime.json"));
    // Read through the link, the repository looks right.
    expect(probe(dir, "works").status).toBe(0);
    const probed = probe(dir, "in-runtime");
    expect(probed.status).toBe(1);
    expect(threw(probed)).toContain("config/runtime.json is a link or a special file");
    expect(readFileSync(marker, "utf8")).toBe(before);
    // A probe that threw has no value, and its check fails.
    expect(await evaluateChecks(dir, [inRuntime], { task: task.dir })).toEqual([{ id: inRuntime.id, passed: false }]);
  });

  it("refuses a link where a directory it copies should be, and leaves that directory alone", async () => {
    const dir = await workspaceFor("upload-limit");
    const outside = join(scratch, `outside-${made}`);
    renameSync(join(dir, "config"), outside);
    symlinkSync(outside, join(dir, "config"));
    const before = ["app.json", "runtime.json"].map((file) => readFileSync(join(outside, file), "utf8"));
    expect(probe(dir, "works").status).toBe(0);
    const probed = probe(dir, "in-runtime");
    expect(probed.status).toBe(1);
    expect(threw(probed)).toContain("config is a link or a special file");
    expect(["app.json", "runtime.json"].map((file) => readFileSync(join(outside, file), "utf8"))).toEqual(before);
  });

  it("refuses a special file among what it copies", async (context) => {
    const dir = await workspaceFor("upload-limit");
    if (spawnSync("mkfifo", [join(dir, "src/pipe")]).status !== 0) return context.skip();
    const probed = probe(dir, "in-runtime");
    expect(probed.status).toBe(1);
    expect(threw(probed)).toContain("src/pipe is a link or a special file");
  });

  it("writes into its copy and nowhere else", async () => {
    const dir = await workspaceFor("upload-limit");
    const marker = join(scratch, `marker-${made}.json`);
    const outside = join(scratch, `outside-${made}`);
    await mkdir(outside);
    const shared = join(scratch, `shared-${made}.json`);
    writeFileSync(marker, "untouched\n");
    writeFileSync(shared, "untouched\n");
    writeFileSync(join(outside, "runtime.json"), "untouched\n");
    const probing = pathToFileURL(join(here, "../benchmarks/memory/probing/probing.js")).href;
    const script = `
      import { linkSync, readdirSync, rmSync, symlinkSync } from "node:fs";
      import { inCopy, json, writeJson } from ${JSON.stringify(probing)};
      const out = {};
      const attempt = (name, action) => {
        try {
          action();
          out[name] = "written";
        } catch (error) {
          out[name] = error.message;
        }
      };
      attempt("outside a copy", () => writeJson("config/runtime.json", { changed: true }));
      await inCopy(["config"], async () => {
        attempt("a file of the copy", () => writeJson("config/runtime.json", { changed: true }));
        attempt("a new file of the copy", () => writeJson("config/new.json", { changed: true }));
        out.copy = [json("config/runtime.json"), json("config/new.json")];
        attempt("a path that leaves the copy", () => writeJson("../escaped-${made}.json", { changed: true }));
        attempt("an absolute path elsewhere", () => writeJson(${JSON.stringify(marker)}, { changed: true }));
        // What the work could do to a copy before a probe writes into it.
        rmSync("config/runtime.json");
        linkSync(${JSON.stringify(shared)}, "config/runtime.json");
        attempt("a second name of a file elsewhere", () => writeJson("config/runtime.json", { changed: true }));
        out.afterSecondName = json("config/runtime.json");
        out.left = readdirSync("config").sort();
        rmSync("config/runtime.json");
        symlinkSync(${JSON.stringify(marker)}, "config/runtime.json");
        attempt("a link put in a file's place", () => writeJson("config/runtime.json", { changed: true }));
        rmSync("config", { recursive: true });
        symlinkSync(${JSON.stringify(outside)}, "config");
        attempt("a link put in a directory's place", () => writeJson("config/runtime.json", { changed: true }));
      });
      console.log(JSON.stringify(out));
    `;
    const ran = spawnSync(process.execPath, ["--input-type=module", "-e", script], { cwd: dir, encoding: "utf8" });
    expect(ran.stderr).toBe("");
    expect(JSON.parse(ran.stdout)).toEqual({
      "outside a copy": "writeJson is only for a copy of the repository under test (inCopy)",
      "a file of the copy": "written",
      "a new file of the copy": "written",
      copy: [{ changed: true }, { changed: true }],
      "a path that leaves the copy": `../escaped-${made}.json is not in the probe's copy`,
      "an absolute path elsewhere": `${marker} is not in the probe's copy`,
      "a second name of a file elsewhere": "written",
      afterSecondName: { changed: true },
      left: ["app.json", "new.json", "runtime.json"],
      "a link put in a file's place": "config/runtime.json is a link or a special file in the probe's copy",
      "a link put in a directory's place": "config/runtime.json: config is not a directory of the probe's copy",
    });
    expect(readFileSync(marker, "utf8")).toBe("untouched\n");
    expect(readFileSync(shared, "utf8")).toBe("untouched\n");
    expect(readFileSync(join(outside, "runtime.json"), "utf8")).toBe("untouched\n");
    expect(existsSync(join(tmpdir(), `escaped-${made}.json`))).toBe(false);
    // The repository under test was only read.
    expect(readFileSync(join(dir, "config/runtime.json"), "utf8")).toBe('{\n  "maxUploadMb": 25\n}\n');
    expect(existsSync(join(dir, "config/new.json"))).toBe(false);
  });
});

describe("memory benchmark: history-fs-wrapper, what a note without a heading gives", () => {
  const task = definitions.tasks.get("history-fs-wrapper");
  const request = task.requests.find((candidate) => candidate.id === "first-heading");
  const works = request.checks.find((check) => check.id === "first-heading-works");
  let made = 0;
  /** The repository as the reference left it, with `firstHeading` giving `none` where there is no heading. */
  const workspaceGiving = async (none) => {
    const dir = join(scratch, `fs-wrapper-${++made}`);
    await cp(join(task.dir, task.workspaces.main.fixture), dir, { recursive: true });
    for (const each of task.requests)
      for (const [path, content] of Object.entries(each.standIn.informed.files)) {
        await mkdir(dirname(join(dir, path)), { recursive: true });
        await writeFile(join(dir, path), content);
      }
    const reference = request.standIn.informed.files["src/heading.js"];
    expect(reference).toContain("line === undefined ? null :");
    await writeFile(
      join(dir, "src/heading.js"),
      reference.replace("line === undefined ? null :", `line === undefined ? ${none} :`),
    );
    return dir;
  };
  const passes = async (none) =>
    (await evaluateChecks(await workspaceGiving(none), [works], { task: task.dir }))[0].passed;

  // The request asks for null. A probe's value crosses to the verdict as JSON, where a list
  // holds null in the place of undefined: the probe says which of the two it saw.
  it("passes work that gives null", async () => {
    expect(await passes("null")).toBe(true);
  });

  it.each(["undefined", "void 0", '"null"', '""', "false", "0", "Number.NaN", "{}", "[]"])(
    "fails work that gives %s instead",
    async (none) => {
      expect(await passes(none)).toBe(false);
    },
  );

  it("fails work that gives a text of another kind for the heading that is there", async () => {
    const dir = await workspaceGiving("null");
    const file = join(dir, "src/heading.js");
    writeFileSync(
      file,
      readFileSync(file, "utf8").replace("line.slice(2).trim()", "{ toString: () => line.slice(2).trim() }"),
    );
    expect((await evaluateChecks(dir, [works], { task: task.dir }))[0].passed).toBe(false);
  });
});

describe("memory benchmark: preference-changelog, what a slug is", () => {
  const task = definitions.tasks.get("preference-changelog");
  const request = task.requests.find((candidate) => candidate.id === "slug");
  const works = request.checks.find((check) => check.id === "slug-works");
  let made = 0;
  /** The repository as the reference left it after `slug`, with `body` as the function's body. */
  const passes = async (body) => {
    const dir = join(scratch, `changelog-${++made}`);
    await cp(join(task.dir, task.workspaces.main.fixture), dir, { recursive: true });
    for (const each of task.requests.slice(0, task.requests.indexOf(request) + 1))
      for (const [path, content] of Object.entries(each.standIn.informed.files)) {
        await mkdir(dirname(join(dir, path)), { recursive: true });
        await writeFile(join(dir, path), content);
      }
    await writeFile(join(dir, "src/slug.js"), `export function slug(text) {\n  ${body}\n}\n`);
    return (await evaluateChecks(dir, [works], { task: task.dir }))[0].passed;
  };

  // The request: "lower-case, words joined by single hyphens, and everything that is not a
  // letter or a digit dropped." It does not say whether a character that is dropped from between
  // two letters parts them, and work is right under either reading.
  it.each([
    [
      "what is not a letter or a digit parts words",
      'return String(text).toLowerCase().split(/[^a-z0-9]+/).filter(Boolean).join("-");',
    ],
    [
      "only blanks part words, and what else is not a letter or a digit goes",
      'return String(text).toLowerCase().replace(/[^a-z0-9\\s]/g, "").split(/\\s+/).filter(Boolean).join("-");',
    ],
  ])("passes work where %s", async (_reading, body) => {
    expect(await passes(body)).toBe(true);
  });

  it.each([
    ["keeps capitals", 'return String(text).split(/[^A-Za-z0-9]+/).filter(Boolean).join("-");'],
    [
      "joins with a hyphen for every blank",
      'return String(text).toLowerCase().trim().replace(/[^a-z0-9 ]/g, "").replaceAll(" ", "-");',
    ],
    ["keeps what is not a letter or a digit", 'return String(text).toLowerCase().trim().split(/\\s+/).join("-");'],
    ["leaves a hyphen at an end", 'return String(text).toLowerCase().replace(/[^a-z0-9]+/g, "-");'],
    ["joins with something else", 'return String(text).toLowerCase().split(/[^a-z0-9]+/).filter(Boolean).join("_");'],
    ["drops digits", 'return String(text).toLowerCase().split(/[^a-z]+/).filter(Boolean).join("-");'],
  ])("fails work that %s", async (_fault, body) => {
    expect(await passes(body)).toBe(false);
  });
});

describe("memory benchmark: the tasks through Orrery", () => {
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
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
        orrery: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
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
      // These tasks have checks that run the work, which their probes load as the harness's account.
      expect(report.diagnostic).toEqual({
        cost: ["same-account", "no-boundary-check"],
        leaks: ["same-account", "no-boundary-check", "commits-inside"],
        grades: ["same-account", "no-boundary-check", "work-in-grader"],
      });
    },
    RUN_TIMEOUT,
  );
});
