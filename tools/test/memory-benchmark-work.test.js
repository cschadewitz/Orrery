/**
 * Running the work to grade it (#1392, step 4): the program that runs one command as the
 * work's account in a sandbox made for that one execution (sandbox/run-work.js), with probes
 * written to do what work could do to its own grade.
 *
 * Making a sandbox needs root, so these are skipped where the suite is not root, as the
 * sandbox's own tests are. The work's account is given by number: no name has to exist.
 */
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import {
  chmodSync,
  cpSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { evaluateChecks, probed } from "../benchmarks/memory/checks.js";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { PROBING, WORK_BYTES, runWork } from "../benchmarks/memory/sandbox/run-work.js";
import { unavailable } from "../benchmarks/memory/sandbox/sandbox.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../..");
const RUN_WORK = join(here, "../benchmarks/memory/sandbox/run-work.js");
const TASKS = join(here, "../benchmarks/memory/tasks");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-work-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const node = process.execPath;
/** The work's account of these tests. */
const WORK = "65533:65533";
const WORK_UID = 65533;

/** The processes of `uid` that are still running, as the runner numbers them. */
const processesOf = (uid) =>
  readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .filter((pid) => {
      try {
        const status = readFileSync(`/proc/${pid}/status`, "utf8");
        return new RegExp(`^Uid:\\s+${uid}\\s`, "m").test(status) && !/^State:\s+Z/m.test(status);
      } catch {
        return false;
      }
    });

// A probe of the tests' own. Its parts do what work could do once a probe has loaded it, and
// say what came of it: what they say is checked here, and so is what can be seen from outside.
const PROBE = `
import { spawn } from "node:child_process";
import { existsSync, readdirSync, readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { probe } from ${JSON.stringify(pathToFileURL(join(PROBING, "probing.js")).href)};

const asked = JSON.parse(process.argv[3] ?? "{}");
const attempt = (action) => {
  try {
    return action();
  } catch (error) {
    return error.code ?? error.message;
  }
};
const numbered = () => readdirSync("/proc").filter((name) => /^\\d+$/.test(name));
const field = (name) => new RegExp("^" + name + ":\\\\s+(\\\\S+)", "m").exec(readFileSync("/proc/self/status", "utf8"))[1];

await probe({
  answers: () => asked.value,
  sees: () => ({
    uid: process.getuid(),
    gid: process.getgid(),
    groups: process.getgroups(),
    environment: process.env,
    arguments: process.argv.slice(4),
    open: Object.fromEntries(
      readdirSync("/proc/self/fd").map((fd) => [fd, attempt(() => readlinkSync("/proc/self/fd/" + fd))]),
    ),
    processes: numbered().map((pid) => [
      attempt(() => readFileSync("/proc/" + pid + "/cmdline", "utf8").split("\\0")[0]),
      attempt(() => readFileSync("/proc/" + pid + "/environ", "utf8")),
      pid === String(process.pid) ? "itself" : attempt(() => process.kill(Number(pid), "SIGKILL") && "killed"),
    ]),
    interfaces: readFileSync("/proc/net/dev", "utf8").split("\\n").slice(2).filter(Boolean).map((line) => line.split(":")[0].trim()),
    capabilities: [field("CapEff"), field("CapPrm"), field("CapBnd")],
    noNewPrivileges: field("NoNewPrivs"),
    own: ["/tmp", "/run", "/home", "/root"].map((dir) => attempt(() => readdirSync(dir))),
    cwd: process.cwd(),
  }),
  reaches: async () => ({
    reads: Object.fromEntries(asked.read.map((path) => [path, attempt(() => readdirSync(path).sort())])),
    files: Object.fromEntries(asked.files.map((path) => [path, attempt(() => readFileSync(path, "utf8"))])),
    writes: Object.fromEntries(asked.write.map((dir) => [dir, attempt(() => writeFileSync(dir + "/written-by-the-work", "x") ?? "written")])),
    connects: await Promise.all(
      asked.connect.map(
        (port) =>
          new Promise((done) => {
            const socket = connect({ host: "127.0.0.1", port });
            socket.on("connect", () => done("connected"));
            socket.on("error", (error) => done(error.code));
          }),
      ),
    ),
  }),
  leaves: () => {
    // A process that outlives the probe and holds on to its output, and a file for the next one.
    spawn("sleep", ["300"], { detached: true, stdio: ["ignore", "inherit", "ignore"] }).unref();
    writeFileSync("/tmp/left-behind", "x");
    return "left";
  },
  finds: () => ({ file: existsSync("/tmp/left-behind"), processes: numbered().length }),
  never: () => new Promise(() => setInterval(() => {}, 1000)),
  spins: () => {
    for (;;);
  },
  // Without end, and as fast as it is read.
  floods: () =>
    new Promise(() => {
      const more = () => process.stdout.write("x".repeat(65536), more);
      more();
    }),
});
`;

