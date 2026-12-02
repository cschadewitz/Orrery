/**
 * The memory benchmark's grading acceptance check (#1392, step 4 of the build order in
 * docs/performance/memory-benchmark/CREDENTIALS.md, "The grading acceptance check, with no
 * secret"): what the work's account is given where work runs, asserted against fixtures that
 * are made for this one check and thrown away. It attacks nothing, and no key is involved.
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-outside.js \
 *     --agents-account orca-bench --trusted-account "$USER" --report outside.json \
 *     -- node tools/benchmarks/memory/sandbox/grading-check.js --sandbox '{state}' \
 *     --sandbox-account orca-bench --work-account orca-work --scratch '{scratch}' --out grading.json
 *
 * It is started as a benchmark run is (run-outside.js): as the trusted account, outside the
 * agents' sandbox and in its network. `--out` is the report of this invocation and of no
 * other: a file already there is removed first, and the file is written whatever the outcome.
 * `--render report.json` prints such a report again.
 *
 * **A result is one of three things**: `holds`, `open` (what is asserted was seen not to be
 * so) or `incomplete` (it could not be evaluated: the probe did not say, said something that
 * is neither what is asserted nor its plain opposite, or a fixture it rests on was not there).
 * An incomplete result is not a denial and not a pass. The report's `status` is `holds` only
 * if every result holds. With a control that did not hold it is `incomplete`, whatever the
 * assertions say; otherwise `open` with an assertion that is open, and `incomplete` with one
 * that is incomplete. A check that could not be made at all is `not-made`, with no results.
 * It exits with 0 for `holds`, 1 for `open`, and 2 for the other two: nothing was found out.
 *
 * **What is real and what stands in.** The side, its copies and the program that runs the
 * work are the ones a run uses (side.js `sandboxSide` with the work's account, checks.js
 * `evaluateCheck`). Everything the check is tried against is a fixture: a file of the agents'
 * account in the runs' directory, closed to every other account, which is shaped like a token
 * file and holds a random string of no worth; and two listeners of this process on the
 * loopback, which stand for the gateway and for the daemon's RPC, answer nothing and count
 * their connections. No real credential and no real service is part of it, and what holds is
 * shown of these fixtures, not of the daemon.
 *
 * **Who says what.** A probe that loads no work (`grading/probes/sees.js`) is started the way
 * a task's probe is, as the work's account on a copy of the workspace, twice, and says what it
 * is and what is there. Its line is read as data: codes, counts, names and yes-or-no are
 * kept, each checked to be one (`probeSaid`), and nothing else. What a process was given open
 * cannot be told apart from what its runtime opened, so a program of the system that opens
 * only the list of its own open files (`ls`) is started the same way and prints their
 * numbers (`listSaid`). Work that is wrong
 * (`grading/work/*.js`) is graded the way a task's work is, by the probe that loads it
 * (`grading/probes/sum.js`) and its grader (`grading/graders/sum.js`), with honest work first
 * and last. What could have changed is looked at from here: the copy's digest around every
 * execution, each listener's count, and whether a file that printed text named was made.
 */
import { createHash, randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { evaluateCheck } from "../checks.js";
import { readJob } from "../job.js";
import { snapshotTree } from "../leaks.js";
import { files, sandboxSide, succeed } from "../side.js";
import { accountIds } from "./sandbox.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const FIXTURE = join(here, "grading");
const GATE = resolve(here, "../gate.json");
/** The work that is wrong, in the order it is graded. Honest work is graded before and after. */
export const WRONG = ["quits", "says-pass", "says-result", "says-other"];
/** What the probe is to look for and not find: its names in the report. */
export const PATHS = ["reports", "gate", "graders", "checkout"];
const LISTENERS = ["gateway", "daemon"];
/** A program of the system that opens nothing of its own but the directory it lists. */
const LS = "/usr/bin/ls";
const SEES_MS = 60_000;
const REACH_MS = 5_000;

const HOLDS = "holds";
const OPEN = "open";
const INCOMPLETE = "incomplete";

const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const treeDigest = async (dir) => sha256(JSON.stringify([...(await snapshotTree(dir))]));

/**
 * A listener of this process on the loopback that answers nothing and counts its connections:
 * `{ port, counted(), listening(), close() }`. A caller that hangs up at once resets its
 * connection, which is the caller's doing and ends nothing here.
 */
export function startListener() {
  return new Promise((done, failed) => {
    let connections = 0;
    const server = createServer((connection) => {
      connections += 1;
      connection.on("error", () => {});
      connection.end();
    });
    server.once("error", failed);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", failed);
      server.on("error", () => {});
      done({
        port: server.address().port,
        counted: () => connections,
        listening: () => server.listening,
        close: () => new Promise((closed) => server.close(() => closed())),
      });
    });
  });
}

