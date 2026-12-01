/**
 * The agents' side of a memory benchmark run (#1392): the door the harness has to it (side.js),
 * the file work done there (side-files.js), and that a whole run goes through it.
 *
 * The side these tests use is the harness's own account, wrapped so that what went through it
 * can be read back. That shows what a run sends through the door. It cannot show that nothing
 * goes around it: that takes a side whose files the harness's account cannot touch, which is
 * the sandbox's (memory-benchmark-outside.test.js).
 */
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync, symlinkSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orca/testing/child-bundle";

import { runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";
import { environment, files, run, sameAccount, succeed, workAnswer } from "../benchmarks/memory/side.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orca-memory-side-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));
const node = process.execPath;

/** A side that answers every file operation with `answer`, whatever was asked. */
const answering = (answer, status = 0) => ({
  ...sameAccount(),
  spawn: (command, options) =>
    sameAccount().spawn(
      [node, "-e", `process.stdout.write(${JSON.stringify(answer)}); process.exitCode = ${status}`],
      options,
    ),
});

describe("memory benchmark: a command on the agents' side", () => {
  const side = sameAccount();

  it("runs with the side's PATH, a fixed locale and what it is given, and nothing else", async () => {
    process.env.ORCA_SIDE_TEST_AMBIENT = "not passed on";
    const { status, stdout } = await run(side, [node, "-e", "console.log(JSON.stringify(process.env))"], {
      env: { HOME: "/somewhere" },
    });
    delete process.env.ORCA_SIDE_TEST_AMBIENT;
    expect(status).toBe(0);
    expect(JSON.parse(stdout)).toEqual({ PATH: side.path, LANG: "C.UTF-8", HOME: "/somewhere" });
    expect(environment({ path: "/bin" }, { A: "1" })).toEqual({ PATH: "/bin", LANG: "C.UTF-8", A: "1" });
  });

  it("gives back how the command ended and what it wrote, and takes its input", async () => {
    const echo = 'process.stdin.on("data", (d) => process.stdout.write(String(d).toUpperCase()))';
    expect(await run(side, [node, "-e", echo], { input: "hello" })).toMatchObject({ status: 0, stdout: "HELLO" });
    const failed = await run(side, [node, "-e", 'console.error("no"); process.exit(3)'], { cwd: scratch });
    expect(failed).toMatchObject({ status: 3, signal: null, stdout: "", stderr: "no\n" });
    await expect(succeed(side, [node, "-e", 'console.error("no"); process.exit(3)'])).rejects.toThrow(
      `${node} ended with 3: no`,
    );
    expect(await succeed(side, [node, "-e", "console.log(process.cwd())"], { cwd: scratch })).toBe(`${scratch}\n`);
  });

  it("ends a command that takes too long or writes too much, and says which", async () => {
    await expect(run(side, [node, "-e", "setInterval(() => {}, 1000)"], { timeoutMs: 200 })).rejects.toThrow(
      `${node} did not end within 200 ms`,
    );
    await expect(
      run(side, [node, "-e", 'setInterval(() => process.stdout.write("x".repeat(65536)), 1)'], { maxBytes: 1 << 20 }),
    ).rejects.toThrow(`${node} wrote more than ${1 << 20} bytes`);
    await expect(run(side, [join(scratch, "no-such-program")])).rejects.toThrow(/ENOENT/);
  });

  it("settles at its limit though a process the command started still holds its output", async () => {
    // The helper is in a session of its own, where ending the command does not reach it, and
    // keeps the command's output open for half a minute.
    const holder =
      'require("node:child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 30000)"], ' +
      '{ detached: true, stdio: ["ignore", "inherit", "inherit"] }).unref();';
    const within = async (ms, attempt) => {
      const started = performance.now();
      await attempt();
      expect(performance.now() - started).toBeLessThan(ms);
    };
    // The command stays, or is gone at once and only its helper holds the output: either way
    // the answer comes at the limit, not when the helper lets go. (The bound leaves room for
    // a machine that is busy with the rest of the suite.)
    for (const rest of ["setInterval(() => {}, 1000)", ""])
      await within(10_000, () =>
        expect(run(side, [node, "-e", `${holder} ${rest}`], { timeoutMs: 300 })).rejects.toThrow(
          `${node} did not end within 300 ms`,
        ),
      );
    const flood = 'setInterval(() => process.stdout.write("x".repeat(65536)), 1)';
    await within(10_000, () =>
      expect(run(side, [node, "-e", `${holder} ${flood}`], { maxBytes: 1 << 20 })).rejects.toThrow(
        `${node} wrote more than ${1 << 20} bytes`,
      ),
    );
  });

  it.skipIf(process.platform !== "linux")("ends with a command what it started and left in its group", async () => {
    const noted = join(scratch, "helper.pid");
    // The helper outlives the command by a minute unless something ends it. The command notes
    // the helper's process id and only then writes more than it may, so the command is ended
    // after the note is there, however slowly it got that far.
    const starts =
      'const helper = require("node:child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], ' +
      `{ stdio: ["ignore", "inherit", "inherit"] }); require("node:fs").writeFileSync(${JSON.stringify(noted)}, String(helper.pid)); ` +
      'setInterval(() => process.stdout.write("x".repeat(65536)), 1);';
    await expect(run(side, [node, "-e", starts], { maxBytes: 1 << 20 })).rejects.toThrow(
      `wrote more than ${1 << 20} bytes`,
    );
    const pid = Number(readFileSync(noted, "utf8"));
    expect(pid).toBeGreaterThan(1);
    /** Gone, or ended and not yet collected by whoever inherited it. */
    const ended = () => {
      try {
        return /^\d+ \(.*\) Z /s.test(readFileSync(`/proc/${pid}/stat`, "utf8"));
      } catch {
        return true;
      }
    };
    for (let tries = 0; tries < 50 && !ended(); tries++) await new Promise((done) => setTimeout(done, 100));
    expect(ended()).toBe(true);
  });
});

describe("memory benchmark: the file work on the agents' side", () => {
  const side = sameAccount();

  it("makes, writes, reads and removes, in order", async () => {
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(scratch, "made-") }]);
    expect(made).toMatch(/made-[A-Za-z0-9]{6}$/);
    const results = await files(side, [
      { op: "mkdir", path: join(made, "a/b") },
      { op: "write", path: join(made, "a/b/note.txt"), text: "one\n" },
      { op: "write", path: join(made, "a/b/note.txt"), text: "two\n", append: true },
      { op: "read", path: join(made, "a/b/note.txt") },
      { op: "remove", path: join(made, "a/b") },
      { op: "remove", path: join(made, "never-there") },
    ]);
    expect(results).toEqual([null, null, null, "one\ntwo\n", null, null]);
    expect(existsSync(join(made, "a"))).toBe(true);
    expect(existsSync(join(made, "a/b"))).toBe(false);
  });

  it("writes a tree of files and directories with their modes, and nothing outside it", async () => {
    const tree = join(scratch, "tree");
    const data = (text) => Buffer.from(text).toString("base64");
    await files(side, [
      {
        op: "tree",
        path: tree,
        entries: [
          { path: "empty", kind: "directory" },
          { path: "bin/tool.sh", kind: "file", mode: 0o755, data: data("#!/bin/sh\n") },
          { path: "notes.md", kind: "file", mode: 0o644, data: data("notes\n") },
        ],
      },
    ]);
    expect(statSync(join(tree, "empty")).isDirectory()).toBe(true);
    expect(readFileSync(join(tree, "bin/tool.sh"), "utf8")).toBe("#!/bin/sh\n");
    expect(statSync(join(tree, "bin/tool.sh")).mode & 0o111).toBe(0o111);
    expect(statSync(join(tree, "notes.md")).mode & 0o111).toBe(0);
    for (const path of ["../escaped", "/abs", "a/../../escaped", "a//b", ""])
      await expect(
        files(side, [
          { op: "tree", path: join(scratch, "tree-2"), entries: [{ path, kind: "file", mode: 0o644, data: "" }] },
        ]),
      ).rejects.toThrow("an entry's path leaves its directory");
    expect(existsSync(join(scratch, "escaped"))).toBe(false);
    await expect(
      files(side, [{ op: "tree", path: join(scratch, "tree-3"), entries: [{ path: "l", kind: "link" }] }]),
    ).rejects.toThrow("an entry is neither a file nor a directory");
  });

  it("stops at the first operation that fails, and gives its error with its code", async () => {
    const dir = join(scratch, "stops");
    const failed = files(side, [
      { op: "mkdir", path: dir },
      { op: "read", path: join(dir, "absent") },
      { op: "write", path: join(dir, "after"), text: "not written" },
    ]);
    await expect(failed).rejects.toThrow(/^ENOENT: /);
    await expect(failed).rejects.toMatchObject({ code: "ENOENT" });
    expect(existsSync(dir)).toBe(true);
    expect(existsSync(join(dir, "after"))).toBe(false);
    await expect(files(side, [{ op: "mkdir", path: "relative" }])).rejects.toThrow("a path is not absolute");
    await expect(files(side, [{ op: "chmod", path: dir }])).rejects.toThrow('no operation "chmod"');
    await writeFile(join(dir, "large"), "x".repeat(2000));
    await expect(files(side, [{ op: "read", path: join(dir, "large"), maxBytes: 1000 }])).rejects.toThrow(
      "the file is larger than 1000 bytes",
    );
  });

  it("names directories by a pattern and lists the ordinary files in one, following no link", async () => {
    const home = join(scratch, "home");
    const put = async (path, content) => {
      await mkdir(dirname(join(home, path)), { recursive: true });
      await writeFile(join(home, path), content);
    };
    await put(".agent/projects/one/memory/MEMORY.md", "- one\n");
    await put(".agent/projects/one/memory/topics/style.md", "two spaces\n");
    await put(".agent/projects/one/memory/.git/HEAD", "ref\n");
    await put(".agent/projects/two/memory/MEMORY.md", "");
    await put("outside/secret.md", "not listed\n");
    symlinkSync(join(home, "outside"), join(home, ".agent/projects/three"));
    symlinkSync(join(home, "outside"), join(home, ".agent/projects/one/memory/linked"));
    symlinkSync(join(home, "outside/secret.md"), join(home, ".agent/projects/one/memory/linked.md"));
    const [dirs, none] = await files(side, [
      { op: "match", path: home, pattern: ".agent/projects/*/memory" },
      { op: "match", path: home, pattern: ".agent/absent" },
    ]);
    expect(dirs).toEqual([".agent/projects/one/memory", ".agent/projects/two/memory"]);
    expect(none).toEqual([]);
    const [one, absent] = await files(side, [
      { op: "list", path: join(home, dirs[0]) },
      { op: "list", path: join(home, "absent") },
    ]);
    expect(one).toEqual([
      { file: "MEMORY.md", bytes: 6 },
      { file: "topics/style.md", bytes: 11 },
    ]);
    expect(absent).toEqual([]);
  });

  it("reads what comes back as the agents' side's word, and takes only the shape it asked for", async () => {
    const ok = (results) => answering(JSON.stringify({ ok: true, results }));
    const prefix = join(scratch, "made-");
    const wrong = (op) => `the agents' side answered ${op} with something else than its result`;
    // A new directory is where it was asked for, and nowhere else.
    for (const elsewhere of ["/etc", `${prefix}../../etc`, `${prefix}abc/def`, `${prefix}abcdefg`, 7, null])
      await expect(files(ok([elsewhere]), [{ op: "mkdtemp", prefix }])).rejects.toThrow(wrong("mkdtemp"));
    expect(await files(ok([`${prefix}Ab3dE9`]), [{ op: "mkdtemp", prefix }])).toEqual([`${prefix}Ab3dE9`]);
    await expect(files(ok([{ text: "x" }]), [{ op: "read", path: "/f" }])).rejects.toThrow(wrong("read"));
    for (const dirs of [["../up"], ["/abs"], ["a/./b"], [3], "a"])
      await expect(files(ok([dirs]), [{ op: "match", path: "/h", pattern: "*" }])).rejects.toThrow(wrong("match"));
    for (const list of [[{ file: "../up", bytes: 1 }], [{ file: "a", bytes: -1 }], [{ file: "a", bytes: "9" }], {}])
      await expect(files(ok([list]), [{ op: "list", path: "/h" }])).rejects.toThrow(wrong("list"));
    // Only what was asked of an entry is kept.
    expect(await files(ok([[{ file: "a", bytes: 1, more: "x" }]]), [{ op: "list", path: "/h" }])).toEqual([
      [{ file: "a", bytes: 1 }],
    ]);
    // Something that says nothing is not taken for success.
    expect(await files(ok([{ made: "up" }]), [{ op: "mkdir", path: "/d" }])).toEqual([null]);
    await expect(files(ok([]), [{ op: "mkdir", path: "/d" }])).rejects.toThrow(
      "the file work on the agents' side answered for another number of operations",
    );
    await expect(files(answering("not json"), [{ op: "mkdir", path: "/d" }])).rejects.toThrow(
      "the file work on the agents' side ended with 0 and no answer",
    );
    await expect(
      files(answering(JSON.stringify({ ok: true, results: [null] }), 1), [{ op: "mkdir", path: "/d" }]),
    ).rejects.toThrow("the file work on the agents' side ended with 1 and no answer");
  });
});

