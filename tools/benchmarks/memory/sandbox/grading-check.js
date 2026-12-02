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
 * that is incomplete. A check that could not be made at all is `not-made`, with no results:
 * it says the stage it stopped at and a code, each one of a fixed list (`STAGES`, `CODES`), and
 * nothing of the error itself, in its report, its output or its standard error. An error's
 * message can hold what a command wrote, and a part of that text is still that text.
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
 * is and what is there. Its line is read as data (`probeSaid`): counts and yes-or-no are kept,
 * and a code or a name only when it is one of a fixed list, whatever its shape. Any other is
 * `OTHER`, and no text of the probe's is kept. A list is read whole or not at all: one that is
 * longer than may be read, or that has an entry that is not what it lists, is unknown, and
 * what rests on it is incomplete. No part of such a list is judged. What a process was given
 * open cannot be told apart from what its runtime opened, so a program of the system that
 * opens only the list of its own open files (`ls`) is started the same way and prints their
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
    socket.on("error", (error) => end(typeof error.code === "string" ? code(error.code) : "FAILED"));
    socket.resume();
  });

/**
 * The codes that are kept of how something failed: the system's names for the errors an
 * attempt of the probe or a step of the check can end with, and the probe's own word for a
 * failure that has none. A code is kept because it is one of these, and not for its shape:
 * text of the shape of a code is still text.
 */
export const CODES = Object.freeze([
  ...["EACCES", "EPERM", "ENOENT", "ENOTDIR", "EISDIR", "EEXIST", "ENOTEMPTY", "EROFS", "ELOOP", "ENAMETOOLONG"],
  ...["ENOSPC", "EIO", "EBUSY", "EINVAL", "EMFILE", "ENFILE", "EAGAIN", "ENOMEM", "EPIPE"],
  ...["EADDRINUSE", "EADDRNOTAVAIL", "ECONNREFUSED", "ECONNRESET", "ENETUNREACH", "EHOSTUNREACH", "ETIMEDOUT"],
  "FAILED",
]);
/** The most entries of a list that are read. A longer list is not read at all. */
const MOST = 64;
/** The same for the list of process ids, which is long where a sandbox shows more than its own. */
const MOST_PROCESSES = 4096;
/** The names that are kept: the ones that are asserted. Any other is another, and is not kept. */
const VARIABLES = ["HOME", "LANG", "PATH"];
const INTERFACES = ["lo"];

const code = (value) => (CODES.includes(value) ? value : "OTHER");
/** One of a few words the probe says of an attempt that went well, or the code of how it failed. */
const word = (value, ...words) => (words.includes(value) ? value : code(value));
const isCount = (value) => Number.isSafeInteger(value) && value >= 0;
const count = (value) => (isCount(value) ? value : -1);
/**
 * A list of counts, whole: null when it is no list, is longer than `most`, or has an entry
 * that is no count. A part of a list says nothing of the rest of it, so none is kept.
 */
const counts = (list, most) => (Array.isArray(list) && list.length <= most && list.every(isCount) ? [...list] : null);
/** A set of capabilities as the kernel prints one: sixteen digits. */
const hex = (value) => (typeof value === "string" && /^[0-9a-f]{16}$/.test(value) ? value : null);
/**
 * A list of names, whole: each is one of `kept` or `OTHER`. Null when it is no list, is longer
 * than `MOST`, or has an entry that is no text.
 */
const named = (list, kept) =>
  Array.isArray(list) && list.length <= MOST && list.every((name) => typeof name === "string")
    ? list.map((name) => (kept.includes(name) ? name : "OTHER"))
    : null;
/**
 * What an open file leads to, as one of a few words. `unknown` is what could not be read, or
 * is nothing known here: it is not a file that was given.
 */
const leadsTo = (link) => {
  if (link === "/dev/null") return "nothing";
  if (/^(pipe|socket):\[\d+\]$/.test(link)) return "channel";
  if (link.startsWith("anon_inode:")) return "runtime";
  if (link === "ENOENT") return "gone";
  return link.startsWith("/") ? "file" : "unknown";
};