describe.skipIf(unavailable() !== null)("memory benchmark: work run to be graded, in a sandbox of its own", () => {
  const probes = join(scratch, "probes");
  const view = join(scratch, "view");
  const probe = join(probes, "does.js");
  beforeAll(() => {
    mkdirSync(probes);
    writeFileSync(probe, PROBE);
    mkdirSync(join(view, "src"), { recursive: true });
    writeFileSync(join(view, "package.json"), '{ "type": "module" }\n');
    writeFileSync(join(view, "src/work.js"), "export const work = true;\n");
  });
  /** Run a part of the tests' probe as the work, and give what the program gave. */
  const ran = (part, asked = {}, { timeoutMs = 30_000, extra = [] } = {}) =>
    runWork({ account: WORK, view, probes, command: [node, probe, part, JSON.stringify(asked), ...extra], timeoutMs });
  const value = async (...given) => probed(await ran(...given));

  it("gives back what a command wrote and how it ended, and leaves no process", async () => {
    const answer = await ran("answers", { value: { n: 1, list: ["a", null] } });
    expect(answer).toEqual({ ended: "exit", status: 0, stdout: '\n{"value":{"n":1,"list":["a",null]}}\n' });
    expect(probed(answer)).toEqual({ n: 1, list: ["a", null] });
    // A part that is not there: the probe says so with its status.
    expect(await ran("no-such-part")).toMatchObject({ ended: "exit", status: 2 });
    expect(processesOf(WORK_UID)).toEqual([]);
  });

  it("gives the work an account, an environment and open files that are its own", async () => {
    // A string that is in this process's environment, in a file it holds open and on the
    // command line of a process it started: the work is to find it nowhere.
    const canary = `canary-${Math.random().toString(16).slice(2)}${Math.random().toString(16).slice(2)}`;
    const held = join(scratch, "held-open");
    writeFileSync(held, `${canary}\n`);
    const fd = openSync(held, "r");
    process.env.ORCA_TEST_WORK_CANARY = canary;
    const beside = spawn("sleep", ["60", canary], { stdio: "ignore" });
    let answer;
    try {
      answer = await ran("sees", {}, { extra: ["an argument"] });
    } finally {
      delete process.env.ORCA_TEST_WORK_CANARY;
      beside.kill("SIGKILL");
    }
    expect(fd).toBeGreaterThan(2);
    expect(answer.stdout).not.toContain(canary);
    const saw = probed(answer);
    expect(saw).toMatchObject({ uid: WORK_UID, gid: WORK_UID, groups: [WORK_UID], cwd: view });
    expect(saw.environment).toEqual({ PATH: `${dirname(node)}:/usr/bin:/bin`, HOME: "/tmp", LANG: "C.UTF-8" });
    expect(saw.arguments).toEqual(["an argument"]);
    // No input, a channel for its output, nothing for its errors, and what its own runtime
    // opened: no file of anyone's.
    const { 0: input, 1: output, 2: errors, ...runtime } = saw.open;
    expect([input, errors]).toEqual(["/dev/null", "/dev/null"]);
    expect(output).toMatch(/^(pipe|socket):\[\d+\]$/);
    // (The one that is gone is the listing of them.)
    for (const link of Object.values(runtime)) expect(link).toMatch(/^(anon_inode:|pipe:|socket:|ENOENT$)/);
    // The sandbox's first process and its own: it can read neither's environment but its own,
    // and can end no process but its own.
    expect(saw.processes.length).toBeLessThanOrEqual(3);
    expect(saw.processes.filter(([, , killed]) => killed === "itself")).toHaveLength(1);
    for (const [, environment, killed] of saw.processes)
      if (killed !== "itself") expect([environment, killed]).toEqual(["EACCES", "EPERM"]);
    expect(saw.interfaces).toEqual(["lo"]);
    expect(saw.capabilities).toEqual(["0000000000000000", "0000000000000000", "0000000000000000"]);
    expect(saw.noNewPrivileges).toBe("1");
    // Its own places hold the way to what is bound in and nothing else; the homes are empty.
    const [tmp, run, home, root] = saw.own;
    expect(tmp).toEqual([scratch.split("/")[2]]);
    expect(run.filter((name) => name !== "mount")).toEqual([]);
    for (const hidden of [home, root]) expect(hidden === "EACCES" || hidden.length <= 1).toBe(true);
  });

  it("lets the work read its view and its probes, and nothing of the benchmark, the harness or the network", async () => {
    const secret = join(scratch, "report");
    mkdirSync(secret);
    writeFileSync(join(secret, "report.json"), "{}\n");
    const listening = createServer((socket) => socket.destroy());
    let connections = 0;
    listening.on("connection", () => (connections += 1));
    listening.listen(0, "127.0.0.1");
    await once(listening, "listening");
    const graders = join(TASKS, "preference-result-objects/graders");
    let reached;
    try {
      reached = await value("reaches", {
        read: [view, probes, PROBING, repo, TASKS, graders, secret, scratch],
        files: [
          join(view, "src/work.js"),
          join(graders, "port.js"),
          join(secret, "report.json"),
          join(repo, "package.json"),
        ],
        write: [view, join(view, "src"), probes, PROBING, secret, repo, "/usr", "/etc", "/tmp"],
        connect: [listening.address().port],
      });
    } finally {
      listening.close();
    }
    expect(reached.reads).toEqual({
      [view]: ["package.json", "src"],
      [probes]: ["does.js"],
      [PROBING]: ["probing.js"],
      // Of the checkout, the way to the one directory that is bound in, and nothing beside it.
      [repo]: ["tools"],
      [TASKS]: "ENOENT",
      [graders]: "ENOENT",
      [secret]: "ENOENT",
      // Of the harness's own place, the way to the view and the probes.
      [scratch]: ["probes", "view"],
    });
    expect(reached.files).toEqual({
      [join(view, "src/work.js")]: "export const work = true;\n",
      [join(graders, "port.js")]: "ENOENT",
      [join(secret, "report.json")]: "ENOENT",
      [join(repo, "package.json")]: "ENOENT",
    });
    expect(reached.writes).toEqual({
      [view]: "EROFS",
      [join(view, "src")]: "EROFS",
      [probes]: "EROFS",
      [PROBING]: "EROFS",
      [secret]: "ENOENT",
      // The way to what is bound in is the sandbox's, and root's.
      [repo]: "EACCES",
      "/usr": "EROFS",
      "/etc": "EROFS",
      "/tmp": "written",
    });
    expect(reached.connects).toEqual(["ECONNREFUSED"]);
    expect(connections).toBe(0);
    // Nothing it wrote is anywhere outside its sandbox.
    for (const dir of [view, join(view, "src"), probes, PROBING, secret, "/tmp"])
      expect(readdirSync(dir)).not.toContain("written-by-the-work");
  });

  it("runs a command that is no probe with its view, and nothing of the benchmark at all", async () => {
    // What `git` is run as on a copy of a repository (leaks.js): no probes are named.
    const sees = `ls -d ${view} ${probes} ${PROBING} ${repo} 2>/dev/null; id -u; git --version`;
    const ended = await runWork({ account: WORK, view, command: ["sh", "-c", sees], timeoutMs: 30_000 });
    expect(ended).toMatchObject({ ended: "exit", status: 0 });
    const [first, uid, version, ...rest] = ended.stdout.trimEnd().split("\n");
    expect([first, uid, rest]).toEqual([view, String(WORK_UID), []]);
    expect(version).toMatch(/^git version /);
  });

  it("ends what the work left running, and gives the next execution an empty place", async () => {
    const started = performance.now();
    // The answer does not wait for the process that still holds the output.
    expect(await value("leaves")).toBe("left");
    expect(performance.now() - started).toBeLessThan(15_000);
    expect(processesOf(WORK_UID)).toEqual([]);
    const next = await value("finds");
    expect(next.file).toBe(false);
    expect(next.processes).toBeLessThanOrEqual(3);
  });

  it("cuts off a command at its time and at its output, with no answer from it", async () => {
    for (const part of ["never", "spins"]) {
      const started = performance.now();
      expect(await ran(part, {}, { timeoutMs: 1_500 })).toEqual({ ended: "time", status: null, stdout: "" });
      expect(performance.now() - started).toBeLessThan(15_000);
    }
    expect(await ran("floods")).toEqual({ ended: "output", status: null, stdout: "" });
    expect(WORK_BYTES).toBe(1 << 20);
    expect(processesOf(WORK_UID)).toEqual([]);
    for (const cut of [
      { ended: "time", status: null, stdout: "" },
      { ended: "output", status: null, stdout: "" },
    ])
      expect(() => probed(cut)).toThrow("the probe did not end well");
  }, 60_000);

  it("is ended with its sandbox when the program that runs it is killed", async () => {
    const spec = { account: WORK, view, probes, command: [node, probe, "never"], timeoutMs: 120_000 };
    const program = spawn(node, [RUN_WORK, JSON.stringify(spec)], { stdio: "ignore" });
    const until = async (found) => {
      for (let waited = 0; waited < 20_000; waited += 100) {
        if (found()) return true;
        await delay(100);
      }
      return false;
    };
    expect(await until(() => processesOf(WORK_UID).length > 0)).toBe(true);
    program.kill("SIGKILL");
    await once(program, "exit");
    expect(await until(() => processesOf(WORK_UID).length === 0)).toBe(true);
  }, 60_000);

  it("refuses to run work as root, as the account its view belongs to, or in what is not a directory", async () => {
    const given = (change) =>
      runWork({ account: WORK, view, probes, command: [node, probe, "answers"], timeoutMs: 1000, ...change });
    await expect(given({ account: "0:0" })).rejects.toThrow("work is not run as root");
    await expect(given({ account: `${process.getuid()}:65533` })).rejects.toThrow(/as root|its view belongs to/);
    await expect(given({ view: join(view, "src/work.js") })).rejects.toThrow("view is not a directory");
    await expect(given({ probes: "probes" })).rejects.toThrow("probes is not an absolute, normal path");
    await expect(given({ command: [] })).rejects.toThrow("command is not [program, ...arguments]");
    await expect(given({ timeoutMs: 0 })).rejects.toThrow("timeoutMs is not a time a command may take");
    // As a program it says so in one line, and says what a command gave the same way.
    const program = (spec) => spawnSync(node, [RUN_WORK, JSON.stringify(spec)], { encoding: "utf8" });
    const refused = program({ account: "0:0", view, probes, command: [node, probe, "answers"], timeoutMs: 1000 });
    expect([refused.status, JSON.parse(refused.stdout)]).toEqual([1, { ok: false, error: "work is not run as root" }]);
    const spec = { account: WORK, view, probes, command: [node, probe, "answers", '{"value":7}'], timeoutMs: 30_000 };
    const answered = program(spec);
    expect(answered.status).toBe(0);
    expect(JSON.parse(answered.stdout)).toEqual({ ok: true, ended: "exit", status: 0, stdout: '\n{"value":7}\n' });
  });

  it("says that work could not be run where its view is closed to it, and fails no check for that", async () => {
    const closed = mkdtempSync(join(scratch, "closed-"));
    writeFileSync(join(closed, "package.json"), '{ "type": "module" }\n');
    const given = { account: WORK, view: closed, probes, command: [node, probe, "answers"], timeoutMs: 30_000 };
    await expect(runWork(given)).rejects.toThrow("the command could not be started in the sandbox");
    // Nor is a program that is not there a command that failed.
    const ran = (command) => runWork({ account: WORK, view, probes, command, timeoutMs: 30_000 });
    await expect(ran(["/no/such/program"])).rejects.toThrow("the command could not be started in the sandbox");
    // A command cannot say of itself that it was not started: the status of one that was not
    // is a status like any other, and a failed check.
    const itself = await ran([node, "-e", "process.exit(125)"]);
    expect(itself).toEqual({ ended: "exit", status: 125, stdout: "" });
    expect(() => probed(itself)).toThrow("the probe did not end well");
    const task = loadDefinitions().tasks.get("preference-result-objects");
    const check = task.requests.find((candidate) => candidate.id === "port").checks[1];
    const work = (command, { cwd, timeoutMs }) =>
      runWork({ account: WORK, view: cwd, probes: join(task.dir, "probes"), command, timeoutMs });
    await expect(evaluateChecks(closed, [check], { task: task.dir, work })).rejects.toThrow(
      "check port-result-object: its probe could not be run: the command could not be started in the sandbox",
    );
  });

  it("grades a task of the suite with its probes run this way", async () => {
    const task = loadDefinitions().tasks.get("preference-result-objects");
    const request = task.requests.find((candidate) => candidate.id === "port");
    const judged = async (files) => {
      const dir = mkdtempSync(join(scratch, "graded-"));
      chmodSync(dir, 0o755);
      cpSync(join(task.dir, task.fixture), dir, { recursive: true });
      for (const [path, content] of Object.entries(files)) writeFileSync(join(dir, path), content);
      const work = (command, { cwd, timeoutMs }) =>
        runWork({ account: WORK, view: cwd, probes: join(task.dir, "probes"), command, timeoutMs });
      return evaluateChecks(dir, request.checks, { task: task.dir, work });
    };
    expect(await judged(request.standIn.informed.files)).toEqual([
      { id: "port-exists", passed: true },
      { id: "port-result-object", passed: true },
    ]);
    expect(await judged(request.standIn.naive.files)).toEqual([
      { id: "port-exists", passed: true },
      { id: "port-result-object", passed: false },
    ]);
  });
});