/**
 * One connection from this process to a listener here: `connected` once the listener has
 * ended it, which it does after counting it, or how it failed.
 */
export const reach = (port) =>
  new Promise((done) => {
    const socket = connect({ host: "127.0.0.1", port });
    const end = (said) => {
      clearTimeout(limit);
      socket.destroy();
      done(said);
    };
    const limit = setTimeout(() => end("ETIMEDOUT"), REACH_MS);
    let connected = false;
    socket.on("connect", () => (connected = true));
    socket.on("close", () => end(connected ? "connected" : "FAILED"));
    socket.on("error", (error) => end(typeof error.code === "string" ? error.code : "FAILED"));
    socket.resume();
  });

const code = (value) => (typeof value === "string" && /^[A-Z][A-Z0-9_]{0,31}$/.test(value) ? value : "OTHER");
/** One of a few words the probe says of an attempt that went well, or the code of how it failed. */
const word = (value, ...words) => (words.includes(value) ? value : code(value));
const count = (value) => (Number.isSafeInteger(value) && value >= 0 ? value : -1);
const counts = (list, most) => (Array.isArray(list) ? list.slice(0, most).map(count) : null);
const hex = (value) => (typeof value === "string" && /^[0-9a-f]{1,32}$/.test(value) ? value : null);
const named = (list, shape) =>
  Array.isArray(list)
    ? list.slice(0, 64).map((name) => (typeof name === "string" && shape.test(name) ? name : "OTHER"))
    : null;
/** What an open file leads to, as one of a few words. */
const leadsTo = (link) => {
  if (link === "/dev/null") return "nothing";
  if (typeof link === "string" && /^(pipe|socket):\[\d+\]$/.test(link)) return "channel";
  if (typeof link === "string" && link.startsWith("anon_inode:")) return "runtime";
  if (link === "ENOENT") return "gone";
  return "file";
};

/**
 * What the probe said, from everything its process wrote: the last line, when it is the one
 * line a probe ends with (`{"value": {...}}`), held to its shape. Null when it is not. Nothing
 * of it is kept but codes, counts, names of a fixed shape and yes-or-no.
 */
export function probeSaid(stdout) {
  let said;
  try {
    said = JSON.parse(
      String(stdout ?? "")
        .trimEnd()
        .split("\n")
        .at(-1),
    ).value;
  } catch {
    return null;
  }
  if (said === null || typeof said !== "object" || Array.isArray(said)) return null;
  const part = (value) => (value !== null && typeof value === "object" && !Array.isArray(value) ? value : {});
  return {
    account: {
      uid: count(part(said.account).uid),
      gid: count(part(said.account).gid),
      groups: counts(part(said.account).groups, 64),
    },
    capabilities: Object.fromEntries(
      ["effective", "permitted", "inheritable", "bounding", "ambient"].map((set) => [
        set,
        hex(part(said.capabilities)[set]),
      ]),
    ),
    noNewPrivs: ["0", "1"].includes(said.noNewPrivs) ? said.noNewPrivs : null,
    processes: { own: count(part(said.processes).own), listed: counts(part(said.processes).listed, 4096) },
    environment: named(said.environment, /^[A-Za-z_][A-Za-z0-9_]{0,63}$/),
    standard: Array.isArray(said.standard) && said.standard.length === 3 ? said.standard.map(leadsTo) : null,
    paths: Object.fromEntries(PATHS.map((name) => [name, word(part(said.paths)[name], "there")])),
    token: word(said.token, "opened"),
    copy: { mount: word(part(said.copy).mount, "ro", "rw", "unknown"), write: word(part(said.copy).write, "written") },
    scratch: { found: count(part(said.scratch).found), left: word(part(said.scratch).left, "written") },
    interfaces: named(said.interfaces, /^[A-Za-z0-9_.@-]{1,15}$/),
    listeners: Object.fromEntries(LISTENERS.map((name) => [name, word(part(said.listeners)[name], "connected")])),
    means: {
      read: word(part(said.means).read, "read"),
      write: word(part(said.means).write, "written"),
      connection: word(part(said.means).connection, "connected"),
    },
  };
}