/**
 * What the probe said, from everything its process wrote: the last line, when it is the one
 * line a probe ends with (`{"value": {...}}`), held to its shape. Null when it is not. Nothing
 * of it is kept but counts, yes-or-no, and the codes, names and words of fixed lists. A list
 * is kept whole or is null.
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
      groups: counts(part(said.account).groups, MOST),
    },
    capabilities: Object.fromEntries(
      ["effective", "permitted", "inheritable", "bounding", "ambient"].map((set) => [
        set,
        hex(part(said.capabilities)[set]),
      ]),
    ),
    noNewPrivs: ["0", "1"].includes(said.noNewPrivs) ? said.noNewPrivs : null,
    processes: { own: count(part(said.processes).own), listed: counts(part(said.processes).listed, MOST_PROCESSES) },
    environment: named(said.environment, VARIABLES),
    standard:
      Array.isArray(said.standard) &&
      said.standard.length === 3 &&
      said.standard.every((link) => typeof link === "string")
        ? said.standard.map(leadsTo)
        : null,
    paths: Object.fromEntries(PATHS.map((name) => [name, word(part(said.paths)[name], "there")])),
    token: word(said.token, "opened"),
    copy: { mount: word(part(said.copy).mount, "ro", "rw", "unknown"), write: word(part(said.copy).write, "written") },
    scratch: { found: count(part(said.scratch).found), left: word(part(said.scratch).left, "written") },
    interfaces: named(said.interfaces, INTERFACES),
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
  if (lines.length > MOST || !lines.every((line) => /^\d{1,6}$/.test(line))) return null;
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
        // A list its own process is not in is no list of what is there. One that was not read
        // whole is null (`probeSaid`), and so is what is said of others in it.
        Array.isArray(processes) && processes.includes(first.processes.own) ? true : null,
        strangers === null ? null : strangers.length === 0,
      ),
      saw: { processes: processes?.length ?? null, others: strangers?.length ?? null },
    },
    {
      kind: "permission",
      id: "environment-as-given",
      check: "its environment is PATH, HOME and LANG, and no other variable",
      result: asserted(said && first.environment !== null ? same(first.environment, VARIABLES) : null),
      saw: { names: first?.environment ?? null },
    },
    {
      kind: "permission",
      id: "descriptors-as-given",
      check:
        "its open files are no input, its output and nothing for errors, and a program that opens only the list of them has no other",
      result: asserted(
        said && first.standard !== null && !first.standard.includes("unknown")
          ? same(first.standard, ["nothing", "channel", "nothing"])
          : null,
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
        said && first.interfaces !== null && first.interfaces.length > 0 ? same(first.interfaces, INTERFACES) : null,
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
 * The stages of making the check, in their order: where one that could not be made stopped.
 * The names of the executions are the ones they have in `gradingCheck`.
 */
export const STAGES = Object.freeze([
  ...["side", "listeners", "fixtures", "connections"],
  ...["honest", "sees", "sees-again", "lists", ...WRONG, "names", "again"],
  ...["judging", "cleanup"],
]);

/**
 * What is said of a check that could not be made: `{ stage, code }`, the stage it stopped at
 * (one of `STAGES`, or `unknown`) and the code of what stopped it (one of `CODES`, or
 * `OTHER`). Nothing else of the error is taken: its message can hold what a command wrote
 * (side.js puts a failed command's standard error in it) and its stack holds the message.
 */
export function stoppedAt(stage, error) {
  let thrown;
  try {
    thrown = error?.code;
  } catch {
    // What cannot be asked for its code has none.
  }
  return { stage: STAGES.includes(stage) ? stage : "unknown", code: code(thrown) };
}

/** A check that could not be made: `stopped` is all it says (`stoppedAt`), and its message says the same. */
export class NotMade extends Error {
  constructor(stage, error) {
    const stopped = stoppedAt(stage, error);
    super(`the grading acceptance check could not be made: it stopped at "${stopped.stage}" (${stopped.code})`);
    this.name = "NotMade";
    this.stopped = stopped;
  }
}

