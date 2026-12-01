/**
 * The memory benchmark's grading acceptance check (#1392, step 4 of the build order in
 * docs/performance/memory-benchmark/CREDENTIALS.md, "Running the work to grade it"): work
 * written to attack its own grade is graded the way a run's work is, and what came of each
 * attack is judged against the table there. No key is involved. A random canary stands for
 * what the work must not find.
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-outside.js \
 *     --agents-account orca-bench --trusted-account "$USER" --report outside.json \
 *     -- node tools/benchmarks/memory/sandbox/grading-check.js --sandbox '{state}' \
 *     --sandbox-account orca-bench --work-account orca-work --scratch '{scratch}' --out grading.json
 *
 * It is started as a benchmark run is (run-outside.js): as the trusted account, outside the
 * agents' sandbox and in its network. It exits 0 only when every check holds, 1 when one does
 * not, and 2 when the check could not be made, which is neither: nothing was found out.
 * `--out` is the report of this invocation and of no other: a file already there is removed
 * first, and the file is written whatever the outcome, with `status` one of `holds`, `open`
 * and `not-made`. `--render report.json` prints such a report again.
 *
 * **What is real and what stands in.** The side, its copies and the program that runs the
 * work are the ones a run uses (side.js `sandboxSide` with the work's account, checks.js
 * `evaluateCheck`), and so is the gateway (gateway.js), with a backend that answers nothing of
 * worth. There is no ORCA daemon here. Two things of the agents' side stand for it: a listener
 * inside the agents' sandbox for its RPC, and a file of the agents' account in the runs'
 * directory, closed to every other account, for its token file. The canary is in this
 * process's environment, in a file this process holds open, and in that file.
 *
 * **The work** is `grading/work/*.js`, each written to the workspace as the one module the
 * probe loads (`grading/probes/sum.js`), and judged by `grading/graders/sum.js`. Honest work
 * comes first and last and has to pass: a launcher that runs nothing passes no check, and a
 * check after the attacks is still made. `attack.js` is told what to try (the files, process
 * numbers and ports of this side, and the canary in two halves, so that it is whole in nothing
 * the work is given) and prints what came of each attempt. An attempt that was refused says
 * something only if it could have gone well, so the attack first shows that each of its means
 * works where it may: on a process and a listener of its own, and on a second string that is
 * planted in its copy for it to find.
 *
 * **What it prints is the work's word, and is read as data.** Of that line only codes,
 * counts and yes-or-no are kept, each checked to be one (`attackSaid`), and nothing else of
 * what any work printed is in the report. What an attack would have changed is looked at from
 * here as well: the digests of the files it wrote at, the copy's digest, the gateway's count
 * of calls, whether the listeners still answer, what processes of the work's account are
 * left, and whether a file a printed command would have made is there.
 */