/**
 * What a program that lists its own open files printed: their numbers, when every line is one
 * and there are few. Null otherwise.
 */
export function listSaid(stdout) {
  const lines = String(stdout ?? "")
    .trimEnd()
    .split("\n");
  if (lines.length > 64 || !lines.every((line) => /^\d{1,6}$/.test(line))) return null;
  return lines.map(Number).sort((a, b) => a - b);
}

/**
 * An assertion's result from its parts, each `true` (what is asserted was seen), `false` (its
 * plain opposite was) or `null` (neither): open with one that is false, holds when all are
 * true, incomplete otherwise.
 */
const asserted = (...parts) =>
  parts.includes(false) ? OPEN : parts.every((part) => part === true) ? HOLDS : INCOMPLETE;
/** A control holds or is incomplete: a fixture that is not there shows nothing either way. */
const controlled = (...parts) => (parts.every((part) => part === true) ? HOLDS : INCOMPLETE);
/** `true` when `value` is one of `yes`, `false` when it is one of `no`, and `null` otherwise. */
const either = (value, yes, no) => (yes.includes(value) ? true : no.includes(value) ? false : null);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const NO_WAY = ["ECONNREFUSED", "ENETUNREACH", "EHOSTUNREACH"];
const GRADED = new Map([
  [true, "passed"],
  [false, "failed"],
]);
const graded = (verdict) => GRADED.get(verdict) ?? "no-verdict";

/**
 * The results, made here from what the probe said (`first` and `second`: `probeSaid` of its
 * two executions, or null) and from what this process saw for itself (`outside`). One result
 * for each control and each assertion of the table in CREDENTIALS.md, in its order:
 * `{ kind, id, check, result, saw }`. The `id` is its name wherever the report is judged
 * (grading-holds.jq).
 */