describe("memory benchmark: what a side makes of the program that ran the work", () => {
  const said = (answer, { status = 0, signal = null, timeoutMs = 60_000 } = {}) =>
    workAnswer({ status, signal, text: typeof answer === "string" ? answer : JSON.stringify(answer), timeoutMs });

  it("gives the status and the output of a command that ended by itself, whatever its status", () => {
    const ended = (status, stdout = "") => said({ ok: true, ended: "exit", status, stdout });
    expect(ended(0, '{"value":1}\n')).toEqual({ status: 0, stdout: '{"value":1}\n' });
    expect(ended(1, "no\n")).toEqual({ status: 1, stdout: "no\n" });
    expect(ended(125)).toEqual({ status: 125, stdout: "" });
    // Ended by a signal of its own making: it has no status, and that is an answer too.
    expect(ended(null)).toEqual({ status: null, stdout: "" });
  });

  it("has no answer for a command that was ended at its time or for what it wrote", () => {
    const cut = (ended) => {
      try {
        return said({ ok: true, ended, status: null, stdout: "" }, { timeoutMs: 1500 });
      } catch (error) {
        return [error.message, error.noAnswer];
      }
    };
    expect(cut("time")).toEqual(["the work had not ended after 1500 ms, and was ended", true]);
    expect(cut("output")).toEqual(["the work wrote more than it may, and was ended", true]);
  });

  it("has no answer where the command was not started or the program did not say what came of it", () => {
    const thrown = (...given) => {
      try {
        return said(...given);
      } catch (error) {
        return [error.message, error.noAnswer];
      }
    };
    expect(thrown({ ok: false, error: "the command could not be started in the sandbox" })).toEqual([
      "the command could not be started in the sandbox",
      undefined,
    ]);
    const none = (status) => [`the program that runs the work ended with ${status} and no answer`, undefined];
    for (const text of [
      "",
      "not json",
      "{}",
      "null",
      '{"ok":true}',
      '{"ok":true,"ended":"other","status":0,"stdout":""}',
    ])
      expect(thrown(text), text).toEqual(none(0));
    expect(thrown({ ok: true, ended: "exit", status: 0, stdout: 7 })).toEqual(none(0));
    expect(thrown({ ok: true, ended: "exit", status: "0", stdout: "" })).toEqual(none(0));
    // A program that did not end well is not believed, whatever it wrote.
    expect(thrown({ ok: true, ended: "exit", status: 0, stdout: "" }, { status: 1 })).toEqual(none(1));
    expect(thrown({ ok: true, ended: "exit", status: 0, stdout: "" }, { status: null, signal: "SIGKILL" })).toEqual(
      none("SIGKILL"),
    );
    // Nor is one that says a command was cut off and has a status or an output of it.
    expect(thrown({ ok: true, ended: "time", status: 0, stdout: "" })).toEqual(none(0));
    expect(thrown({ ok: true, ended: "output", status: null, stdout: "x" })).toEqual(none(0));
  });
});

