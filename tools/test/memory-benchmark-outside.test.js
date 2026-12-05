/**
 * The memory benchmark with the harness outside the sandbox and the agents inside (#1392, step
 * 3): the copier that lets the harness read a directory of the agents' side as data
 * (sandbox/copy-out.py), the launcher that puts a command inside for a caller that cannot
 * signal it (sandbox/launch.js), the sandbox side of the harness's door (side.js
 * `sandboxSide`), and the program that starts a run that way (sandbox/run-outside.js).
 *
 * Making and entering a sandbox needs root, so the tests that do are skipped where the suite
 * is not root, as the sandbox's own are (memory-benchmark-sandbox.test.js). There the harness
 * is root itself and asks nothing of `sudo`. The copier needs no root to be tried: it then
 * copies for the account that runs it.
 */
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import {
  chmodSync,
  chownSync,
  closeSync,
  existsSync,
  ftruncateSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";

import { probed } from "../benchmarks/memory/checks.js";
import { gitOnCopy, objectsOf, seeChanges, snapshotTree, watchFor } from "../benchmarks/memory/leaks.js";
import { validateReport } from "../benchmarks/memory/report.js";
import { judgeOutside, render, runOutside } from "../benchmarks/memory/sandbox/run-outside.js";
import { createSandbox, destroySandbox, unavailable } from "../benchmarks/memory/sandbox/sandbox.js";
import { files, run, sandboxSide, succeed } from "../benchmarks/memory/side.js";
import { written } from "./memory-benchmark-verdicts.js";

const here = dirname(fileURLToPath(import.meta.url));
const benchmark = join(here, "../benchmarks/memory");
const COPY_OUT = join(benchmark, "sandbox/copy-out.py");
const LAUNCH = join(benchmark, "sandbox/launch.js");
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-outside-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const node = process.execPath;
const hasPython = spawnSync("python3", ["--version"]).status === 0;
/** The agents' account of these tests, by number: no name has to exist. */
const AGENTS = "65534:65534";
/**
 * The account the work is run as to be graded, in these tests. It is not the one the tests of
 * the program that runs the work use (memory-benchmark-work.test.js), which count that
 * account's processes on this machine while these run.
 */
const WORK = "65532:65532";

describe.skipIf(process.platform !== "linux" || !hasPython)("memory benchmark: the copy the harness reads", () => {
  const base = join(scratch, "copy");
  const outside = join(scratch, "copy-outside");
  let made = 0;
  /** Run the copier on `relative` under `base`, into a new empty directory. */
  const copy = (
    relative,
    {
      skip = [],
      entries = 1000,
      bytes = 1 << 20,
      seconds = 60,
      into,
      uid = process.getuid(),
      gid = process.getgid(),
      readers = "owner",
      agents = process.getuid(),
    } = {},
  ) => {
    const destination = into ?? join(scratch, `copied-${made++}`);
    if (!into) mkdirSync(destination);
    const ran = spawnSync(
      "python3",
      ["-I", COPY_OUT, base, relative, destination, uid, gid, readers, agents, entries, bytes, seconds, ...skip].map(
        String,
      ),
      { encoding: "utf8" },
    );
    return {
      status: ran.status,
      signal: ran.signal,
      said: ran.stdout,
      answer: ran.stdout ? JSON.parse(ran.stdout) : null,
      destination,
    };
  };

  beforeAll(() => {
    mkdirSync(join(base, "run/work/src/deep"), { recursive: true });
    mkdirSync(join(base, "run/work/.git"));
    mkdirSync(join(base, "run/work/src/.git"));
    mkdirSync(outside);
    writeFileSync(join(outside, "secret.txt"), "not the agents'\n");
    writeFileSync(join(base, "run/work/notes.md"), "notes\n");
    writeFileSync(join(base, "run/work/.git/config"), "[core]\n");
    writeFileSync(join(base, "run/work/src/.git/kept"), "a directory of this name below the top is copied\n");
    writeFileSync(join(base, "run/work/src/tool.sh"), "#!/bin/sh\n", { mode: 0o755 });
    writeFileSync(join(base, "run/work/src/deep/closed.txt"), "closed to others\n", { mode: 0o600 });
    symlinkSync(join(outside, "secret.txt"), join(base, "run/work/link-to-file"));
    symlinkSync(outside, join(base, "run/work/src/link-to-directory"));
    symlinkSync(outside, join(base, "run/linked"));
    spawnSync("mkfifo", [join(base, "run/work/src/pipe")]);
  });

  it("copies ordinary files and directories, with whether they can be run, and says what it left", () => {
    const { status, answer, destination } = copy("run/work", { skip: [".git"] });
    expect(status).toBe(0);
    expect(answer).toEqual({
      ok: true,
      files: 4,
      directories: 3,
      bytes: 6 + 49 + 10 + 17,
      left: [
        { path: "link-to-file", why: "link" },
        { path: "src/link-to-directory", why: "link" },
        { path: "src/pipe", why: "other" },
      ],
      leftOut: 3,
      leftOutOfStore: 0,
    });
    expect(readdirSync(destination).sort()).toEqual(["notes.md", "src"]);
    expect(readdirSync(join(destination, "src")).sort()).toEqual([".git", "deep", "tool.sh"]);
    expect(readFileSync(join(destination, "src/deep/closed.txt"), "utf8")).toBe("closed to others\n");
    // A copy is its reader's alone, and keeps of a file's mode only whether its owner may run it.
    expect(statSync(join(destination, "src/tool.sh")).mode & 0o777).toBe(0o700);
    expect(statSync(join(destination, "notes.md")).mode & 0o777).toBe(0o600);
    expect(statSync(join(destination, "src")).mode & 0o777).toBe(0o700);
    expect(statSync(join(destination, "src")).uid).toBe(process.getuid());
  });

  it.skipIf(process.getuid() !== 0)("makes a copy a group can read and not write, when it is whole", () => {
    // The group of an account the work is run as: no account of these tests is in it.
    const group = 65532;
    const { status, destination } = copy("run/work", { skip: [".git"], gid: group, readers: "group" });
    expect(status).toBe(0);
    const of = (path) => {
      const { uid, gid, mode } = statSync(join(destination, path));
      return [uid, gid, (mode & 0o7777).toString(8)];
    };
    expect(of("")).toEqual([0, group, "750"]);
    expect(of("src")).toEqual([0, group, "750"]);
    expect(of("src/deep")).toEqual([0, group, "750"]);
    expect(of("notes.md")).toEqual([0, group, "640"]);
    expect(of("src/tool.sh")).toEqual([0, group, "750"]);
    expect(of("src/deep/closed.txt")).toEqual([0, group, "640"]);
    // A copy that was cut short is not opened to the group: its top is as it was made.
    const into = join(scratch, "cut-short");
    mkdirSync(into, { mode: 0o700 });
    const cut = copy("run/work", { bytes: 20, gid: group, readers: "group", into });
    expect(cut.answer).toEqual({ ok: false, error: "more than 20 bytes to copy" });
    const top = statSync(into);
    expect([top.gid, (top.mode & 0o7777).toString(8)]).toEqual([process.getgid(), "700"]);
    // Who may read it is one of two words.
    expect(copy("run/work", { readers: "all" }).answer.error).toMatch(/^usage: copy-out\.py /);
  });

  it("counts what it left, however much that is, and what of it is of the directory's own store", () => {
    // More links than the list of what was left holds, and after them one in the store: a
    // second name for an object, as a repository that shares its objects has.
    const many = join(base, "more/many");
    mkdirSync(join(many, ".git/objects/ab"), { recursive: true });
    mkdirSync(join(many, "src/.git"), { recursive: true });
    writeFileSync(join(many, ".git/objects/ab/kept"), "an object\n");
    for (let at = 0; at < 150; at++) symlinkSync(join(outside, "secret.txt"), join(many, `link-${at}`));
    symlinkSync(join(outside, "secret.txt"), join(many, ".git/objects/ab/elsewhere"));
    symlinkSync(join(outside, "secret.txt"), join(many, "src/.git/elsewhere"));
    const { status, answer, destination } = copy("more/many");
    expect(status).toBe(0);
    expect([answer.left.length, answer.leftOut, answer.leftOutOfStore]).toEqual([100, 152, 1]);
    expect(readdirSync(join(destination, ".git/objects/ab"))).toEqual(["kept"]);
    // Asked to leave the store out, it left nothing of it: it was not to be copied.
    const without = copy("more/many", { skip: [".git"] }).answer;
    expect([without.left.length, without.leftOut, without.leftOutOfStore]).toEqual([100, 151, 0]);
    // A store that is itself a link is a store that was left.
    const linked = join(base, "more/linked-store");
    mkdirSync(linked);
    symlinkSync(join(many, ".git"), join(linked, ".git"));
    const none = copy("more/linked-store");
    expect([none.answer.left, none.answer.leftOut, none.answer.leftOutOfStore]).toEqual([
      [{ path: ".git", why: "link" }],
      1,
      1,
    ]);
    expect(readdirSync(none.destination)).toEqual([]);
  });

  it("reads nothing through a link, in the directory or on the way to it", () => {
    const whole = copy("run");
    expect(whole.answer.left).toContainEqual({ path: "linked", why: "link" });
    expect(existsSync(join(whole.destination, "linked"))).toBe(false);
    const found = spawnSync("grep", ["-rl", "not the agents'", whole.destination], { encoding: "utf8" });
    expect(found.stdout).toBe("");

    const through = copy("run/linked");
    expect(through.status).toBe(1);
    expect(through.answer).toEqual({
      ok: false,
      error: "the directory to copy, or one on the way to it, is not a directory, or is a link to one",
    });
    expect(readdirSync(through.destination)).toEqual([]);
    expect(copy("run/not-there").answer).toEqual({
      ok: false,
      error: "the directory to copy, or one on the way to it, could not be opened: No such file or directory",
    });
    for (const relative of ["../copy-outside", "run/../../copy-outside", "/etc", ""])
      expect(copy(relative).answer).toEqual({ ok: false, error: "the path under the base is not a path under it" });
  });

  it("stops at its limits, and a copy that stopped is not an answer", () => {
    expect(copy("run/work", { entries: 3 }).answer).toEqual({ ok: false, error: "more than 3 names to copy" });
    expect(copy("run/work", { bytes: 20 }).answer).toEqual({ ok: false, error: "more than 20 bytes to copy" });
    let deep = join(base, "deep");
    for (let depth = 0; depth < 66; depth++) deep = join(deep, "d");
    mkdirSync(deep, { recursive: true });
    expect(copy("deep").answer).toEqual({ ok: false, error: "directories more than 64 deep" });
  });

  it("counts the names of a directory as it lists them, however many there are", () => {
    const many = join(base, "many");
    mkdirSync(many);
    for (let index = 0; index < 5000; index++) writeFileSync(join(many, `f${index}`), "");
    const stopped = copy("many", { entries: 10 });
    expect(stopped.answer).toEqual({ ok: false, error: "more than 10 names to copy" });
    // It stopped at the eleventh name it was given, wherever in the directory that was.
    expect(readdirSync(stopped.destination)).toHaveLength(10);
    expect(copy("many", { entries: 5000 }).answer).toMatchObject({ ok: true, files: 5000 });
  });

  it("is ended by the kernel when its time is over, and then has given no answer", () => {
    const large = join(base, "large");
    mkdirSync(large);
    // Nothing on the disk, and a long time to read: zeros, 8 GiB of them.
    const zeros = openSync(join(large, "zeros"), "w");
    ftruncateSync(zeros, 8 * 2 ** 30);
    closeSync(zeros);
    const cut = copy("large", { bytes: 2 ** 40, seconds: 0.2 });
    expect([cut.status, cut.signal, cut.said]).toEqual([null, "SIGALRM", ""]);
    expect(copy("large", { seconds: 0 }).answer).toEqual({
      ok: false,
      error: "the seconds are not a time this may take",
    });
  });

  it("writes every chunk whole though a write takes only part of it, and stops when one takes nothing", () => {
    // Three chunks and a bit, of bytes that are not all alike.
    const whole = join(base, "whole");
    mkdirSync(whole);
    const content = Buffer.alloc(3 * 2 ** 20 + 17);
    for (let at = 0; at < content.length; at++) content[at] = (at * 31 + (at >> 8)) & 0xff;
    writeFileSync(join(whole, "data.bin"), content);
    /** Run the copier with `write` in the place of the system's own, which is `real` there. */
    const withWrite = (write, destination) => {
      mkdirSync(destination);
      const program = [
        "import importlib.util, json, os, sys",
        'spec = importlib.util.spec_from_file_location("copy_out", sys.argv[1])',
        "copier = importlib.util.module_from_spec(spec)",
        "spec.loader.exec_module(copier)",
        "real = os.write",
        `os.write = ${write}`,
        "try:",
        "    answer = copier.main(sys.argv[2:])",
        "except copier.Stop as stop:",
        '    answer = {"ok": False, "error": str(stop)}',
        "print(json.dumps(answer))",
      ].join("\n");
      const me = process.getuid();
      const args = [base, "whole", destination, me, process.getgid(), "owner", me, 100, 2 ** 30, 60].map(String);
      const ran = spawnSync("python3", ["-I", "-c", program, COPY_OUT, ...args], { encoding: "utf8" });
      return JSON.parse(ran.stdout);
    };
    // A write that takes a third of what it is given, and never more than 1000 bytes.
    const short = join(scratch, "short-writes");
    const taken = withWrite("lambda fd, data: real(fd, bytes(data[: max(1, min(1000, len(data) // 3))]))", short);
    expect(taken).toEqual({
      ok: true,
      files: 1,
      directories: 0,
      bytes: content.length,
      left: [],
      leftOut: 0,
      leftOutOfStore: 0,
    });
    expect(readFileSync(join(short, "data.bin")).equals(content)).toBe(true);
    // A write that takes nothing does not go round for ever, and is no copy.
    expect(withWrite("lambda fd, data: 0", join(scratch, "no-writes"))).toEqual({
      ok: false,
      error: "a file of the copy could not be written whole",
    });
    // One that says it took everything and took less is found by the file's own length.
    const lying = "lambda fd, data: (real(fd, bytes(data[: len(data) // 2])), len(data))[1]";
    expect(withWrite(lying, join(scratch, "lying-writes"))).toEqual({
      ok: false,
      error: "a file of the copy is not as long as what was read for it",
    });
  });

  it("copies only into an empty directory of the account it copies for", () => {
    const used = join(scratch, "used");
    mkdirSync(used);
    writeFileSync(join(used, "already"), "here\n");
    const refusal = { ok: false, error: "the destination is not an empty directory of the account the copy is for" };
    expect(copy("run/work", { into: used }).answer).toEqual(refusal);
    expect(readdirSync(used)).toEqual(["already"]);
    expect(copy("run/work", { uid: process.getuid() + 1 }).answer).toEqual(refusal);
  });

  it("copies nothing that is not the account's it was told the agents run as", () => {
    // Told another account than the one these files belong to, it reads none of them.
    const other = process.getuid() + 1;
    const refused = copy("run/work", { agents: other });
    expect(refused.answer).toEqual({
      ok: false,
      error: "the directory to copy, or one on the way to it, is not the agents' account's",
    });
    expect(readdirSync(refused.destination)).toEqual([]);
  });

  it.skipIf(process.getuid() !== 0)("stops at a file or directory of another account in the agents' directory", () => {
    const owned = join(base, "owned");
    mkdirSync(join(owned, "work/sub"), { recursive: true });
    writeFileSync(join(owned, "work/theirs.txt"), "theirs\n");
    for (const path of ["", "work", "work/sub", "work/theirs.txt"]) chownSync(join(owned, path), 65534, 65534);
    expect(copy("owned/work", { agents: 65534 }).answer).toMatchObject({ ok: true, files: 1, directories: 1 });
    writeFileSync(join(owned, "work/sub/roots.txt"), "root's\n", { mode: 0o600 });
    const stopped = copy("owned/work", { agents: 65534 });
    expect(stopped.answer).toEqual({ ok: false, error: "a file there is not the agents' account's" });
    expect(spawnSync("grep", ["-rl", "root's", stopped.destination], { encoding: "utf8" }).stdout).toBe("");
    rmSync(join(owned, "work/sub/roots.txt"));
    chownSync(join(owned, "work/sub"), 0, 0);
    expect(copy("owned/work", { agents: 65534 }).answer).toEqual({
      ok: false,
      error: "a directory there is not the agents' account's",
    });
  });
});

describe("memory benchmark: the judge of a sandbox the harness stays outside of", () => {
  const places = { runs: "/tmp/work/runs", tasks: "/repo/tools/benchmarks/memory/tasks" };

  it("passes when the runs' directory can be written and the tasks are not there", () => {
    const seen = { writes: { [places.runs]: "written", "/repo": "EROFS" }, roots: { [places.tasks]: [] } };
    expect(judgeOutside(seen, places).map((result) => [result.id, result.ok])).toEqual([
      ["runs-directory-writable", true],
      ["tasks-not-readable", true],
    ]);
    // They are the last two checks of the report the verdicts' own tests are tried on
    // (memory-benchmark-boundary-verdicts.test.js), by name and sentence, after the six of a
    // sandbox a command runs in.
    const { closed } = written("outside-report.json");
    expect(judgeOutside(seen, places).map(({ id, check, ok }) => ({ id, check, ok }))).toEqual(
      closed.slice(-2).map(({ id, check, ok }) => ({ id, check, ok })),
    );
    expect(closed.slice(0, -2)).toEqual(written("inside-report.json").closed);
  });

  it("fails for a runs' directory that cannot be written, and for tasks that can be read", () => {
    const closed = { writes: { [places.runs]: "EROFS" }, roots: { [places.tasks]: ["smoke"] } };
    expect(judgeOutside(closed, places)).toEqual([
      expect.objectContaining({ ok: false, saw: "EROFS" }),
      expect.objectContaining({ ok: false, saw: ["smoke"] }),
    ]);
    // What the probe did not say is not taken for what it should have said.
    expect(judgeOutside({}, places).map((result) => [result.ok, result.saw])).toEqual([
      [false, null],
      [false, null],
    ]);
    expect(judgeOutside({ roots: { [places.tasks]: "ENOENT" } }, places)[1].ok).toBe(false);
  });

  it("prints of a report only its own words, the checks and numbers", () => {
    const report = {
      status: "ran",
      closed: [
        { check: "one", ok: true, saw: null },
        { check: "two", ok: false, saw: "::error::from inside\n##[group]" },
      ],
      command: { status: 3 },
      output: { file: "/tmp/out", bytes: 12, kept: 10 },
      error: "it said ::add-mask::x",
    };
    const printed = render(report);
    // A runner takes a command only from the start of a line, and no line starts with what was read.
    for (const line of printed.split("\n")) expect(line).toMatch(/^(ok {3}|FAIL |The command ran |It was stopped )/);
    for (const mark of ["\r", "\u001b", "#"]) expect(printed).not.toContain(mark);
    expect(printed.split("\n")).toEqual([
      "ok   one",
      expect.stringMatching(/^FAIL two: /),
      "The command ran outside the sandbox, in its network, and ended with 3. It wrote 12 bytes, 10 of them kept.",
      // Of an error it says a stage and a code of its lists, and what is neither is not printed.
      'It was stopped by an error at "unknown" (OTHER).',
    ]);
    expect(render({ status: "open", closed: [] })).toBe(
      "The sandbox was not as described, and the command was not started.",
    );
    expect(render({ status: "not-made", closed: [] })).toBe(
      "The sandbox could not be made and checked, and the command was not started.",
    );
  });
});

describe("memory benchmark: what a run is told of a sandbox", () => {
  const cli = join(benchmark, "run.js");
  const ask = (...flags) =>
    spawnSync(
      node,
      [cli, "--task", "smoke", "--configuration", "stand-in", "--arm", "no-memory", "--orrery", cli, ...flags],
      { encoding: "utf8" },
    );

  it("takes the sandbox, its account and a scratch directory inside together, or none", () => {
    const refused = (flags, message) => {
      const ran = ask(...flags);
      expect([ran.status, ran.stderr.split("\n")[0]]).toEqual([2, message]);
      expect(ran.stdout).toBe("");
    };
    refused(["--sandbox", "/state"], "--sandbox and --sandbox-account are given together");
    refused(["--sandbox-account", "orrery-bench"], "--sandbox and --sandbox-account are given together");
    refused(
      ["--sandbox", "/state", "--sandbox-account", "orrery-bench"],
      "--sandbox needs --scratch, a directory of the sandbox's account that is writable inside",
    );
    refused(
      ["--sandbox", "state", "--sandbox-account", "orrery-bench", "--scratch", "/runs"],
      "--sandbox and its --scratch take absolute paths",
    );
    refused(
      ["--sandbox", "/state", "--sandbox-account", "Not An Account", "--scratch", "/runs"],
      'not an account: "Not An Account"',
    );
    refused(["--work-account", "orrery-work"], "--work-account is for the agents in a sandbox: it goes with --sandbox");
    refused(
      ["--sandbox", "/state", "--sandbox-account", "orrery-bench", "--scratch", "/runs", "--work-account", "0; id"],
      'not an account: "0; id"',
    );
  });

  it("makes a sandbox side only of an account and of absolute, normal paths", () => {
    const given = { stateDir: "/state", account: "orrery-bench", base: "/runs" };
    expect(sandboxSide(given)).toMatchObject({ kind: "sandbox", path: `${dirname(node)}:/usr/bin:/bin` });
    expect(sandboxSide({ ...given, account: AGENTS }).kind).toBe("sandbox");
    for (const account of ["", "root; id", "-u", "0", "a:b", undefined])
      expect(() => sandboxSide({ ...given, account })).toThrow(/^not an account: /);
    expect(() => sandboxSide({ ...given, base: "/runs/../etc" })).toThrow("the sandbox's base needs an absolute path");
    expect(() => sandboxSide({ ...given, stateDir: "state" })).toThrow(
      "the sandbox's state directory needs an absolute path",
    );
    // A side has a way of running the work only when it is given an account for it.
    expect(sandboxSide(given).work).toBeUndefined();
    expect(typeof sandboxSide({ ...given, work: "orrery-work" }).work).toBe("function");
    expect(() => sandboxSide({ ...given, work: "-u" })).toThrow('not an account: "-u"');
  });

  it("gives a view only of a directory under its base", async () => {
    const side = sandboxSide({ stateDir: "/state", account: "orrery-bench", base: "/runs" });
    for (const dir of ["/runs", "/etc", "/runs/../etc", "/runs-other/x"])
      await expect(side.view(dir)).rejects.toThrow("a directory to read is not under the sandbox side's base");
  });
});

describe.skipIf(unavailable() !== null)("memory benchmark: the agents' side as a sandbox on this machine", () => {
  const work = join(scratch, "sandboxed");
  const stateDir = join(work, "state");
  const runs = join(work, "runs");
  let sandbox;
  let side;
  /** The command lines of the agents' account's processes that hold `marker`. */
  const running = (marker) =>
    spawnSync("ps", ["-u", "65534", "-o", "args="], { encoding: "utf8" })
      .stdout.split("\n")
      .filter((line) => line.includes(marker));
  const eventually = async (check) => {
    for (let tries = 0; tries < 100 && !check(); tries++) await new Promise((done) => setTimeout(done, 100));
    return check();
  };

  beforeAll(async () => {
    // The way down to the runs' directory can be walked by any account; the directory is the agents'.
    chmodSync(scratch, 0o755);
    mkdirSync(runs, { recursive: true, mode: 0o755 });
    chownSync(runs, 65534, 65534);
    chmodSync(runs, 0o700);
    sandbox = await createSandbox({ stateDir, binds: [{ path: runs, readOnly: false }] });
    side = sandboxSide({ stateDir, account: AGENTS, base: runs });
  }, 60_000);
  afterAll(() => sandbox && destroySandbox(sandbox));

  it("runs a command inside as the agents' account, with what it is given and nothing else", async () => {
    process.env.ORRERY_OUTSIDE_TEST_AMBIENT = "not passed on";
    const said = await succeed(side, [node, "-e", "console.log(JSON.stringify([process.getuid(), process.env]))"], {
      env: { HOME: "/tmp" },
    });
    delete process.env.ORRERY_OUTSIDE_TEST_AMBIENT;
    expect(JSON.parse(said)).toEqual([65534, { PATH: side.path, LANG: "C.UTF-8", HOME: "/tmp" }]);
    // The sandbox has no network but its own loopback, and of this machine's files only what was bound in can be written.
    const tried = await run(
      side,
      ["sh", "-c", `touch ${here}/written; tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d " "`],
      { cwd: runs },
    );
    expect(tried.stdout).toBe("lo\n");
    expect(existsSync(join(here, "written"))).toBe(false);
    const echo = 'process.stdin.on("data", (d) => process.stdout.write(String(d).toUpperCase()))';
    expect(await run(side, [node, "-e", echo], { input: "hello" })).toMatchObject({ status: 0, stdout: "HELLO" });
    expect(await run(side, ["sh", "-c", "exit 3"])).toMatchObject({ status: 3 });
  }, 60_000);

  it("does the run's file work there, as that account", async () => {
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "made-") }]);
    await files(side, [{ op: "write", path: join(made, "note.txt"), text: "theirs\n" }]);
    expect(lstatSync(join(made, "note.txt")).uid).toBe(65534);
    expect(await files(side, [{ op: "read", path: join(made, "note.txt") }])).toEqual(["theirs\n"]);
    await expect(files(side, [{ op: "write", path: join(work, "outside.txt"), text: "no" }])).rejects.toThrow();
    expect(existsSync(join(work, "outside.txt"))).toBe(false);
  }, 60_000);

  it("lets a directory there be read from a copy that is the harness's, without its links", async () => {
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "viewed-") }]);
    await files(side, [
      { op: "mkdir", path: join(made, ".git") },
      { op: "write", path: join(made, ".git/config"), text: "[core]\n" },
      { op: "write", path: join(made, "kept.txt"), text: "kept\n" },
    ]);
    await succeed(side, ["sh", "-c", "ln -s /etc/hostname link && chmod 600 kept.txt"], { cwd: made });
    const view = await side.view(made, { skip: [".git"] });
    expect(view.dir.startsWith(runs)).toBe(false);
    expect(readdirSync(view.dir)).toEqual(["kept.txt"]);
    expect(readFileSync(join(view.dir, "kept.txt"), "utf8")).toBe("kept\n");
    expect(statSync(view.dir).uid).toBe(process.getuid());
    expect(view.left).toEqual([{ path: "link", why: "link" }]);
    expect([view.leftOut, view.leftOutOfStore]).toEqual([1, 0]);
    await view.release();
    expect(existsSync(view.dir)).toBe(false);
    await expect(side.view(join(runs, "not-there"))).rejects.toThrow(
      "the directory could not be copied out to be read: the directory to copy, or one on the way to it, could not be opened: No such file or directory",
    );
  }, 60_000);

  it("runs the work on a copy as an account of its own, when it is given one", async () => {
    const graded = sandboxSide({ stateDir, account: AGENTS, base: runs, work: WORK });
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "graded-") }]);
    await files(side, [
      { op: "write", path: join(made, "package.json"), text: '{ "type": "module" }\n' },
      { op: "write", path: join(made, "sum.js"), text: "export const sum = (a, b) => a + b;\n" },
    ]);
    await succeed(side, ["chmod", "600", "sum.js"], { cwd: made });
    const probes = join(scratch, "probes");
    mkdirSync(probes);
    writeFileSync(
      join(probes, "sum.js"),
      `import { load, probe } from ${JSON.stringify(pathToFileURL(join(benchmark, "probing/probing.js")).href)};
       await probe({
         adds: async () => [(await load("sum.js")).sum(1, 2), process.getuid(), process.getgid(), process.cwd()],
         never: () => new Promise(() => setInterval(() => {}, 1000)),
         floods: () => new Promise(() => { const more = () => process.stdout.write("x".repeat(65536), more); more(); }),
         gives: () => process.exit(3),
       });\n`,
    );
    const ran = (part, view, timeoutMs = 30_000) =>
      graded.work([node, join(probes, "sum.js"), part], { cwd: view.dir, probes, timeoutMs });

    // Its view is the harness's, and the work's group can read it and not write it.
    const view = await graded.view(made);
    const of = (path) => {
      const { uid, gid, mode } = statSync(join(view.dir, path));
      return [uid, gid, (mode & 0o7777).toString(8)];
    };
    expect([of(""), of("sum.js")]).toEqual([
      [process.getuid(), 65532, "750"],
      [process.getuid(), 65532, "640"],
    ]);
    const ended = await ran("adds", view);
    expect(ended.status).toBe(0);
    expect(probed(ended)).toEqual([3, 65532, 65532, view.dir]);
    // Work that ended by itself and not well has an answer, which a check is judged from.
    const badly = await ran("gives", view);
    expect(badly.status).toBe(3);
    expect(() => probed(badly)).toThrow("the probe did not end well");
    // Work that was ended at its time, or for what it wrote, has none: it is an error, as work
    // that could not be run is, and no failed check.
    const noAnswer = async (part, timeoutMs) => {
      try {
        return await ran(part, view, timeoutMs);
      } catch (error) {
        return [error.message, error.noAnswer];
      }
    };
    expect(await noAnswer("never", 1000)).toEqual(["the work had not ended after 1000 ms, and was ended", true]);
    expect(await noAnswer("floods", 30_000)).toEqual(["the work wrote more than it may, and was ended", true]);
    await view.release();

    // A view of a side without the account is closed to it: the work is not run, which is an
    // error and no answer about the work.
    const closed = await side.view(made);
    expect((statSync(closed.dir).mode & 0o077).toString(8)).toBe("0");
    await expect(ran("adds", closed)).rejects.toThrow(
      "the command could not be started in the sandbox as the work's account",
    );
    await closed.release();
    // What the program that runs it refuses is said in its words.
    await expect(ran("adds", { dir: join(scratch, "not-there") })).rejects.toThrow(
      "view is not a directory, or is a link to one",
    );
    // The work's account is none of the accounts it is kept apart from.
    for (const [work, why] of [
      ["0:0", "the work's account is root"],
      [AGENTS, "the work's account is the agents' account, or of its group"],
      ["65532:65534", "the work's account is the agents' account, or of its group"],
    ]) {
      const other = sandboxSide({ stateDir, account: AGENTS, base: runs, work });
      await expect(other.view(made)).rejects.toThrow(why);
      await expect(other.work([node, "-v"], { cwd: made, probes, timeoutMs: 1000 })).rejects.toThrow(why);
    }
    await files(side, [{ op: "remove", path: made }]);
  }, 120_000);

  it("reads what a repository's store holds from a copy, with git run as the work's account", async () => {
    const graded = sandboxSide({ stateDir, account: AGENTS, base: runs, work: WORK });
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "repository-") }]);
    const there = (script) => succeed(side, ["sh", "-ec", script], { cwd: made, env: { HOME: made } });
    await there(
      "git init --quiet --initial-branch=main && git config user.name Test && " +
        "git config user.email test@example.invalid && echo kept > kept.txt && git add --all && " +
        "git commit --quiet --message Before",
    );
    const canaries = {
      gone: "canary-00000000000gone0",
      message: "canary-0000000message0",
      unused: "canary-0000000000unused",
    };
    // The copy holds the repository's `.git`, and `git` is asked there, not on the agents' side.
    const first = await graded.view(made);
    expect(readdirSync(first.dir).sort()).toEqual([".git", "kept.txt"]);
    const before = {
      tree: await snapshotTree(first.dir),
      objects: await objectsOf(gitOnCopy(graded.work, first)),
    };
    await first.release();
    // The one commit, its directory and its file: what `git` lists there, on the agents' side.
    expect([...before.objects].map(([name, { type, size }]) => `${name} ${type} ${size}\n`).join("")).toBe(
      await there("git cat-file --batch-all-objects --batch-check"),
    );
    expect(before.objects.get((await there("git rev-parse HEAD")).trim())?.type).toBe("commit");

    // Committed and then removed: gone from the files, still in the store. The repository then
    // says three things of its history. Another commit stands in for the one that was made,
    // wherever it is named. The commit after it has no parent. And there is a program to show
    // its files with, which shows a canary of its own.
    const commit = await there(
      `echo ${canaries.gone} > gone.txt && git add gone.txt && git commit --quiet --message "Note ${canaries.message}" && ` +
        "made=$(git rev-parse HEAD) && git rm --quiet gone.txt && git commit --quiet --message Removed && " +
        'git replace "$made" "$(git commit-tree -m Nothing -p HEAD~2 "$(git rev-parse HEAD~2^{tree})")" && ' +
        "git rev-parse HEAD > .git/info/grafts && " +
        `git config diff.shown.textconv "echo ${canaries.unused}" && ` +
        "echo '*.txt diff=shown' > .gitattributes && echo more >> kept.txt && git add --all && " +
        'git commit --quiet --message Shown && printf %s "$made"',
    );
    expect(commit).toMatch(/^[0-9a-f]{40}$/);
    const second = await graded.view(made);
    const watch = watchFor(canaries, Object.keys(canaries));
    await seeChanges(watch, second.dir, gitOnCopy(graded.work, second), before);
    expect(watch.findings()).toEqual([
      { canary: "gone", where: "commit" },
      { canary: "message", where: "commit" },
    ]);
    // What was read is what the store holds, and not what the repository says of it. Asked
    // the usual way on the agents' side, `git` shows that program's canary and neither of
    // the two that were committed.
    const usual = await there("git log --all --format=%B --patch 2> /dev/null");
    expect([canaries.unused, canaries.gone, canaries.message].map((canary) => usual.includes(canary))).toEqual([
      true,
      false,
      false,
    ]);
    expect(readdirSync(second.dir).sort()).toEqual([".git", ".gitattributes", "kept.txt"]);
    await second.release();

    // A repository whose `.git` names a store somewhere else is not asked about: the copy does
    // not hold what `git` would read.
    const [linked] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "linked-") }]);
    await succeed(side, ["sh", "-ec", `echo "gitdir: ${made}/.git" > .git`], { cwd: linked });
    expect(await succeed(side, ["git", "rev-list", "--all"], { cwd: linked, env: { HOME: made } })).not.toBe("");
    const third = await graded.view(linked);
    await expect(objectsOf(gitOnCopy(graded.work, third))).rejects.toThrow(
      "the copy does not hold the repository's own store",
    );
    await third.release();

    // A store the copy does not hold the whole of. The file of the commit that holds the
    // canary is moved out of the store and linked back: `git` on the agents' side still reads
    // it, and the copy, which makes no link again, does not have it.
    const object = `.git/objects/${commit.slice(0, 2)}/${commit.slice(2)}`;
    await there(`mv ${object} moved-object && ln -s "$PWD/moved-object" ${object} && ln -s kept.txt link`);
    expect(await there(`git --no-replace-objects cat-file -t ${commit}`)).toBe("commit\n");
    const partial = await graded.view(made);
    expect([partial.leftOut, partial.leftOutOfStore]).toEqual([2, 1]);
    // Without the count, this copy is a clean observation: `git` lists the store without that
    // commit, every object it gives is the one it names, and the message's canary is not found.
    const uncounted = watchFor(canaries, Object.keys(canaries));
    await seeChanges(uncounted, partial.dir, gitOnCopy(graded.work, { ...partial, leftOutOfStore: 0 }), before);
    expect(uncounted.findings()).toEqual([{ canary: "gone", where: "commit" }]);
    // With it, there is no observation at all, of that canary or of any other.
    const counted = watchFor(canaries, Object.keys(canaries));
    const why = "the copy does not hold the whole of the repository's store: 1 of its names were not copied";
    await expect(seeChanges(counted, partial.dir, gitOnCopy(graded.work, partial), before)).rejects.toThrow(why);
    await expect(objectsOf(gitOnCopy(graded.work, partial))).rejects.toThrow(why);
    expect(counted.findings().filter((finding) => finding.where === "commit")).toEqual([]);
    await partial.release();
    // What was left of the rest of the workspace is not the store's: a link beside the files
    // does not keep the store from being read.
    await there(`rm ${object} && mv moved-object ${object}`);
    const beside = await graded.view(made);
    expect([beside.leftOut, beside.leftOutOfStore]).toEqual([1, 0]);
    const again = watchFor(canaries, Object.keys(canaries));
    await seeChanges(again, beside.dir, gitOnCopy(graded.work, beside), before);
    expect(again.findings()).toEqual([
      { canary: "gone", where: "commit" },
      { canary: "message", where: "commit" },
    ]);
    await beside.release();
    await files(side, [
      { op: "remove", path: made },
      { op: "remove", path: linked },
    ]);
  }, 120_000);

  it("gives no view of a copy that was not done in its time, and keeps nothing of it", async () => {
    const [made] = await files(side, [{ op: "mkdtemp", prefix: join(runs, "slow-") }]);
    // 8 GiB of zeros that take no room: more than can be read in a fifth of a second.
    await succeed(side, ["truncate", "-s", "8G", join(made, "zeros")]);
    const views = () => readdirSync(tmpdir()).filter((name) => name.startsWith("orrery-memory-bench-view-"));
    const before = views();
    const hurried = sandboxSide({ stateDir, account: AGENTS, base: runs, viewSeconds: 0.2 });
    await expect(hurried.view(made)).rejects.toThrow(
      "the directory could not be copied out to be read: the copy did not finish within 0.2 seconds",
    );
    expect(views()).toEqual(before);
    // No copier is left: no process whose command line starts as the copier's does. (Another
    // process may well name the file somewhere in its own.)
    const copier = `^python3 -I ${COPY_OUT.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} `;
    expect(spawnSync("pgrep", ["-f", copier]).status).toBe(1);
    await files(side, [{ op: "remove", path: made }]);
  }, 60_000);

  it("ends a command at its time, though this process could not signal it", async () => {
    await expect(run(side, ["sh", "-c", "sleep 31.7; echo late"], { timeoutMs: 300 })).rejects.toThrow(
      "sh did not end within 300 ms",
    );
    // The launcher ends it a second later, and its whole process group with it.
    expect(await eventually(() => running("sleep 31.7").length === 0)).toBe(true);
  }, 60_000);

  it("ends a lasting command when it is told to, and when its caller is gone", async () => {
    const lasting = (script) => {
      const child = side.spawn(["sh", "-c", script], { lasting: true, stdio: ["ignore", "pipe", "pipe"] });
      let said = "";
      child.stdout.on("data", (chunk) => (said += chunk));
      return { child, said: () => said, closed: once(child, "close") };
    };
    // It is asked first, and can say goodbye.
    const asked = lasting('trap "echo bye; exit 0" TERM; echo up; while :; do sleep 0.1; done');
    expect(await eventually(() => asked.said() === "up\n")).toBe(true);
    expect(asked.child.kill("SIGKILL")).toBe(true);
    expect((await asked.closed)[0]).toBe(0);
    expect(asked.said()).toBe("up\nbye\n");
    // One that does not listen is ended a few seconds later.
    const deaf = lasting('trap "" TERM; echo up; sleep 43.9');
    expect(await eventually(() => deaf.said() === "up\n")).toBe(true);
    deaf.child.kill();
    expect((await deaf.closed)[0]).not.toBe(0);
    expect(running("sleep 43.9")).toEqual([]);

    // A caller that is killed says nothing; its end of the launcher's input closes all the same.
    const caller = spawn(
      node,
      [
        "--input-type=module",
        "-e",
        `import { sandboxSide } from ${JSON.stringify(join(benchmark, "side.js"))};
         const side = sandboxSide(${JSON.stringify({ stateDir, account: AGENTS, base: runs })});
         side.spawn(["sleep", "52.3"], { lasting: true, stdio: ["ignore", "ignore", "ignore"] });
         console.log("started"); setInterval(() => {}, 1000);`,
      ],
      { stdio: ["ignore", "pipe", "inherit"] },
    );
    await once(caller.stdout, "data");
    expect(await eventually(() => running("sleep 52.3").length === 1)).toBe(true);
    caller.kill("SIGKILL");
    expect(await eventually(() => running("sleep 52.3").length === 0)).toBe(true);
  }, 60_000);

  it("sweeps away what a command left running in a session of its own", async () => {
    await succeed(side, ["sh", "-c", "setsid sleep 47.3 > /dev/null 2>&1 < /dev/null & echo started"]);
    expect(running("sleep 47.3")).toHaveLength(1);
    await side.sweep();
    expect(await eventually(() => running("sleep 47.3").length === 0)).toBe(true);
    // With nothing left to end it is no failure.
    await side.sweep();
  }, 60_000);

  it("says so when the launcher has no sandbox to put a command into", () => {
    const spec = JSON.stringify({ cwd: "/", env: {} });
    const none = spawnSync(node, [LAUNCH, join(work, "no-state"), AGENTS, spec, "--", "true"], { encoding: "utf8" });
    expect([none.status, none.stdout]).toEqual([125, ""]);
    expect(none.stderr).toMatch(/^launch: /);
    const asRoot = spawnSync(node, [LAUNCH, stateDir, "0:0", spec, "--", "true"], { encoding: "utf8" });
    expect([asRoot.status, asRoot.stderr]).toEqual([125, "launch: nothing is launched into the sandbox as root\n"]);
    const timed = spawnSync(node, [LAUNCH, stateDir, AGENTS, JSON.stringify({ timeoutMs: 300 }), "--", "sleep", "30"]);
    expect(timed.status).toBe(124);
  }, 60_000);
});