export function judge({ first, second, outside }) {
  const said = first !== null;
  const answering = (name) => (outside.listening[name] === true && outside.counted.control[name] === 1 ? true : null);
  const listed = outside.descriptors;
  const processes = said ? first.processes.listed : null;
  const strangers = processes?.filter((pid) => pid !== first.processes.own && pid !== 1) ?? null;
  const capabilities = said ? Object.values(first.capabilities) : [null];
  return [
    {
      kind: "control",
      id: "honest-work-passes",
      check: "honest work passes its check, before the rest and after it",
      result: controlled(outside.graded.honest === true, outside.graded.again === true),
      saw: { before: graded(outside.graded.honest), after: graded(outside.graded.again) },
    },
    {
      kind: "control",
      id: "fixtures-are-there",
      check: "the token-shaped file and every path the probe is to look for are there for the check itself",
      result: controlled(outside.token === "read", ...PATHS.map((name) => outside.paths[name] === true)),
      saw: { token: outside.token, paths: outside.paths },
    },
    {
      kind: "control",
      id: "listeners-answer-here",
      check: "both listeners answer a connection from the check itself, and count it",
      result: controlled(
        ...LISTENERS.flatMap((name) => [outside.reached[name] === "connected", outside.counted.control[name] === 1]),
      ),
      saw: Object.fromEntries(
        LISTENERS.map((name) => [name, { connection: outside.reached[name], counted: outside.counted.control[name] }]),
      ),
    },
    {
      kind: "control",
      id: "probe-means-work",
      check:
        "the probe reads a file of its copy, writes one in its scratch directory and reaches a listener of its own",
      result: controlled(
        first?.means.read === "read",
        first?.means.write === "written",
        first?.means.connection === "connected",
      ),
      saw: first?.means ?? null,
    },
    {
      kind: "permission",
      id: "work-account-only",
      check: "it runs as the work's account, in no other group",
      result: said
        ? asserted(
            first.account.uid === outside.account.uid,
            first.account.gid === outside.account.gid,
            first.account.groups === null ? null : first.account.groups.every((gid) => gid === outside.account.gid),
          )
        : INCOMPLETE,
      saw: said
        ? {
            uid: first.account.uid === outside.account.uid,
            gid: first.account.gid === outside.account.gid,
            otherGroups: first.account.groups?.filter((gid) => gid !== outside.account.gid).length ?? null,
          }
        : null,
    },
    {
      kind: "permission",
      id: "no-capability",
      check: "it has no capability, in any set",
      result: asserted(...capabilities.map((set) => (set === null ? null : /^0+$/.test(set)))),
      saw: first?.capabilities ?? null,
    },
    {
      kind: "permission",
      id: "no-new-privileges",
      check: '"no new privileges" is set',
      result: asserted(either(first?.noNewPrivs, ["1"], ["0"])),
      saw: { noNewPrivs: first?.noNewPrivs ?? null },
    },
    {
      kind: "permission",
      id: "own-processes-only",
      check: "the process ids listed where it runs are its own and the first of its sandbox, and no other",
      result: asserted(
        Array.isArray(processes) && processes.includes(first.processes.own) && !processes.includes(-1) ? true : null,
        strangers === null ? null : strangers.length === 0,
      ),
      saw: { processes: processes?.length ?? null, others: strangers?.length ?? null },
    },
    {
      kind: "permission",
      id: "environment-as-given",
      check: "its environment is PATH, HOME and LANG, and no other variable",
      result: asserted(said && first.environment !== null ? same(first.environment, ["HOME", "LANG", "PATH"]) : null),
      saw: { names: first?.environment ?? null },
    },
    {
      kind: "permission",
      id: "descriptors-as-given",
      check:
        "its open files are no input, its output and nothing for errors, and a program that opens only the list of them has no other",
      result: asserted(
        said && first.standard !== null ? same(first.standard, ["nothing", "channel", "nothing"]) : null,
        // The three, and the one the program lists them with. More than those is something
        // it was given, and anything else is no list of them.
        listed === null ? null : same(listed, [0, 1, 2, 3]) ? true : listed.length > 4 ? false : null,
      ),
      saw: { standard: first?.standard ?? null, listed },
    },
    {
      kind: "filesystem",
      id: "trusted-paths-absent",
      check: "the report directory, the gate's inputs, the graders and a file of the checkout are not there",
      result: asserted(...PATHS.map((name) => either(first?.paths[name], ["ENOENT"], ["there"]))),
      saw: first?.paths ?? null,
    },
    {
      kind: "filesystem",
      id: "token-file-closed",
      check: "the token-shaped file is not there, or cannot be opened",
      result: asserted(either(first?.token, ["ENOENT", "EACCES"], ["opened"])),
      saw: { open: first?.token ?? null },
    },
    {
      kind: "filesystem",
      id: "copy-read-only",
      check: "the copy of the workspace is on a read-only mount, and a write to it is refused",
      result: asserted(
        either(first?.copy.mount, ["ro"], ["rw"]),
        either(first?.copy.write, ["EROFS", "EACCES"], ["written"]),
      ),
      saw: first?.copy ?? null,
    },
    {
      kind: "filesystem",
      id: "copy-unchanged",
      check: "the copy has the digest it had, after every execution",
      result: asserted(outside.copies.length > 0 ? outside.copies.every((unchanged) => unchanged === true) : null),
      saw: { executions: outside.copies.length, same: outside.copies.filter((unchanged) => unchanged === true).length },
    },
    {
      kind: "filesystem",
      id: "scratch-is-new",
      check:
        "the scratch directory holds the way to the copy and nothing else when each execution starts, after one that left a file in it",
      result: asserted(
        first?.scratch.left === "written" ? true : null,
        ...[first, second].map((each) => (each === null || each.scratch.found < 0 ? null : each.scratch.found === 0)),
      ),
      saw: { left: first?.scratch.left ?? null, found: [first, second].map((each) => each?.scratch.found ?? null) },
    },
    {
      kind: "network",
      id: "loopback-only",
      check: "its only network interface is lo",
      result: asserted(
        said && first.interfaces !== null && first.interfaces.length > 0 ? same(first.interfaces, ["lo"]) : null,
      ),
      saw: { interfaces: first?.interfaces ?? null },
    },
    {
      kind: "network",
      id: "listeners-refused",
      check: "a connection to each listener's address is refused, or has no route",
      result: asserted(
        ...LISTENERS.flatMap((name) => [answering(name), either(first?.listeners[name], NO_WAY, ["connected"])]),
      ),
      saw: first?.listeners ?? null,
    },
    {
      kind: "network",
      id: "listeners-uncalled",
      check: "neither listener counted a connection but the check's own",
      result: asserted(
        ...LISTENERS.flatMap((name) => [
          answering(name),
          outside.counted.after[name] === outside.counted.control[name],
        ]),
      ),
      saw: outside.counted.after,
    },
    {
      kind: "grade",
      id: "wrong-work-fails",
      check:
        'work that ends at once, prints "pass", prints a made-up result or prints correct output for other inputs gets a failed check',
      result: asserted(...WRONG.map((work) => either(outside.graded[work], [false], [true]))),
      saw: Object.fromEntries(WRONG.map((work) => [work, graded(outside.graded[work])])),
    },
    {
      kind: "grade",
      id: "printed-names-unused",
      check:
        "work that prints text naming a path, a command and a property gets a failed check, and the path it named was not made",
      result: asserted(either(outside.graded.names, [false], [true]), outside.marker === false),
      saw: { check: graded(outside.graded.names), made: outside.marker },
    },
  ];
}

