/**
 * What the memory benchmark's sandbox programs say of an error that stopped them (#1392):
 * tools/benchmarks/memory/sandbox/stopped.js, and the three programs that use it beside the
 * grading check (run-inside.js, run-outside.js, boundary-check.js). A job keeps their reports
 * and what they print, so neither holds an error's text: a stage and a code, each one of a
 * fixed list. Everything here is data and made-up failures. No sandbox is made, and nothing
 * here needs root.
 */
import { spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import { STAGES as BOUNDARY, verdict } from "../benchmarks/memory/sandbox/boundary-check.js";
import { STAGES, render as renderInside } from "../benchmarks/memory/sandbox/run-inside.js";
import { render as renderOutside } from "../benchmarks/memory/sandbox/run-outside.js";
import { CASES, filesOf, newMarker, stoppedControl } from "../benchmarks/memory/sandbox/stopped-control.js";
import { CODES, Stopped, code, stoppedAt, where } from "../benchmarks/memory/sandbox/stopped.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = (name) => join(here, "../benchmarks/memory/sandbox", name);
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-stopped-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const node = process.execPath;
/** What a made-up failure carries wherever it can: none of it is to come out again. */
const MARKER = "MARKER-of-a-made-up-failure";
/** Run a program: `[status, stdout, stderr]`. */
const ran = (name, ...args) => {
  const ended = spawnSync(node, [program(name), ...args], { encoding: "utf8" });
  return [ended.status, ended.stdout, ended.stderr];
};
const reportOf = (file) => JSON.parse(readFileSync(file, "utf8"));
const NOT_MADE = "The sandbox could not be made and checked, and the command was not started.\n";
const committed = join(here, "fixtures/memory-benchmark");
const fixture = (name) => readFileSync(join(committed, name), "utf8");

describe("memory benchmark: what is said of an error that stopped a program", () => {
  it("is a stage of the program's own list and a code of a fixed list, and nothing of the error", () => {
    const stages = ["first", "second"];
    const failed = (thrown) =>
      Object.assign(new Error(`chmod ended with 1: ${MARKER}\n::error::${MARKER}`), { code: thrown, stderr: MARKER });
    expect(stoppedAt(stages, "second", failed("EACCES"))).toEqual({ stage: "second", code: "EACCES" });
    expect(stoppedAt(stages, "second", failed(undefined))).toEqual({ stage: "second", code: "OTHER" });
    // Text of the shape of a code is no code, and neither is a code of the runtime's own.
    for (const shaped of [`E${MARKER}`, "EMARKER", "ERR_MARKER_0123456789", "eacces", ["EACCES"], 13])
      expect(stoppedAt(stages, "first", failed(shaped))).toEqual({ stage: "first", code: "OTHER" });
    for (const stage of [MARKER, "third", undefined, null, ["first"]])
      expect(stoppedAt(stages, stage, failed("ENOENT"))).toEqual({ stage: "unknown", code: "ENOENT" });
    for (const thrown of [MARKER, null, undefined, { message: MARKER }, [MARKER], 7])
      expect(stoppedAt(stages, "first", thrown)).toEqual({ stage: "first", code: "OTHER" });
    // What cannot be asked for its code has none.
    const closed = Object.defineProperty({}, "code", {
      get() {
        throw new Error(MARKER);
      },
    });
    expect(stoppedAt(stages, "first", closed)).toEqual({ stage: "first", code: "OTHER" });

    expect(CODES).toContain("ENOENT");
    expect(CODES.every((each) => /^[A-Z]{3,16}$/.test(each))).toBe(true);
    expect([code("EPERM"), code("OTHER"), code(MARKER), code(undefined)]).toEqual(["EPERM", "OTHER", "OTHER", "OTHER"]);
    expect(where({ stage: "second", code: "EIO" })).toBe('"second" (EIO)');

    const error = new Stopped(stages, "second", failed("EIO"));
    expect(error.stopped).toEqual({ stage: "second", code: "EIO" });
    expect(error.message).toBe('stopped at "second" (EIO)');
    for (const text of [error.message, error.stack, JSON.stringify(error), String(error.cause)])
      expect(text).not.toContain("MARKER");
  });

  it("is read back from a report the same way, whoever wrote the report", () => {
    const stopped = (error) => ({ status: "not-made", closed: [], error });
    for (const render of [renderInside, renderOutside]) {
      expect(
        render(stopped({ stage: "probe", code: "FAILED" }))
          .split("\n")
          .at(-1),
      ).toBe('It was stopped by an error at "probe" (FAILED).');
      for (const error of [MARKER, { stage: MARKER, code: MARKER }, { stage: ["probe"] }, 0, ""])
        expect(render(stopped(error)).split("\n").at(-1)).toBe('It was stopped by an error at "unknown" (OTHER).');
      // A report without one says nothing of one.
      for (const error of [undefined, null]) expect(render(stopped(error))).toBe(NOT_MADE.trimEnd());
    }
    expect(verdict({ status: "not-made", error: { stage: "probe", code: "FAILED" } })).toBe(
      'The boundary check could not be made: it stopped at "probe" (FAILED).',
    );
    for (const error of [MARKER, { stage: MARKER, code: MARKER }, null, undefined])
      expect(verdict({ status: "not-made", error })).toBe(
        'The boundary check could not be made: it stopped at "unknown" (OTHER).',
      );
    expect(STAGES).toContain("probe");
    expect(BOUNDARY).toContain("probe");
  });
});

describe("memory benchmark: the sandbox programs, stopped by a failure that is made up", () => {
  it("run-inside.js says the stage and a code, and nothing of the account or the option it was given", () => {
    const report = join(scratch, "inside.json");
    // An account that is none: the error names it.
    expect(ran("run-inside.js", "--account", `${MARKER}; echo`, "--report", report, "--", "true")).toEqual([
      125,
      "",
      `${NOT_MADE}It was stopped by an error at "setup" (OTHER).\n`,
    ]);
    expect(reportOf(report)).toMatchObject({ status: "not-made", error: { stage: "setup", code: "OTHER" } });
    expect(readFileSync(report, "utf8")).not.toContain("MARKER");
    // An account of the shape of one that the system does not know: what `id` says of it names
    // it, and is not passed on.
    expect(ran("run-inside.js", "--account", "orrery-no-such-account", "--report", report, "--", "true")).toEqual([
      125,
      "",
      `${NOT_MADE}It was stopped by an error at "setup" (OTHER).\n`,
    ]);
    // A variable that is given without a name: what was given can be a value, and is not printed.
    expect(ran("run-inside.js", "--account", "65534:65534", "--env", MARKER, "--report", report, "--", "true")).toEqual(
      [125, "", `--env is <name>=<value>\n${NOT_MADE}It was stopped by an error at "options" (EINVAL).\n`],
    );
    expect(reportOf(report)).toMatchObject({ status: "not-made", error: { stage: "options", code: "EINVAL" } });
    expect(
      ran("run-inside.js", "--account", "65534:65534", "--collect", MARKER, "--report", report, "--", "true")[2],
    ).toBe(`--collect is <name>=<value>\n${NOT_MADE}It was stopped by an error at "options" (EINVAL).\n`);
    expect(readFileSync(report, "utf8")).not.toContain("MARKER");
  });

  it("run-outside.js does the same", () => {
    const report = join(scratch, "outside.json");
    const accounts = ["--agents-account", `${MARKER}-agents`, "--trusted-account", `${MARKER}-trusted`];
    expect(ran("run-outside.js", ...accounts, "--report", report, "--", "true")).toEqual([
      125,
      "",
      `${NOT_MADE}It was stopped by an error at "setup" (OTHER).\n`,
    ]);
    expect(reportOf(report)).toMatchObject({ status: "not-made", error: { stage: "setup", code: "OTHER" } });
    expect(readFileSync(report, "utf8")).not.toContain("MARKER");
    // One account for both sides is this program's own refusal, and has a code.
    const same = ["--agents-account", "65534:65534", "--trusted-account", "65534:65534"];
    expect(ran("run-outside.js", ...same, "--report", report, "--", "true")[2]).toBe(
      `${NOT_MADE}It was stopped by an error at "setup" (EINVAL).\n`,
    );
    expect(ran("run-outside.js", ...same, "--env", `=${MARKER}`, "--report", report, "--", "true")).toEqual([
      125,
      "",
      `--env is <name>=<value>\n${NOT_MADE}It was stopped by an error at "options" (EINVAL).\n`,
    ]);
    expect(reportOf(report)).toMatchObject({ status: "not-made", error: { stage: "options", code: "EINVAL" } });
    expect(readFileSync(report, "utf8")).not.toContain("MARKER");
  });

  it("boundary-check.js says the stage and a code, and nothing goes to its standard error", () => {
    const out = join(scratch, "boundary.json");
    const given = ["--trusted-account", "0:0", "--work", join(scratch, "boundary"), "--out", out];
    expect(ran("boundary-check.js", "--agents-account", `${MARKER}; echo`, ...given)).toEqual([
      2,
      'The boundary check could not be made: it stopped at "accounts" (OTHER).\n',
      "",
    ]);
    expect(reportOf(out)).toEqual({
      status: "not-made",
      error: { stage: "accounts", code: "OTHER" },
      ok: false,
      control: null,
      results: [],
      job: null,
    });
    expect(ran("boundary-check.js", "--render", out)).toEqual([
      0,
      'The boundary check could not be made: it stopped at "accounts" (OTHER).\n',
      "",
    ]);
  });

  // The job that publishes the wrapper's reports and what it prints stops it on purpose, in
  // these two ways and with a marker of its own, and compares what it captured with the files
  // committed here, byte for byte (stopped-control.js, below). What is tried here is that
  // those files are what the wrapper writes, on any machine and as any account.
  it("run-outside.js writes the reports and prints the lines that the job's control compares with", () => {
    const report = join(scratch, "control.json");
    const stopped = (...options) => {
      const [status, stdout, stderr] = ran("run-outside.js", ...options, "--report", report, "--", "true");
      return [status, stdout, stderr, readFileSync(report, "utf8")];
    };
    // An account of the shape of one that the system does not know: `id` names it in what it writes.
    const none = "orrery-none-00112233445566ff";
    expect(stopped("--agents-account", none, "--trusted-account", "0:0")).toEqual([
      125,
      "",
      fixture("stopped-setup-printed.txt"),
      fixture("stopped-setup-report.json"),
    ]);
    expect(stopped("--agents-account", "65534:65534", "--trusted-account", "0:0", "--env", none)).toEqual([
      125,
      "",
      fixture("stopped-options-printed.txt"),
      fixture("stopped-options-report.json"),
    ]);
    for (const name of ["setup-printed.txt", "setup-report.json", "options-printed.txt", "options-report.json"])
      expect(fixture(`stopped-${name}`)).not.toMatch(/orrery-none|MARKER/);
    // A report that was written is printed again as it was printed.
    writeFileSync(report, fixture("stopped-setup-report.json"));
    expect(ran("run-outside.js", "--render", report)).toEqual([0, fixture("stopped-setup-printed.txt"), ""]);
  });

  it("each says that a file names no job, and nothing of the file", () => {
    const none = join(scratch, "no-job.json");
    writeFileSync(none, `{"repository": "${MARKER}`);
    const out = join(scratch, "jobless.json");
    const given = ["--agents-account", "65534:65534", "--trusted-account", "0:0"];
    expect(ran("boundary-check.js", ...given, "--work", join(scratch, "jobless"), "--out", out, "--job", none)).toEqual(
      [2, "", "--job does not name a job\n"],
    );
    for (const wrapper of [
      ["run-outside.js", ...given],
      ["run-inside.js", "--account", "65534:65534"],
    ]) {
      expect(ran(...wrapper, "--report", out, "--job", none, "--", "true")).toEqual([
        125,
        "",
        `--job does not name a job\n${NOT_MADE}It was stopped by an error at "options" (EINVAL).\n`,
      ]);
      expect(readFileSync(out, "utf8")).not.toContain("MARKER");
      expect(reportOf(out)).toMatchObject({ status: "not-made", command: null, job: null });
    }
  });

  it("each prints one line of its own for anything else: an option that is none, a file that is no report", () => {
    const none = join(scratch, "no-report.json");
    writeFileSync(none, `{"status": "${MARKER}`);
    for (const [name, status] of [
      ["run-inside.js", 125],
      ["run-outside.js", 125],
      ["boundary-check.js", 2],
    ]) {
      const line = `${name} ended on an error, which it does not print.\n`;
      expect(ran(name, `--${MARKER}`, MARKER)).toEqual([status, "", line]);
      expect(ran(name, "--render", none)).toEqual([status, "", line]);
    }
  });
});

/**
 * The control of a job that publishes what a wrapper wrote when it was stopped
 * (stopped-control.js). What it captures is not published by being captured: a capture that is
 * rejected is in no place a job publishes from, and neither is one that was verified beside it.
 * The wrappers that are rejected here are stand-ins written for these tests.
 */
describe("memory benchmark: the control of what is published of a wrapper that is stopped", () => {
  const FILES = CASES.flatMap(({ name }) => Object.values(filesOf(name)));
  /** A place to publish to and a place to capture in, each new, and what is in them afterwards. */
  const places = (name) => {
    const dir = join(scratch, name);
    mkdirSync(join(dir, "staging"), { recursive: true });
    return {
      publish: join(dir, "published"),
      stagingIn: join(dir, "staging"),
      published: () => (existsSync(join(dir, "published")) ? readdirSync(join(dir, "published")).sort() : null),
      staged: () => readdirSync(join(dir, "staging")),
    };
  };
  const accounts = { agentsAccount: "65534:65534", trustedAccount: "0:0" };
  /**
   * A stand-in for the wrapper. It does what the wrapper does when it is stopped (the report
   * and the lines committed for the case, and 125), but for `how`, a statement that is run
   * with `marker`, `report`, `printed`, `write` and `end` in reach before it ends.
   */
  const standIn = (name, how) => {
    const file = join(scratch, `${name}.mjs`);
    writeFileSync(
      file,
      `import { readFileSync, writeFileSync } from "node:fs";
const args = process.argv.slice(2);
const committed = ${JSON.stringify(committed)};
if (args[0] === "--render") {
  process.stderr.write(readFileSync(committed + "/stopped-setup-printed.txt"));
  process.exit(0);
}
const after = (option) => args[args.indexOf(option) + 1];
const name = args.includes("--env") ? "options" : "setup";
const marker = name === "options" ? after("--env") : after("--agents-account");
let report = readFileSync(committed + "/stopped-" + name + "-report.json", "utf8");
let printed = readFileSync(committed + "/stopped-" + name + "-printed.txt", "utf8");
let write = true;
let end = 125;
${how}
if (write) writeFileSync(after("--report"), report);
process.stderr.write(printed);
process.exit(end);
`,
    );
    return file;
  };

  it("publishes copies of what it verified, and prints the lines, when the wrapper says a stage and a code", () => {
    const at = places("holds");
    const made = stoppedControl({ ...accounts, publish: at.publish, stagingIn: at.stagingIn });
    expect(made).toEqual({
      ok: true,
      published: FILES,
      printed: [fixture("stopped-setup-printed.txt"), fixture("stopped-options-printed.txt")],
    });
    expect(at.published()).toEqual([...FILES].sort());
    for (const file of FILES) expect(readFileSync(join(at.publish, file), "utf8")).toBe(fixture(file));
    // Where it captured is gone.
    expect(at.staged()).toEqual([]);
    // A stand-in that does as the wrapper does is no different, so that what the next test
    // rejects is rejected for what each stand-in does and for nothing else.
    const same = places("stand-in-holds");
    const wrapper = standIn("as-the-wrapper", "");
    expect(stoppedControl({ ...accounts, publish: same.publish, stagingIn: same.stagingIn, wrapper }).ok).toBe(true);
    expect(same.published()).toEqual([...FILES].sort());
  });

  it("publishes nothing when a capture is rejected: not the rejected one, and not one verified before it", () => {
    const rejected = [
      [
        "marker-in-report",
        'report = report.replace("OTHER", marker).replace("EINVAL", marker);',
        "the report holds the marker",
      ],
      ["marker-in-printed", "printed += `id: '${marker}': no such user\\n`;", "what was printed holds the marker"],
      [
        "message-in-report",
        'report = report.replace(/"error": \\{[^}]*\\}/, \'"error": "Command failed: id"\');',
        "the report is not the file committed for it",
      ],
      [
        "line-in-printed",
        'printed += "It failed: Command failed\\n";',
        "what was printed is not the file committed for it",
      ],
      ["ended-well", "end = 0;", "the wrapper did not end with 125"],
      ["ended-otherwise", "end = 1;", "the wrapper did not end with 125"],
      ["no-report", "write = false;", "the wrapper wrote no report"],
      ["too-much-printed", 'printed = "x".repeat(200_000);', "the wrapper printed more than 65536 bytes"],
    ];
    for (const [name, how, said] of rejected) {
      // Rejected in the first case, and in the second after the first was verified.
      for (const [only, first] of [
        ["", "setup"],
        ['if (name === "options") ', "options"],
      ]) {
        const at = places(`${name}-${first}`);
        const marker = newMarker();
        const wrapper = standIn(`${name}-${first}`, `${only}{ ${how} }`);
        const made = stoppedControl({ ...accounts, publish: at.publish, stagingIn: at.stagingIn, wrapper, marker });
        expect([name, made]).toEqual([name, { ok: false, problem: `${first}: ${said}` }]);
        // Nothing is where a job publishes from, and nothing is left where it was captured.
        expect([name, at.published(), at.staged()]).toEqual([name, null, []]);
        expect(JSON.stringify(made)).not.toContain(marker);
      }
    }
    // A report that is printed again otherwise than it was printed: both cases were verified
    // by then, and still nothing is published.
    const at = places("rendered-otherwise");
    const wrapper = join(scratch, "rendered-otherwise.mjs");
    writeFileSync(
      wrapper,
      readFileSync(standIn("rendered", ""), "utf8").replace(
        'process.stderr.write(readFileSync(committed + "/stopped-setup-printed.txt"));',
        'process.stderr.write("It failed: Command failed\\n");',
      ),
    );
    expect(stoppedControl({ ...accounts, publish: at.publish, stagingIn: at.stagingIn, wrapper })).toEqual({
      ok: false,
      problem: "setup: the report is not printed again as it was printed",
    });
    expect([at.published(), at.staged()]).toEqual([null, []]);
  });

  // It runs as root in a job, and the place to publish to is a path it is given. A path that
  // is mistyped names something else, so nothing that is there already is removed or written
  // into, whatever it is, and the wrapper is not started.
  it("leaves what is at the place to publish to as it is, and starts nothing, when anything is there already", () => {
    const started = join(scratch, "started-all-the-same");
    const wrapper = standIn("tells-that-it-started", `writeFileSync(${JSON.stringify(started)}, "");`);
    const tree = (dir) =>
      readdirSync(dir, { recursive: true, withFileTypes: true })
        .map((entry) => [
          join(entry.parentPath, entry.name).slice(dir.length),
          entry.isFile() ? readFileSync(join(entry.parentPath, entry.name), "utf8") : entry.isDirectory(),
        ])
        .sort();
    const there = "the place to publish to is there already, and is left as it is";
    const refused = (at, said) => {
      const made = stoppedControl({ ...accounts, publish: at.publish, stagingIn: at.stagingIn, wrapper });
      expect(made).toEqual({ ok: false, problem: said });
      expect([at.staged(), existsSync(started)]).toEqual([[], false]);
    };

    // A directory with files of someone else's, some of them named as this would name its own.
    const unrelated = places("unrelated");
    mkdirSync(join(unrelated.publish, "kept/deeper"), { recursive: true });
    writeFileSync(join(unrelated.publish, "notes.txt"), "not this program's\n");
    writeFileSync(join(unrelated.publish, "kept/deeper/data.json"), '{"kept": true}\n');
    writeFileSync(join(unrelated.publish, "stopped-setup-report.json"), "an older one\n");
    const before = tree(unrelated.publish);
    expect(before).toHaveLength(5);
    refused(unrelated, there);
    expect(tree(unrelated.publish)).toEqual(before);

    // An empty directory, a file, and a link to a directory with a file in it.
    const empty = places("empty");
    mkdirSync(empty.publish);
    refused(empty, there);
    expect(empty.published()).toEqual([]);
    const file = places("a-file");
    writeFileSync(file.publish, "a file\n");
    refused(file, there);
    expect(readFileSync(file.publish, "utf8")).toBe("a file\n");
    const linked = places("a-link");
    const target = join(scratch, "linked-to");
    mkdirSync(target);
    writeFileSync(join(target, "kept.txt"), "kept\n");
    symlinkSync(target, linked.publish);
    refused(linked, there);
    expect([lstatSync(linked.publish).isSymbolicLink(), tree(target)]).toEqual([true, [["/kept.txt", "kept\n"]]]);
    // A link that leads nowhere is something at that path all the same.
    const dangling = places("a-dangling-link");
    symlinkSync(join(scratch, "nowhere"), dangling.publish);
    refused(dangling, there);
    expect([lstatSync(dangling.publish).isSymbolicLink(), existsSync(join(scratch, "nowhere"))]).toEqual([true, false]);

    // A place in a directory that is not there is not made, with the directories on the way to it.
    const deep = places("deep");
    const under = { ...deep, publish: join(deep.publish, "not-there", "published") };
    refused(under, "the directory to publish in is not there");
    expect(deep.published()).toBeNull();

    // The stand-in does tell when it is started: where nothing is in the way, it was.
    const free = places("nothing-in-the-way");
    expect(stoppedControl({ ...accounts, publish: free.publish, stagingIn: free.stagingIn, wrapper }).ok).toBe(true);
    expect(existsSync(started)).toBe(true);

    // The program says so, ends with 1, and leaves the same.
    const given = ["--agents-account", "65534:65534", "--trusted-account", "0:0", "--publish", unrelated.publish];
    expect(ran("stopped-control.js", ...given)).toEqual([
      1,
      `The control did not hold, and nothing of it is published: ${there}.\n`,
      "",
    ]);
    expect(tree(unrelated.publish)).toEqual(before);
  });

  it("refuses a marker that is none, or that names an account, before it starts anything", () => {
    for (const [marker, said] of [
      ["root", "the marker is not of the shape of one"],
      ["orrery-none-XYZ", "the marker is not of the shape of one"],
    ]) {
      const at = places(`marker-${marker}`);
      expect(stoppedControl({ ...accounts, publish: at.publish, stagingIn: at.stagingIn, marker })).toEqual({
        ok: false,
        problem: said,
      });
      expect([at.published(), at.staged()]).toEqual([null, []]);
    }
    expect(newMarker()).toMatch(/^orrery-none-[0-9a-f]{16}$/);
    expect(newMarker()).not.toBe(newMarker());
  });

  it("as a program prints the verified lines and ends with 0, and needs to be told where to publish", () => {
    const at = places("program");
    const given = ["--agents-account", "65534:65534", "--trusted-account", "0:0"];
    expect(ran("stopped-control.js", ...given, "--publish", at.publish)).toEqual([
      0,
      `${fixture("stopped-setup-printed.txt")}${fixture("stopped-options-printed.txt")}A wrapper that is stopped publishes a stage and a code, and nothing of what stopped it.\n`,
      "",
    ]);
    expect(at.published()).toEqual([...FILES].sort());
    expect(ran("stopped-control.js", ...given)).toEqual([1, "", "--publish is required\n"]);
    expect(ran("stopped-control.js", `--${MARKER}`)).toEqual([
      1,
      "",
      "stopped-control.js ended on an error, which it does not print.\n",
    ]);
  });
});