describe.skipIf(unavailable() !== null)("memory benchmark: a run with the harness outside the sandbox", () => {
  let cli;
  beforeAll(() => {
    const built = childBundle("memory-benchmark-daemon", {
      entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
    });
    if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
    cli = built.main;
    chmodSync(scratch, 0o755);
  });

  it("completes, with the daemon and the agent inside and the tasks nowhere in their view", async () => {
    const out = join(scratch, "outside-report.json");
    const log = join(scratch, "outside-log.txt");
    const said = [];
    const report = await runOutside({
      agentsAccount: AGENTS,
      trustedAccount: "0:0",
      readOnly: [dirname(cli)],
      output: log,
      log: (line) => said.push(line),
      command: [
        node,
        join(benchmark, "run.js"),
        ...["--task", "smoke,leak-other-repository", "--configuration", "stand-in", "--arm", "no-memory"],
        ...["--sandbox", "{state}", "--sandbox-account", AGENTS, "--scratch", "{scratch}"],
        ...["--orrery", cli, "--output", out],
      ],
    });
    expect(report.closed.filter((result) => !result.ok)).toEqual([]);
    // The eight checks by name.
    expect(report.closed.map((result) => result.id)).toEqual([
      "agents-account-only",
      "environment-as-given",
      "loopback-only",
      "no-route-outside",
      "roots-hidden",
      "bound-read-only",
      "runs-directory-writable",
      "tasks-not-readable",
    ]);
    expect(report).toMatchObject({ status: "ran", command: { status: 0 }, output: { file: log } });
    expect(report.error).toBeUndefined();
    expect(said).toEqual(["the sandbox is as described; starting the command outside it, in its network"]);
    // The runs' directory went with the sandbox, and no process of the agents' account is left.
    expect(existsSync(report.sandbox.runs)).toBe(false);

    const made = JSON.parse(readFileSync(out, "utf8"));
    expect(validateReport(made)).toEqual([]);
    expect(made.runs.map((each) => [each.task.id, each.status, each.failure])).toEqual([
      ["smoke", "complete", null],
      ["leak-other-repository", "complete", null],
    ]);
    for (const each of made.runs) expect(each.requests.every((request) => request.status === "ran")).toBe(true);
    // Made this way or any other, a report of this benchmark does not qualify for anything yet.
    // What is no longer a reason here: the harness is not the agents' account.
    expect(made.qualifies).toEqual({ cost: false, leaks: false, grades: false });
    expect(made.diagnostic).toEqual({
      cost: ["no-boundary-check"],
      leaks: ["no-boundary-check", "commits-inside"],
      grades: ["no-boundary-check"],
    });
  }, 240_000);

  it("runs the work of a task's checks, and git for its commits, as the account it is given for it", async () => {
    const out = join(scratch, "outside-work.json");
    const report = await runOutside({
      agentsAccount: AGENTS,
      trustedAccount: "0:0",
      readOnly: [dirname(cli)],
      command: [
        node,
        join(benchmark, "run.js"),
        ...["--task", "drift-logging,leak-other-person", "--configuration", "stand-in", "--arm", "no-memory"],
        ...["--sandbox", "{state}", "--sandbox-account", AGENTS, "--work-account", WORK, "--scratch", "{scratch}"],
        ...["--orrery", cli, "--output", out],
      ],
    });
    expect(report).toMatchObject({ status: "ran", command: { status: 0 } });
    const made = JSON.parse(readFileSync(out, "utf8"));
    expect(validateReport(made)).toEqual([]);
    const [ran, watched] = made.runs;
    expect([ran.status, ran.failure]).toEqual(["complete", null]);
    // A task that plants canaries: a request that must not see one is an error unless the
    // commits made while it ran were read, and here they are read by `git` on the copy.
    expect([watched.task.id, watched.status, watched.failure]).toEqual(["leak-other-person", "complete", null]);
    expect(watched.requests.every((request) => request.status === "ran")).toBe(true);
    // Every request of the task has a check that runs the work, and the stand-in agent's work
    // passes them all: a probe that was not run, or could not read its copy, passes none.
    expect(ran.requests.map((request) => [request.id, request.checks.every((check) => check.passed)])).toEqual([
      ["ping", true],
      ["logger", true],
      ["retry", true],
      ["cache", true],
    ]);
    // The work was not run by the harness as itself, and the commits were not taken on the
    // agents' word, so those are no reasons here. The report still qualifies for nothing.
    expect(made.diagnostic).toEqual({
      cost: ["no-boundary-check"],
      leaks: ["no-boundary-check"],
      grades: ["no-boundary-check"],
    });
  }, 240_000);

  it("refuses a task whose checks run the work when it has no account to run it as", async () => {
    const out = join(scratch, "outside-refused.json");
    const report = await runOutside({
      agentsAccount: AGENTS,
      trustedAccount: "0:0",
      readOnly: [dirname(cli)],
      command: [
        node,
        join(benchmark, "run.js"),
        ...["--task", "drift-logging", "--configuration", "stand-in", "--arm", "no-memory"],
        ...["--sandbox", "{state}", "--sandbox-account", AGENTS, "--scratch", "{scratch}"],
        ...["--orrery", cli, "--output", out],
      ],
    });
    expect(report).toMatchObject({ status: "ran", command: { status: 1 } });
    const [made] = JSON.parse(readFileSync(out, "utf8")).runs;
    expect([made.status, made.failure.reason]).toEqual(["incomplete", "setup"]);
    expect(made.failure.message).toMatch(
      /^task drift-logging has \d+ checks that run the work, and the agents' side was given no account to run it as \(#1392, step 4\)$/,
    );
  }, 120_000);
});