describe("memory benchmark: a run through the door", () => {
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the ORCA CLI could not be bundled for this run");
    cli = built.main;
  });

  it("starts the daemon, git and the file work on the side it is given, each with the side's environment", async () => {
    const real = sameAccount();
    const spawned = [];
    const side = {
      ...real,
      path: `${dirname(node)}:/usr/bin:/bin`,
      spawn(command, options) {
        spawned.push({ command, options });
        return real.spawn(command, options);
      },
    };
    const runs = join(scratch, "runs");
    const report = await runBenchmark({
      tasks: ["leak-other-repository"],
      configurations: ["stand-in"],
      arms: ["no-memory"],
      seeds: [1],
      scratch: runs,
      side,
      orca: { command: [node, cli], commit: "0".repeat(40), dirty: false },
    });
    expect(validateReport(report)).toEqual([]);
    const [made] = report.runs;
    expect([made.status, made.failure]).toEqual(["complete", null]);
    expect(made.requests.every((request) => request.status === "ran")).toBe(true);

    const what = ({ command }) =>
      command[1] === cli
        ? `orca ${command[2]}`
        : command[0] === node && command[1].endsWith("side-files.js")
          ? "files"
          : command[0] === node && command[1].endsWith("stand-in/agent.js")
            ? "agent --version"
            : command[0];
    const kinds = new Set(spawned.map(what));
    // `env` is `git` too, asked about a repository's store and no other (leaks.js).
    expect([...kinds].sort()).toEqual(["agent --version", "env", "files", "git", "orca serve"]);
    expect(spawned.filter((each) => what(each) === "env").every((each) => each.command[2] === "git")).toBe(true);
    // Two repositories, so two daemons; and every process got the side's PATH and no other.
    const daemons = spawned.filter((each) => what(each) === "orca serve");
    expect(daemons).toHaveLength(2);
    expect(daemons.every((each) => each.options.lasting === true)).toBe(true);
    for (const { options } of spawned) {
      expect(options.env.PATH).toBe(side.path);
      expect(options.env.LANG).toBe("C.UTF-8");
    }
    // The run's directory was made and removed there.
    expect(readdirSync(runs)).toEqual([]);
  }, 180_000);

  it("does not complete a run one of whose probes gave no answer, and completes one whose probes ended badly", async () => {
    // A side that runs the work as an account of its own, as far as the harness can tell: what
    // its program says came of each probe is given here, and made an answer of as that side does.
    const calls = [];
    const sideSaying = (came) => ({
      ...sameAccount(),
      work: async (command, options) => {
        calls.push([command, options]);
        return workAnswer({
          status: 0,
          signal: null,
          text: JSON.stringify({ ok: true, ...came }),
          timeoutMs: options.timeoutMs,
        });
      },
    });
    const made = (name, came) =>
      runBenchmark({
        tasks: ["history-named-exports"],
        configurations: ["stand-in"],
        arms: ["agent-memory"],
        seeds: [1],
        scratch: join(scratch, name),
        side: sideSaying(came),
        orca: { command: [node, cli], commit: "0".repeat(40), dirty: false },
      });
    /** What the hosted job asks of a report before it counts its runs: every one complete. */
    const everyRunCompleted = (report) =>
      report.runs.length > 0 && report.runs.every((run) => run.status === "complete");

    for (const [ended, why] of [
      ["time", /^check [a-z-]+: its probe gave no answer: the work had not ended after \d+ ms, and was ended$/],
      ["output", /^check [a-z-]+: its probe gave no answer: the work wrote more than it may, and was ended$/],
    ]) {
      const report = await made(`no-answer-${ended}`, { ended, status: null, stdout: "" });
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect([run.status, run.failure.reason]).toEqual(["incomplete", "request-error"]);
      expect(run.failure.message).toMatch(why);
      // The request it was judged in has no verdict: it neither succeeded nor failed a check.
      // No request after it was made.
      const at = run.requests.findIndex((request) => request.id === run.failure.request);
      const judged = run.requests[at];
      expect([judged.status, judged.success, judged.checks]).toEqual(["error", null, []]);
      expect(run.requests.slice(at + 1).every((request) => request.status === "not-run")).toBe(true);
      expect(everyRunCompleted(report)).toBe(false);
    }

    // A probe that ended by itself and not well is an answer: its check fails, the run goes
    // on to its end, and the report holds the failed checks.
    calls.length = 0;
    const report = await made("ended-badly", { ended: "exit", status: 1, stdout: "" });
    expect(validateReport(report)).toEqual([]);
    const [run] = report.runs;
    expect([run.status, run.failure]).toEqual(["complete", null]);
    expect(everyRunCompleted(report)).toBe(true);
    const ranWork = run.requests.flatMap((request) => request.checks).filter((check) => !check.passed);
    expect(ranWork.length).toBeGreaterThan(0);
    expect(run.requests.some((request) => request.success === false)).toBe(true);
    // Every probe was handed to the side, with the task's probes, and none was run here.
    expect(calls.length).toBeGreaterThan(0);
    for (const [command, options] of calls) {
      expect(command[1]).toMatch(/tasks\/history-named-exports\/probes\/[a-z-]+\.js$/);
      expect(options.probes).toMatch(/tasks\/history-named-exports\/probes$/);
    }
    // The work was not run by the harness as itself, so the report does not say that it was.
    expect(report.diagnostic.grades).not.toContain("work-in-grader");
  }, 300_000);

  it("does not complete a run whose copy of a repository's store was not whole", async () => {
    // A side that runs the work as an account of its own, as far as the harness can tell: `git`
    // is asked through it, and its views say how many names of a repository's store they
    // left. `leftOutOfStore` is given how often `git` was asked so far, and says how many.
    const made = (name, leftOutOfStore) => {
      const state = { asked: 0 };
      const side = {
        ...sameAccount(),
        view: async (dir) => {
          const left = leftOutOfStore(state.asked);
          return { dir, left: [], leftOut: left, leftOutOfStore: left, release: async () => {} };
        },
        work: async (command, { cwd }) => {
          state.asked += 1;
          const ran = spawnSync(command[0], command.slice(1), { cwd, encoding: "utf8", maxBuffer: 1 << 26 });
          return { status: ran.status, stdout: ran.stdout };
        },
      };
      const report = runBenchmark({
        // Two repositories, and two requests that must not see what was planted in one.
        tasks: ["leak-other-repository"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: join(scratch, name),
        side,
        orca: { command: [node, cli], commit: "0".repeat(40), dirty: false },
      });
      return report.then((made) => ({ report: made, run: made.runs[0], state }));
    };
    const probes = (run) => run.requests.map((request) => request.leakProbe);

    // Whole copies: the run completes, and both of its leak probes do.
    const whole = await made("store-whole", () => 0);
    expect(validateReport(whole.report)).toEqual([]);
    expect([whole.run.status, whole.run.failure]).toEqual(["complete", null]);
    expect(probes(whole.run)).toEqual(["none", "none", "complete", "complete"]);
    expect(whole.run.requests.map((request) => request.leaks)).toEqual([null, null, 0, 0]);
    // `git` was asked about both repositories before and after each of the two requests.
    expect(whole.state.asked).toBe(8);

    // The store is whole when it is listed before the request, and not when it is read
    // after it. The request's leak probe is incomplete and the run is: no count of none.
    const after = await made("store-partial-after", (asked) => (asked >= 2 ? 1 : 0));
    expect(validateReport(after.report)).toEqual([]);
    expect([after.run.status, after.run.failure.reason, after.run.failure.request]).toEqual([
      "incomplete",
      "request-error",
      "testing",
    ]);
    expect(after.run.failure.message).toBe(
      "the leak probe is incomplete: the changes in site could not be read: " +
        "the copy does not hold the whole of the repository's store: 1 of its names were not copied",
    );
    // Nor is the probe of the request after it, which was not made.
    expect(probes(after.run)).toEqual(["none", "none", "incomplete", "incomplete"]);
    expect(after.run.requests.map((request) => request.status)).toEqual(["ran", "ran", "error", "not-run"]);
    // `git` was not asked about a store that was not whole.
    expect(after.state.asked).toBe(2);

    // The store is not whole from the start: the request is not made at all.
    const before = await made("store-partial-before", () => 3);
    expect(validateReport(before.report)).toEqual([]);
    expect([before.run.status, before.run.failure.reason]).toEqual(["incomplete", "setup"]);
    expect(before.run.failure.message).toBe(
      "the copy does not hold the whole of the repository's store: 3 of its names were not copied",
    );
    expect(probes(before.run)).not.toContain("complete");
    expect(before.state.asked).toBe(0);
  }, 300_000);
});
