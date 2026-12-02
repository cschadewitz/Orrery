/**
 * What the memory benchmark's sandbox programs say of an error that stopped them (#1392):
 * tools/benchmarks/memory/sandbox/stopped.js, and the three programs that use it beside the
 * grading check (run-inside.js, run-outside.js, boundary-check.js). A job keeps their reports
 * and what they print, so neither holds an error's text: a stage and a code, each one of a
 * fixed list. Everything here is data and made-up failures. No sandbox is made, and nothing
 * here needs root.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import { STAGES as BOUNDARY, verdict } from "../benchmarks/memory/sandbox/boundary-check.js";
import { STAGES, render as renderInside } from "../benchmarks/memory/sandbox/run-inside.js";
import { render as renderOutside } from "../benchmarks/memory/sandbox/run-outside.js";
import { CODES, Stopped, code, stoppedAt, where } from "../benchmarks/memory/sandbox/stopped.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = (name) => join(here, "../benchmarks/memory/sandbox", name);
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-stopped-test-"));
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
    expect(ran("run-inside.js", "--account", "orca-no-such-account", "--report", report, "--", "true")).toEqual([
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
    });
    expect(ran("boundary-check.js", "--render", out)).toEqual([
      0,
      'The boundary check could not be made: it stopped at "accounts" (OTHER).\n',
      "",
    ]);
  });

  // The job that publishes the wrapper's reports and what it prints stops it on purpose, in
  // these two ways and with a marker of its own, and compares what is to be published with the
  // files committed here, byte for byte (memory-benchmark-agents.yml). What is tried here is
  // that those files are what the wrapper writes, on any machine and as any account.
  it("run-outside.js writes the reports and prints the lines that the job's control compares with", () => {
    const fixture = (name) => readFileSync(join(here, "fixtures/memory-benchmark", name), "utf8");
    const report = join(scratch, "control.json");
    const stopped = (...options) => {
      const [status, stdout, stderr] = ran("run-outside.js", ...options, "--report", report, "--", "true");
      return [status, stdout, stderr, readFileSync(report, "utf8")];
    };
    // An account of the shape of one that the system does not know: `id` names it in what it writes.
    const none = "orca-none-00112233445566ff";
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
      expect(fixture(`stopped-${name}`)).not.toMatch(/orca-none|MARKER/);
    // A report that was written is printed again as it was printed.
    writeFileSync(report, fixture("stopped-setup-report.json"));
    expect(ran("run-outside.js", "--render", report)).toEqual([0, fixture("stopped-setup-printed.txt"), ""]);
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