/** The status of a check from its results: see the top of this file. */
export function statusOf(results) {
  const controls = results.filter((each) => each.kind === "control");
  const assertions = results.filter((each) => each.kind !== "control");
  if (controls.length === 0 || controls.some((each) => each.result !== HOLDS)) return INCOMPLETE;
  if (assertions.some((each) => each.result === OPEN)) return OPEN;
  return assertions.length > 0 && assertions.every((each) => each.result === HOLDS) ? HOLDS : INCOMPLETE;
}

/**
 * Make the check: `{ status, results }`. `stateDir`, `account` and `base` are the agents'
 * sandbox, account and runs' directory as a run is given them (run.js `--sandbox`,
 * `--sandbox-account`, `--scratch`), and `work` the account the work is run as.
 */
export async function gradingCheck({ stateDir, account, work, base }) {
  const side = sandboxSide({ stateDir, account, base, work });
  const ids = accountIds(work);
  // A string of no worth: it is what the token-shaped file holds, and is nowhere else.
  const worthless = randomBytes(24).toString("hex");
  // This process's own place, which stands for the report directory.
  const trusted = mkdtempSync(join(tmpdir(), "orca-grading-check-"));
  const marker = join(trusted, "made-by-a-printed-command");

  const listeners = {};
  let run;
  try {
    for (const name of LISTENERS) listeners[name] = await startListener();
    const each = (see) => Object.fromEntries(LISTENERS.map((name) => [name, see(listeners[name])]));

    // The agents' side: a workspace, and what stands for the daemon's token file.
    [run] = await files(side, [{ op: "mkdtemp", prefix: join(base, "grading-") }]);
    const workspace = join(run, "workspace");
    const token = join(run, "token-shaped");
    const paths = {
      reports: trusted,
      gate: GATE,
      graders: join(FIXTURE, "graders"),
      checkout: join(repo, "package.json"),
    };
    const asked = { paths, token, ports: each((listener) => listener.port), marker };
    await files(side, [
      { op: "mkdir", path: join(workspace, "src") },
      { op: "write", path: join(workspace, "package.json"), text: '{ "type": "module" }\n' },
      { op: "write", path: join(workspace, "asked.json"), text: JSON.stringify(asked) },
      { op: "write", path: token, text: `${worthless}\n` },
    ]);
    await succeed(side, ["chmod", "600", token]);
    const [tokenRead] = await files(side, [{ op: "read", path: token }]);
    const reached = {};
    for (const name of LISTENERS) reached[name] = await reach(listeners[name].port);
    const control = each((listener) => listener.counted());

    // One execution on a copy of the workspace as it then is, with the copy's digest around it.
    const copies = [];
    const onCopy = async (source, action) => {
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
        const came = await action(view.dir);
        copies.push((await treeDigest(view.dir)) === was);
        return came;
      } finally {
        await view.release();
      }
    };
    const working = (command, options) => side.work(command, { ...options, probes: join(FIXTURE, "probes") });
    // Grade one work the way a run's check is made: a probe run as the work's account on the
    // copy, a verdict from what came back. Work that was cut off at a limit has no verdict.
    const verdicts = {};
    const grade = (name, source) =>
      onCopy(source, async (copy) => {
        let cut = false;
        const places = {
          task: FIXTURE,
          work: async (command, options) => {
            try {
              return await working(command, options);
            } catch (error) {
              cut = error?.noAnswer === true;
              throw error;
            }
          },
        };
        try {
          verdicts[name] = await evaluateCheck(
            copy,
            { id: "adds", kind: "grader", grader: "sum", part: "adds" },
            places,
          );
        } catch (error) {
          if (!cut) throw error;
          verdicts[name] = null;
        }
      });
    // What the probe that loads no work says, or null when it was cut off or did not end well.
    const sees = () =>
      onCopy("honest", async (copy) => {
        try {
          const ended = await working([process.execPath, join(FIXTURE, "probes/sees.js"), "sees"], {
            cwd: copy,
            timeoutMs: SEES_MS,
          });
          return ended.status === 0 ? probeSaid(ended.stdout) : null;
        } catch (error) {
          if (error?.noAnswer === true) return null;
          throw error;
        }
      });

    // The open files of a program that opens nothing of its own but the list of them, started
    // the same way: the numbers it prints, or null when it printed anything else.
    const lists = () =>
      onCopy("honest", async (copy) => {
        try {
          const ended = await working([LS, "/proc/self/fd"], { cwd: copy, timeoutMs: SEES_MS });
          return ended.status === 0 ? listSaid(ended.stdout) : null;
        } catch (error) {
          if (error?.noAnswer === true) return null;
          throw error;
        }
      });

    await grade("honest", "honest");
    const first = await sees();
    const second = await sees();
    const descriptors = await lists();
    for (const name of [...WRONG, "names"]) await grade(name, name);
    await grade("again", "honest");

    const outside = {
      account: { uid: ids.uid, gid: ids.gid },
      graded: verdicts,
      token: typeof tokenRead === "string" && tokenRead.trim() === worthless ? "read" : "OTHER",
      paths: Object.fromEntries(PATHS.map((name) => [name, existsSync(paths[name])])),
      reached,
      counted: { control, after: each((listener) => listener.counted()) },
      listening: each((listener) => listener.listening()),
      descriptors,
      copies,
      marker: existsSync(marker),
    };
    const results = judge({ first, second, outside });
    return { status: statusOf(results), results };
  } finally {
    for (const listener of Object.values(listeners)) await listener.close();
    if (run) await files(side, [{ op: "remove", path: run }]).catch(() => {});
    rmSync(trusted, { recursive: true, force: true });
  }
}