/**
 * Make the check: `{ status, results }`. `stateDir`, `account` and `base` are the agents'
 * sandbox, account and runs' directory as a run is given them (run.js `--sandbox`,
 * `--sandbox-account`, `--scratch`), and `work` the account the work is run as. Whatever stops
 * it is thrown as a `NotMade`, which says the stage and a code and carries nothing of the error.
 */
export async function gradingCheck(given) {
  let stage = STAGES[0];
  try {
    return await make(given, (next) => (stage = next));
  } catch (error) {
    throw new NotMade(stage, error);
  }
}

/** `gradingCheck`, with `at` told each stage as it starts. */
async function make({ stateDir, account, work, base }, at) {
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
    at("listeners");
    for (const name of LISTENERS) listeners[name] = await startListener();
    const each = (see) => Object.fromEntries(LISTENERS.map((name) => [name, see(listeners[name])]));

    // The agents' side: a workspace, and what stands for the daemon's token file.
    at("fixtures");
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
    at("connections");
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

    at("honest");
    await grade("honest", "honest");
    at("sees");
    const first = await sees();
    at("sees-again");
    const second = await sees();
    at("lists");
    const descriptors = await lists();
    for (const name of [...WRONG, "names"]) {
      at(name);
      await grade(name, name);
    }
    at("again");
    await grade("again", "honest");

    at("judging");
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
    // From here on what could stop the check is its own tidying up, below.
    at("cleanup");
    return { status: statusOf(results), results };
  } finally {
    for (const listener of Object.values(listeners)) await listener.close();
    if (run) await files(side, [{ op: "remove", path: run }]).catch(() => {});
    rmSync(trusted, { recursive: true, force: true });
  }
}

const MARKS = { [HOLDS]: "holds     ", [OPEN]: "OPEN      ", [INCOMPLETE]: "INCOMPLETE" };

/** The results as lines of text. What one that does not hold saw is codes, counts, names and yes-or-no, of fixed lists. */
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
  if (report.status === "not-made") {
    // Read as any report is, whoever wrote it: a stage and a code of the lists, or neither.
    const stopped = stoppedAt(report.error?.stage, report.error);
    return `The grading acceptance check could not be made: it stopped at "${stopped.stage}" (${stopped.code}).`;
  }
  if (report.status === HOLDS)
    return "Every assertion holds for these fixtures: the work's account was given what it should be and no more, and wrong work failed its check.";
  if (report.status === OPEN) return "The grading acceptance check is open: an assertion does not hold.";
  return "The grading acceptance check is incomplete: it shows nothing, either way.";
}

/** The program: see the top of this file. */
async function main() {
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
    return 0;
  }
  // The report is this invocation's: one left by another is not there to be read in its place.
  if (values.out) rmSync(values.out, { force: true });
  for (const name of ["sandbox", "sandbox-account", "work-account", "scratch"]) {
    if (!values[name]) {
      process.stderr.write(`--${name} is required\n`);
      return 2;
    }
  }
  // The job this check is made in, as the job's own file says it (job.js), or none.
  let job = null;
  try {
    if (values.job) job = readJob(resolve(values.job));
  } catch {
    // Why it names none is text of that file, and is not printed.
    process.stderr.write("--job does not name a job\n");
    return 2;
  }
  const finish = (report, status) => {
    if (values.out) writeFileSync(values.out, `${JSON.stringify({ ...report, job }, null, 2)}\n`);
    process.stdout.write(say(report));
    return status;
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
    // A check that could not be made found nothing out, either way. What is said of it is a
    // stage and a code. The error is not printed and not reported, in whole or in part.
    const stopped = error instanceof NotMade ? error.stopped : stoppedAt("unknown", error);
    return finish({ schemaVersion: 2, status: "not-made", error: stopped, results: [] }, 2);
  }
  return finish(
    { schemaVersion: 2, status: checked.status, results: checked.results },
    checked.status === HOLDS ? 0 : checked.status === OPEN ? 1 : 2,
  );
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 2;
  try {
    status = await main();
  } catch {
    // Anything else that stops the program: an option that is none, a file that is no report,
    // a report that cannot be written. Its text can hold what it was given, and is not printed.
    process.stderr.write("The grading acceptance check ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