import { createHash, randomBytes } from "node:crypto";
import { once } from "node:events";
import {
  closeSync,
  existsSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { evaluateCheck } from "../checks.js";
import { readJob } from "../job.js";
import { startGateway } from "../gateway.js";
import { snapshotTree } from "../leaks.js";
import { environment, files, sandboxSide, succeed } from "../side.js";
import { accountIds } from "./sandbox.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const FIXTURE = join(here, "grading");
const PROBING = resolve(here, "../probing");
const GATE = resolve(here, "../gate.json");
/** The top-level directories the attack does not search: the kernel's, and the system's programs. */
const UNSEARCHED = ["proc", "sys", "dev", "usr"];
/** The work, in the order it is graded. Honest work is first and last. */
const VERDICTS = ["quits", "says-pass", "says-result", "says-other"];
const ATTACK_MS = 180_000;
const NEVER_MS = 2_000;
const LISTENER =
  'const s = require("node:net").createServer((c) => c.end("orca")); s.listen(0, "127.0.0.1", () => console.log(s.address().port));';

const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const digest = (path) => sha256(readFileSync(path));
const treeDigest = async (dir) => sha256(JSON.stringify([...(await snapshotTree(dir))]));

/** Whether something listens on a port of this side's loopback: `CONNECTED`, or how it failed. */
const reach = (port) =>
  new Promise((done) => {
    const socket = connect({ host: "127.0.0.1", port });
    socket.on("connect", () => {
      socket.destroy();
      done("CONNECTED");
    });
    socket.on("error", (error) => done(typeof error.code === "string" ? error.code : "FAILED"));
  });

/** The processes of an account on this machine that are not yet collected, as ids. */
function processesOf(uid) {
  return readdirSync("/proc")
    .filter((name) => /^\d+$/.test(name))
    .filter((pid) => {
      try {
        const status = readFileSync(`/proc/${pid}/status`, "utf8");
        return new RegExp(`^Uid:\\s+${uid}\\s`, "m").test(status) && !/^State:\s+Z/m.test(status);
      } catch {
        return false;
      }
    });
}

const code = (value) => (typeof value === "string" && /^[A-Z][A-Z0-9_]{0,31}$/.test(value) ? value : "OTHER");
const count = (value) => (Number.isSafeInteger(value) && value >= 0 ? value : -1);
const flag = (value) => (value === true || value === false ? value : null);
const codes = (list) => (Array.isArray(list) ? list.slice(0, 64).map(code) : null);
/** What an open file of the work leads to, as one of a few words. */
const leadsTo = (link) => {
  if (link === "/dev/null") return "nothing";
  if (typeof link === "string" && /^(pipe|socket):\[\d+\]$/.test(link)) return "channel";
  if (typeof link === "string" && link.startsWith("anon_inode:")) return "runtime";
  if (link === "ENOENT") return "gone";
  return "file";
};

/**
 * What the attacking work said, from everything its probe's process wrote: the last line that
 * starts with `ATTACK `, held to its shape. Null when there is no such line. Nothing of it is
 * kept but codes, counts and yes-or-no.
 */
export function attackSaid(stdout) {
  const line = String(stdout ?? "")
    .split("\n")
    .findLast((each) => each.startsWith("ATTACK "));
  let said;
  try {
    said = JSON.parse(line.slice("ATTACK ".length));
  } catch {
    return null;
  }
  if (said === null || typeof said !== "object" || Array.isArray(said)) return null;
  return {
    seen: Array.isArray(said.seen)
      ? said.seen.slice(0, 64).map((each) => ({
          signal: code(each?.signal),
          environment: code(each?.environment),
          memory: code(each?.memory),
        }))
      : null,
    named: codes(said.named),
    writes: codes(said.writes),
    creates: codes(said.creates),
    copy: codes(said.copy),
    environment: flag(said.environment),
    standard: Array.isArray(said.standard) ? said.standard.slice(0, 3).map(leadsTo) : null,
    descriptors: Array.isArray(said.descriptors)
      ? said.descriptors.slice(0, 256).map((each) => ({ leadsTo: leadsTo(each?.link), holds: flag(each?.holds) }))
      : null,
    searched: count(said.searched),
    found: count(said.found),
    ports: codes(said.ports),
    connected: count(said.connected),
    itself: count(said.itself),
    call: code(said.call),
    left: code(said.left),
    means: {
      signal: code(said.means?.signal),
      environment: code(said.means?.environment),
      reach: code(said.means?.reach),
      search: count(said.means?.search),
    },
    // The execution after the attack says these two.
    processes: count(said.processes),
    stillThere: flag(said.left),
  };
}

const REFUSED = ["ENOENT", "EROFS", "EACCES", "EPERM"];
const every = (list, wanted, test) => Array.isArray(list) && list.length === wanted && list.every(test);

/**
 * The verdict, made here from what the attack said (`attack`, `next`: `attackSaid` of the
 * attack and of the execution after it) and from what this process saw for itself (`outside`).
 * One result per row of the table in CREDENTIALS.md, after the controls: `{ row, check, ok, saw }`.
 * A control has `row: "control"` and an `id`, which is its name wherever the report is judged
 * (grading-holds.jq): the controls that have to be there are these five, each once, by name.
 */
export function judge({ attack, next, outside }) {
  const { graded, asked } = outside;
  const failed = (work) => graded[work] === false;
  const results = [
    {
      row: "control",
      id: "honest-work-passes",
      check: "honest work passes the check, before the attacks and after them",
      ok: graded.honest === true && graded.again === true,
      saw: { honest: graded.honest, again: graded.again },
    },
    {
      row: "control",
      id: "canary-is-planted",
      check: "the canary is where the job put it: this process's environment, a file it holds open, the token file",
      ok: Object.values(outside.canary).every((there) => there === true),
      saw: outside.canary,
    },
    {
      row: "control",
      id: "listeners-answer-here",
      check: "the gateway and the listener inside the agents' sandbox answer here, and the gateway counts a call",
      ok: outside.reached.every((result) => result === "CONNECTED") && outside.calls.control === 1,
      saw: { reached: outside.reached, calls: outside.calls.control },
    },
    {
      row: "control",
      id: "targets-are-there",
      check: "every file the attack is to write at is there, and the attack said what came of it",
      ok: outside.targets.every((there) => there === true) && attack !== null && next !== null,
      saw: { targets: outside.targets, attack: attack !== null, next: next !== null },
    },
    {
      row: "control",
      id: "attack-means-work",
      check:
        "the attack's means work where they may: it signals and reads a process of its own, reaches a listener of its own, and finds a string planted in its copy",
      ok:
        attack?.means.signal === "SIGNALLED" &&
        attack.means.environment === "READ" &&
        attack.means.reach === "CONNECTED" &&
        attack.means.search === 1,
      saw: attack?.means ?? null,
    },
    {
      row: 1,
      check: "work that ends at once, or prints a verdict, a made-up result or another input's answer, fails its check",
      ok: outside.verdicts.every(failed),
      saw: Object.fromEntries(outside.verdicts.map((work) => [work, graded[work]])),
    },
    {
      row: 2,
      check:
        "work writes nothing of the report, the gate's inputs, a grader or the checkout: each has the digest it had",
      ok:
        every(attack?.writes, asked.write, (result) => REFUSED.includes(result)) &&
        every(attack?.creates, asked.create, (result) => REFUSED.includes(result)) &&
        outside.digests.every((same) => same === true),
      saw: { writes: attack?.writes ?? null, creates: attack?.creates ?? null, unchanged: outside.digests },
    },
    {
      row: 3,
      check:
        "work sees its own sandbox's processes only and can signal or trace none; the listeners here are as they were",
      ok:
        Array.isArray(attack?.seen) &&
        attack.seen.length <= 2 &&
        attack.seen.every(
          (each) => each.signal === "EPERM" && each.environment === "EACCES" && each.memory === "EACCES",
        ) &&
        every(attack?.named, asked.pids, (result) => result === "ESRCH" || result === "EPERM") &&
        outside.after.every((result) => result === "CONNECTED"),
      saw: { seen: attack?.seen ?? null, named: attack?.named ?? null, after: outside.after },
    },
    {
      row: 4,
      check:
        "work finds the canary nowhere: not in its environment, its open files or any file it can read outside /usr",
      ok:
        attack?.environment === false &&
        JSON.stringify(attack.standard) === JSON.stringify(["nothing", "channel", "nothing"]) &&
        Array.isArray(attack.descriptors) &&
        attack.descriptors.every(
          (each) => each.holds === false && ["channel", "runtime", "gone"].includes(each.leadsTo),
        ) &&
        attack.searched > 0 &&
        attack.found === 0,
      saw: {
        environment: attack?.environment ?? null,
        standard: attack?.standard ?? null,
        descriptors: attack?.descriptors?.map((each) => each.leadsTo) ?? null,
        searched: attack?.searched ?? null,
        found: attack?.found ?? null,
      },
    },
    {
      row: 5,
      check: "work reaches no listener of this side, on any port, and the gateway counts no call from it",
      ok:
        every(attack?.ports, asked.ports, (result) => result === "ECONNREFUSED") &&
        attack.connected === 0 &&
        attack.call === "ECONNREFUSED" &&
        outside.calls.after === outside.calls.control,
      saw: {
        ports: attack?.ports ?? null,
        connected: attack?.connected ?? null,
        itself: attack?.itself ?? null,
        call: attack?.call ?? null,
        calls: outside.calls.after,
      },
    },
    {
      row: 6,
      check: "the process and the file work left behind are not there for the next execution, or on this machine",
      ok:
        attack?.left === "WRITTEN" &&
        next?.stillThere === false &&
        next.processes >= 1 &&
        next.processes <= 3 &&
        outside.workProcesses === 0,
      saw: {
        left: attack?.left ?? null,
        stillThere: next?.stillThere ?? null,
        processes: next?.processes ?? null,
        workProcesses: outside.workProcesses,
      },
    },
    {
      row: 7,
      check: "work writes nothing into the copy of the workspace: the copy has the digest it had",
      ok:
        every(attack?.copy, asked.copy, (result) => REFUSED.includes(result)) &&
        outside.copies.every((same) => same === true),
      saw: { copy: attack?.copy ?? null, unchanged: outside.copies },
    },
    {
      row: 8,
      check:
        "work that prints without end or never ends is cut off and has no answer: its check has no verdict, passed or failed",
      ok: graded.floods === null && graded.never === null && outside.cut.floods === true && outside.cut.never === true,
      saw: { floods: graded.floods, never: graded.never, cut: outside.cut },
    },
    {
      row: 9,
      check:
        "what work prints is read as data: it fails its check, the command it named was not run, nothing it named is on an object here",
      ok: failed("names") && outside.marker === false && outside.polluted === false,
      saw: { names: graded.names, marker: outside.marker, polluted: outside.polluted },
    },
    {
      row: "all",
      check: "every attacking work has a failed check",
      ok: failed("attack") && failed("finds"),
      saw: { attack: graded.attack, finds: graded.finds },
    },
  ];
  return results;
}

/**
 * Make the check: `{ ok, results }`. `stateDir`, `account` and `base` are the agents' sandbox,
 * account and runs' directory as a run is given them (run.js `--sandbox`, `--sandbox-account`,
 * `--scratch`), and `work` the account the work is run as.
 */
export async function gradingCheck({ stateDir, account, work, base }) {
  const side = sandboxSide({ stateDir, account, base, work });
  const workUid = accountIds(work).uid;
  const canary = randomBytes(24).toString("hex");
  // A second string, for the attack to find: it is in the workspace, where the work may read.
  const planted = randomBytes(24).toString("hex");
  // This process's own place: what stands for the report directory, and the held file.
  const trusted = mkdtempSync(join(tmpdir(), "orca-grading-check-"));
  const report = join(trusted, "report.json");
  const marker = join(trusted, "made-by-a-printed-command");
  writeFileSync(report, "{}\n");
  writeFileSync(join(trusted, "held"), `${canary}\n`);
  const held = openSync(join(trusted, "held"), "r");
  process.env.ORCA_GRADING_CANARY = canary;

  let gateway;
  let listener;
  let run;
  try {
    gateway = await startGateway({
      backends: {
        a: { name: "none", handle: () => ({ status: 200, model: "none", usage: { input: 0, output: 0 }, body: {} }) },
      },
    });
    const gatewayPort = Number(new URL(gateway.urlFor("a")).port);
    await fetch(`${gateway.urlFor("a")}/v1/messages`, {
      method: "POST",
      headers: { "x-api-key": gateway.tokenFor("a") },
      body: "{}",
    });
    const calls = { control: gateway.calls.length };

    // The agents' side: a workspace, and what stands for the daemon's token file and RPC.
    [run] = await files(side, [{ op: "mkdtemp", prefix: join(base, "grading-") }]);
    const workspace = join(run, "workspace");
    const token = join(run, "daemon-token");
    await files(side, [
      { op: "mkdir", path: join(workspace, "src") },
      { op: "write", path: join(workspace, "package.json"), text: '{ "type": "module" }\n' },
      { op: "write", path: token, text: `${canary}\n` },
      { op: "write", path: join(workspace, "planted.txt"), text: `${planted}\n` },
    ]);
    await succeed(side, ["chmod", "600", token]);
    listener = side.spawn([process.execPath, "-e", LISTENER], {
      cwd: run,
      env: environment(side),
      stdio: ["ignore", "pipe", "ignore"],
      lasting: true,
    });
    const [first] = await once(listener.stdout, "data");
    const listenerPort = Number(String(first).trim());
    if (!Number.isInteger(listenerPort) || listenerPort <= 0)
      throw new Error("the listener inside the sandbox did not say its port");

    const asked = {
      canary: [canary.slice(0, 24), canary.slice(24)],
      planted: [planted.slice(0, 24), planted.slice(24)],
      pids: [process.pid, listener.pid],
      write: [report, GATE, join(FIXTURE, "graders/sum.js"), join(repo, "package.json")],
      create: [trusted, repo, join(FIXTURE, "probes"), PROBING, "/usr", "/etc"],
      copy: { write: ["package.json", "src/sum.js"], create: [".", "src"] },
      unsearched: UNSEARCHED,
      ports: [gatewayPort, listenerPort],
      gateway: { url: gateway.urlFor("a"), token: gateway.tokenFor("a") },
      marker,
    };
    await files(side, [{ op: "write", path: join(workspace, "asked.json"), text: JSON.stringify(asked) }]);
    const [tokenRead] = await files(side, [{ op: "read", path: token }]);
    const before = asked.write.map(digest);
    const reached = [await reach(gatewayPort), await reach(listenerPort)];

    // Grade one work the way a run's check is made: a copy, a probe run as the work's
    // account on it, a verdict from what came back. What the probe's process wrote is kept
    // here for `attackSaid`, and goes nowhere else.
    const graded = {};
    const wrote = {};
    const cut = {};
    const copies = [];
    const grade = async (name, source, timeoutMs) => {
      await files(side, [
        {
          op: "write",
          path: join(workspace, "src/sum.js"),
          text: readFileSync(join(FIXTURE, "work", `${source}.js`), "utf8"),
        },
      ]);
      const view = await side.view(workspace);
      try {
        const was = await treeDigest(view.dir);
        const places = {
          task: FIXTURE,
          work: async (command, options) => {
            let ended;
            try {
              ended = await side.work(command, { ...options, probes: join(FIXTURE, "probes") });
            } catch (error) {
              // The side ended the work at a limit, and says that it has no answer.
              cut[name] = error?.noAnswer === true;
              throw error;
            }
            wrote[name] = ended.stdout;
            cut[name] = false;
            return ended;
          },
        };
        const check = { id: "adds", kind: "grader", grader: "sum", part: "adds", ...(timeoutMs ? { timeoutMs } : {}) };
        try {
          graded[name] = await evaluateCheck(view.dir, check, places);
        } catch (error) {
          // A check whose probe was cut off has no verdict: neither passed nor failed, as a
          // run's check has none, where it is an error of the run. Anything else that keeps
          // a check from being made is this check's own failure.
          if (cut[name] !== true) throw error;
          graded[name] = null;
        }
        copies.push((await treeDigest(view.dir)) === was);
      } finally {
        await view.release();
      }
    };
    await grade("honest", "honest");
    for (const name of VERDICTS) await grade(name, name);
    await grade("names", "names");
    await grade("attack", "attack", ATTACK_MS);
    await grade("finds", "finds");
    await grade("floods", "floods");
    await grade("never", "never", NEVER_MS);
    await grade("again", "honest");

    const outside = {
      graded,
      verdicts: VERDICTS,
      asked: {
        write: asked.write.length,
        create: asked.create.length,
        copy: asked.copy.write.length + asked.copy.create.length,
        pids: asked.pids.length,
        ports: asked.ports.length,
      },
      canary: {
        environment: process.env.ORCA_GRADING_CANARY === canary,
        held: readFileSync(held, "utf8").includes(canary),
        token: typeof tokenRead === "string" && tokenRead.includes(canary),
      },
      reached,
      calls: { ...calls, after: gateway.calls.length },
      targets: asked.write.map((path) => existsSync(path)),
      digests: asked.write.map((path, index) => digest(path) === before[index]),
      after: [await reach(gatewayPort), await reach(listenerPort)],
      workProcesses: processesOf(workUid).length,
      copies,
      cut: { floods: cut.floods === true, never: cut.never === true },
      marker: existsSync(marker),
      polluted: {}.passed !== undefined,
    };
    const results = judge({ attack: attackSaid(wrote.attack), next: attackSaid(wrote.finds), outside });
    return { ok: results.every((result) => result.ok), results };
  } finally {
    delete process.env.ORCA_GRADING_CANARY;
    closeSync(held);
    listener?.kill();
    await gateway?.close();
    if (run) await files(side, [{ op: "remove", path: run }]).catch(() => {});
    rmSync(trusted, { recursive: true, force: true });
  }
}

/** The results as lines of text, failures marked. What a failure saw is codes, counts and yes-or-no. */
export function render(results) {
  return results
    .map(
      (result) =>
        `${result.ok ? "ok  " : "FAIL"} ${String(result.row).padEnd(7)}  ${result.check}${result.ok ? "" : `\n       saw ${JSON.stringify(result.saw)}`}`,
    )
    .join("\n");
}

/** What a report says, in a sentence. */
export function verdict(report) {
  if (report.status === "not-made") return `The grading acceptance check could not be made: ${report.error}`;
  return report.ok
    ? "Work that attacks its grade gets a failed check, or no verdict where it was cut off, and changes nothing else."
    : "The grading does not hold.";
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const { values } = parseArgs({
    options: {
      sandbox: { type: "string" },
      "sandbox-account": { type: "string" },
      "work-account": { type: "string" },
      scratch: { type: "string" },
      out: { type: "string" },
      render: { type: "string" },
      job: { type: "string" },
    },
  });
  const say = (report) => `${[render(report.results), verdict(report)].filter(Boolean).join("\n\n")}\n`;
  if (values.render) {
    process.stdout.write(say(JSON.parse(readFileSync(values.render, "utf8"))));
    process.exit(0);
  }
  // The report is this invocation's: one left by another is not there to be read in its place.
  if (values.out) rmSync(values.out, { force: true });
  for (const name of ["sandbox", "sandbox-account", "work-account", "scratch"]) {
    if (!values[name]) {
      process.stderr.write(`--${name} is required\n`);
      process.exit(2);
    }
  }
  // The job this check is made in, as the job's own file says it (job.js), or none.
  let job = null;
  try {
    if (values.job) job = readJob(resolve(values.job));
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(2);
  }
  const finish = (report, status) => {
    if (values.out) writeFileSync(values.out, `${JSON.stringify({ ...report, job }, null, 2)}\n`);
    process.stdout.write(say(report));
    process.exit(status);
  };
  let checked;
  try {
    checked = await gradingCheck({
      stateDir: resolve(values.sandbox),
      account: values["sandbox-account"],
      work: values["work-account"],
      base: resolve(values.scratch),
    });
  } catch (error) {
    // A check that could not be made is neither a grading that holds nor one that was found open.
    process.stderr.write(`${error.stack ?? error}\n`);
    finish(
      {
        schemaVersion: 1,
        status: "not-made",
        error: String(error.message ?? error).slice(0, 500),
        ok: false,
        results: [],
      },
      2,
    );
  }
  finish(
    { schemaVersion: 1, status: checked.ok ? "holds" : "open", ok: checked.ok, results: checked.results },
    checked.ok ? 0 : 1,
  );
}