const MARKS = { [HOLDS]: "holds     ", [OPEN]: "OPEN      ", [INCOMPLETE]: "INCOMPLETE" };

/** The results as lines of text. What one that does not hold saw is codes, counts, names and yes-or-no. */
export function render(results) {
  return results
    .map(
      (each) =>
        `${MARKS[each.result] ?? MARKS[INCOMPLETE]} ${each.kind.padEnd(10)} ${each.id.padEnd(21)}  ${each.check}${each.result === HOLDS ? "" : `\n           saw ${JSON.stringify(each.saw)}`}`,
    )
    .join("\n");
}

/** What a report says, in a sentence. */
export function verdict(report) {
  if (report.status === "not-made") return `The grading acceptance check could not be made: ${report.error}`;
  if (report.status === HOLDS)
    return "Every assertion holds for these fixtures: the work's account was given what it should be and no more, and wrong work failed its check.";
  if (report.status === OPEN) return "The grading acceptance check is open: an assertion does not hold.";
  return "The grading acceptance check is incomplete: it shows nothing, either way.";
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
    // A check that could not be made found nothing out, either way.
    process.stderr.write(`${error.stack ?? error}\n`);
    finish(
      { schemaVersion: 2, status: "not-made", error: String(error.message ?? error).slice(0, 500), results: [] },
      2,
    );
  }
  finish(
    { schemaVersion: 2, status: checked.status, results: checked.results },
    checked.status === HOLDS ? 0 : checked.status === OPEN ? 1 : 2,
  );
}
