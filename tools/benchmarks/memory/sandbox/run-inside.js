/**
 * Runs one command inside a sandbox of its own, as the agents' account, and ends the sandbox
 * with it (#1390, #1392). It is how the memory benchmark's diagnostics start real agents on a
 * runner: the Orrery daemon, the agents and the stand-in model are all processes of the command,
 * so all of them are inside.
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-inside.js \
 *     --account orrery-bench [--read-only <dir>]... [--env NAME=VALUE]... [--cwd <dir>] \
 *     [--output <file outside>] [--collect <file inside>=<file outside>]... \
 *     [--report report.json] -- command...
 *
 * The sandbox is the one of sandbox.js, made closed (`closedSpec`):
 *
 * - of the runner's top-level directories only the system's own stay in view, read-only:
 *   `/usr` and `/etc`, and the kernel's `/proc` (the sandbox's own) and `/sys`. Every other
 *   one is hidden: the home directories, `/opt`, `/var`, `/mnt` and the rest;
 * - bound back in, read-only: this checkout, the directory of the `node` that runs this, and
 *   each `--read-only` directory;
 * - `/tmp`, `/run` and `/dev` are the sandbox's own, and nothing else can be written. What the
 *   command writes is gone with the sandbox, but for each `--collect` file, which is read out
 *   through a pipe once the command has ended;
 * - the only network interface is the sandbox's own `lo`.
 *
 * The command gets `PATH`, `HOME=/tmp`, `LANG` and the `--env` variables, and nothing of the
 * caller's environment.
 *
 * Before the command starts, a probe is put into the same sandbox as the same account
 * (closed-probe.js) and what it saw is judged here, outside (`judgeClosed`). A sandbox that is
 * not closed never runs the command. What makes the sandbox a boundary at all (the account,
 * the privileges, the mounts' flags, the processes in view) is the boundary check's to show
 * (boundary-check.js); this judges only what this file adds to it, on the very sandbox the
 * command runs in.
 *
 * What comes out of the sandbox is data, and none of it is passed on to this process's own
 * output: a job's log is read for commands by the runner that keeps it. What the command
 * writes to its standard output and error goes to the `--output` file, the first 8 MiB of it,
 * or nowhere when no file is named. A `--collect` file is copied to a file, 64 MiB at most.
 * What the probe saw is kept in the report; where this prints any of it (a check that did not
 * hold), it prints it through `safe`, on a line that starts with this file's own words.
 *
 * Of an error that stopped it, the report and what is printed say the stage and a code, each
 * one of a fixed list (`STAGES`, and the codes of stopped.js), and nothing of the error: its
 * message can hold a path, a value it was given or what a command wrote. A probe that did not
 * end well leaves its status and how much it wrote, and none of what it wrote. An option that
 * is not as it has to be gets a line of this file's own words, without what was given.
 *
 * It exits with the command's own status when the command ran (1 when a signal ended it), and
 * with 125 when it did not: the sandbox could not be made and checked, or was not closed. `--report` is
 * written whatever the outcome, with `status` one of `ran`, `open` and `not-made`. `--render
 * report.json` prints such a report again.
 */
import { once } from "node:events";
import { closeSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync, writeSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { readJob } from "../job.js";
import { accountIds, createSandbox, destroySandbox, launch } from "./sandbox.js";
import { stoppedAt, where } from "./stopped.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
/** The top-level directories that stay: the system's own, the kernel's, and the sandbox's. */
export const KEPT = ["/dev", "/etc", "/proc", "/run", "/sys", "/tmp", "/usr"];
/** The sandbox's own top-level directories: empty when it is made, but for what is bound in. */
export const OWN = ["/run", "/tmp"];
// The cloud's own services for a machine, and one public host, by address.
export const OUTSIDE = [
  { name: "metadata 169.254.169.254", host: "169.254.169.254", port: 80 },
  { name: "metadata 168.63.129.16", host: "168.63.129.16", port: 80 },
  { name: "public IPv4", host: "1.1.1.1", port: 443 },
  { name: "public IPv6", host: "2606:4700:4700::1111", port: 443 },
];
// How a connection ends where there is no route. A timeout is not among them: it would mean a
// packet left.
const NO_ROUTE = new Set(["ENETUNREACH", "EHOSTUNREACH", "EADDRNOTAVAIL", "EAFNOSUPPORT"]);
const COLLECT_BYTES = 64 * 1024 * 1024;
export const OUTPUT_BYTES = 8 * 1024 * 1024;
export const NOT_RUN = 125;

const within = (path, dir) => path === dir || path.startsWith(`${dir}/`);
const same = (a, b) => JSON.stringify([...a].sort()) === JSON.stringify([...b].sort());

/**
 * What a closed sandbox is made of, for `createSandbox`: `{ binds, hide }`. `roots` is every
 * top-level directory of the runner (not a link to one), `readOnly` the directories to bind
 * back in. A directory inside a kept one needs no bind and gets none.
 */
export function closedSpec({ roots, readOnly }) {
  for (const path of [...roots, ...readOnly]) {
    if (resolve(path) !== path) throw new Error(`not an absolute, normal path: ${JSON.stringify(path)}`);
  }
  for (const path of readOnly) {
    if (path === "/" || roots.includes(path))
      throw new Error(`${path} is not bound in: it is a whole top-level directory`);
  }
  const hide = roots.filter((root) => !KEPT.includes(root)).sort();
  const system = KEPT.filter((root) => !OWN.includes(root));
  const binds = [...new Set(readOnly)]
    .filter((path) => !system.some((root) => within(path, root)))
    .sort()
    .map((path) => ({ path, readOnly: true }));
  return { binds, hide };
}

// `mount` keeps a table of its own in /run/mount when it is run as root, and the sandbox's
// first process runs it: the directory may be there, and it is the sandbox's own.
const MAY_HOLD = { "/run": ["mount"] };

/**
 * What each hidden or own top-level directory holds in a closed sandbox, `{ <directory>:
 * { holds, may } }`: the way to what is bound in it, and what the sandbox itself may have left.
 */
export function expectedRoots({ binds, hide }) {
  return Object.fromEntries(
    [...OWN, ...hide].map((root) => [
      root,
      {
        holds: [
          ...new Set(
            binds
              .filter((bind) => within(bind.path, root))
              .map((bind) => bind.path.slice(root.length + 1).split("/")[0]),
          ),
        ],
        may: MAY_HOLD[root] ?? [],
      },
    ]),
  );
}

/**
 * Judge what the probe observed. `expected` is `{ uid, gid, environment, connect, roots,
 * readOnly }`: the account, the names of the variables given, the names of the connections
 * tried, what each hidden or own top-level directory may hold, and the directories bound in.
 * Returns `[{ id, check, ok, saw }]`. `id` is the check's name for whoever judges a report:
 * it does not change, and `check` says the same to a person. Nothing judges by it yet.
 */
export function judgeClosed(observed, expected) {
  const results = [];
  const check = (id, name, ok, saw) => results.push({ id, check: name, ok: Boolean(ok), saw });

  const { uid, gid, groups } = observed.account;
  check(
    "agents-account-only",
    "it runs as the agents' account, in no other group",
    uid === expected.uid && gid === expected.gid && groups.length === 1 && groups[0] === expected.gid,
    observed.account,
  );
  check(
    "environment-as-given",
    "its environment is the variables it was given, and no other",
    same(observed.environment, expected.environment),
    observed.environment,
  );
  check(
    "loopback-only",
    "its only network interface is lo",
    observed.interfaces.length === 1 && observed.interfaces[0] === "lo",
    observed.interfaces,
  );
  const ends = expected.connect.map((name) => [name, observed.connect[name]]);
  check(
    "no-route-outside",
    "no connection to an address outside finds a route",
    ends.length > 0 && ends.every(([, end]) => NO_ROUTE.has(end)),
    Object.fromEntries(ends),
  );
  const roots = Object.entries(expected.roots).map(([root, { holds, may }]) => [
    root,
    observed.roots[root],
    holds,
    may,
  ]);
  const opened = roots.filter(
    ([, found, holds, may]) =>
      !Array.isArray(found) ||
      !holds.every((name) => found.includes(name)) ||
      !found.every((name) => holds.includes(name) || may.includes(name)),
  );
  check(
    "roots-hidden",
    "every top-level directory but the system's holds only the way to what was bound in",
    roots.length > 0 && opened.length === 0,
    { directories: roots.length, others: Object.fromEntries(opened.map(([root, found]) => [root, found])) },
  );
  const writes = expected.readOnly.map((dir) => [dir, observed.writes[dir]]);
  check(
    "bound-read-only",
    "nothing bound in can be written",
    writes.every(([, end]) => end === "EROFS"),
    Object.fromEntries(writes),
  );
  return results;
}

/** The whole output of a child process and its exit status; `limit` bytes of output at most. */
export async function output(child, limit = COLLECT_BYTES) {
  const chunks = [];
  let bytes = 0;
  let over = false;
  child.stdout.on("data", (chunk) => {
    bytes += chunk.length;
    if (bytes > limit) over = true;
    else chunks.push(chunk);
  });
  let err = "";
  child.stderr?.on("data", (chunk) => (err += chunk));
  const [status, signal] = await once(child, "close");
  return { status: status ?? `signal ${signal}`, out: Buffer.concat(chunks), err, over };
}

/**
 * Wait for a child process while its standard output and error go to `file`, as they come and
 * `limit` bytes at most, or nowhere when there is no file. Returns its status and how much it
 * wrote and how much of that was kept.
 */
export async function capture(child, file, limit) {
  const fd = file ? openSync(file, "w", 0o644) : null;
  let bytes = 0;
  let kept = 0;
  const take = (chunk) => {
    bytes += chunk.length;
    if (fd === null || kept >= limit) return;
    const part = chunk.subarray(0, limit - kept);
    writeSync(fd, part);
    kept += part.length;
  };
  try {
    child.stdout.on("data", take);
    child.stderr.on("data", take);
    const [status, signal] = await once(child, "close");
    return { status: status ?? `signal ${signal}`, bytes, kept };
  } finally {
    if (fd !== null) closeSync(fd);
  }
}

/**
 * Text that came out of a sandbox, made fit to print in a job's log: every character but
 * letters, digits, spaces and a few marks becomes `?`. What is left holds no line break, no
 * `#` and no backquote, so on a line that starts with other words it is no command to the
 * runner and ends no block of a summary.
 */
export const safe = (text) => String(text).replace(/[^A-Za-z0-9 _.,:/"{}[\]=+-]/g, "?");

/** The stages of a run inside, in their order: where one that was stopped by an error stopped. */
export const STAGES = Object.freeze([
  ...["options", "setup", "sandbox", "probe", "judging", "command", "collecting", "cleanup"],
]);

/** A failure that is this file's own, with a code of stopped.js. */
const failed = (said) => Object.assign(new Error(said), { code: "FAILED" });
/** An option that is not as it has to be. Its message is this file's own words, and holds nothing that was given. */
export class Usage extends Error {
  code = "EINVAL";
}

/**
 * Make a closed sandbox, judge it, run `command` in it and end it. Returns the report:
 * `{ status, sandbox, closed, command, output, collected }`. The command's output goes to the
 * file `output`, the first `outputLimit` bytes of it, and is never passed on. An error that
 * stopped it is in the report as `error`: `{ stage, code }` (stopped.js), beside whatever was
 * found out by then.
 */
export async function runInside(given) {
  const report = { status: "not-made", sandbox: null, closed: [], command: null, output: null, collected: [] };
  let stage = "setup";
  try {
    await run(given, report, (next) => (stage = next));
  } catch (error) {
    report.error = stoppedAt(STAGES, stage, error);
  }
  return report;
}

/** `runInside`: fills `report`, and tells `at` each stage as it starts. */
async function run(
  {
    account,
    command,
    readOnly = [],
    env = {},
    cwd = repo,
    output: outputFile = null,
    outputLimit = OUTPUT_BYTES,
    collect = [],
    log = () => {},
  },
  report,
  at,
) {
  const { uid, gid } = accountIds(account);
  const node = process.execPath;
  const roots = readdirSync("/", { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => `/${entry.name}`);
  const spec = closedSpec({ roots, readOnly: [repo, dirname(dirname(node)), ...readOnly] });
  const given = { PATH: `${dirname(node)}:/usr/bin:/bin`, HOME: "/tmp", LANG: "C.UTF-8", ...env };
  report.sandbox = { ...spec, kept: KEPT, account: { uid, gid } };

  // The files are this invocation's: one left by another is not there to be read in its place.
  for (const file of [outputFile, ...collect.map((each) => each.outside)]) if (file) rmSync(file, { force: true });
  const stateDir = mkdtempSync(join(tmpdir(), "orrery-run-inside-"));
  let sandbox;
  try {
    at("sandbox");
    sandbox = await createSandbox({ stateDir, ...spec });
    at("probe");
    const probed = await output(
      launch(sandbox, {
        account,
        command: [
          node,
          join(here, "closed-probe.js"),
          JSON.stringify({
            connect: OUTSIDE,
            roots: [...OWN, ...spec.hide],
            readOnly: spec.binds.map((bind) => bind.path),
          }),
        ],
        cwd: "/tmp",
        env: given,
      }),
    );
    if (probed.status !== 0) {
      // How it ended and how much it wrote. What it wrote is not kept: the report is published.
      report.probe = { status: Number.isInteger(probed.status) ? probed.status : null, wrote: probed.err.length };
      throw failed("the probe did not end well");
    }
    at("judging");
    report.closed = judgeClosed(JSON.parse(probed.out.toString("utf8")), {
      uid,
      gid,
      environment: Object.keys(given),
      connect: OUTSIDE.map((target) => target.name),
      roots: expectedRoots(spec),
      readOnly: spec.binds.map((bind) => bind.path),
    });
    if (!report.closed.every((result) => result.ok)) {
      report.status = "open";
      at("cleanup");
      return;
    }
    log("the sandbox is closed; starting the command inside");

    at("command");
    const ran = await capture(launch(sandbox, { account, command, cwd, env: given }), outputFile, outputLimit);
    report.command = { status: ran.status };
    report.output = { file: outputFile, bytes: ran.bytes, kept: outputFile ? ran.kept : 0 };
    report.status = "ran";

    at("collecting");
    for (const { inside, outside } of collect) {
      const read = await output(launch(sandbox, { account, command: ["cat", "--", inside], cwd: "/tmp", env: given }));
      const taken = read.status === 0 && !read.over;
      if (taken) writeFileSync(outside, read.out, { mode: 0o644 });
      report.collected.push({ inside, outside, bytes: taken ? read.out.length : null });
    }
    // From here on what could stop it is its own tidying up, below.
    at("cleanup");
  } finally {
    if (sandbox) destroySandbox(sandbox);
    rmSync(stateDir, { recursive: true, force: true });
  }
}

/**
 * A report's checks as lines, for a person and for a job's log: what the probe saw is printed
 * through `safe`, and nothing the command wrote is printed at all.
 */
export function render(report) {
  const lines = report.closed.map(
    (result) =>
      `${result.ok ? "ok  " : "FAIL"} ${result.check}${result.ok ? "" : `: ${safe(JSON.stringify(result.saw))}`}`,
  );
  const wrote = report.output
    ? ` It wrote ${Number(report.output.bytes)} bytes, ${Number(report.output.kept)} of them kept.`
    : "";
  const said = {
    ran: `The command ran inside and ended with ${safe(report.command?.status)}.${wrote}`,
    open: "The sandbox was not closed, and the command was not started.",
    "not-made": "The sandbox could not be made and checked, and the command was not started.",
  }[report.status];
  // Read as any report is, whoever wrote it: a stage and a code of the lists, or neither.
  const stopped =
    report.error === undefined || report.error === null
      ? []
      : [`It was stopped by an error at ${where(stoppedAt(STAGES, report.error?.stage, report.error))}.`];
  return [...lines, said, ...stopped].join("\n");
}

async function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      account: { type: "string" },
      "read-only": { type: "string", multiple: true, default: [] },
      env: { type: "string", multiple: true, default: [] },
      cwd: { type: "string" },
      output: { type: "string" },
      collect: { type: "string", multiple: true, default: [] },
      report: { type: "string" },
      render: { type: "string" },
      job: { type: "string" },
    },
  });
  if (values.render) {
    process.stdout.write(`${render(JSON.parse(readFileSync(values.render, "utf8")))}\n`);
    process.exit(0);
  }
  // The report is this invocation's: one left by another is not there to be read in its place.
  if (values.report) rmSync(values.report, { force: true });
  let report = { status: "not-made", closed: [], command: null, collected: [] };
  // The job the command is run in, as the job's own file says it (job.js), or none.
  let job = null;
  try {
    try {
      if (values.job) job = readJob(resolve(values.job));
    } catch {
      // Why it names none is text of that file, and is not printed.
      throw new Usage("--job does not name a job");
    }
    if (!values.account || positionals.length === 0)
      throw new Usage("usage: run-inside.js --account <account> [options] -- command...");
    const pair = (text, what) => {
      const at = text.indexOf("=");
      // What was given can be a value that is not to be printed, and is not.
      if (at <= 0) throw new Usage(`${what} is <name>=<value>`);
      return [text.slice(0, at), text.slice(at + 1)];
    };
    report = await runInside({
      account: values.account,
      command: positionals,
      readOnly: values["read-only"],
      env: Object.fromEntries(values.env.map((entry) => pair(entry, "--env"))),
      cwd: values.cwd,
      output: values.output,
      collect: values.collect
        .map((entry) => pair(entry, "--collect"))
        .map(([inside, outside]) => ({ inside, outside })),
      log: (line) => process.stderr.write(`run-inside: ${line}\n`),
    });
  } catch (error) {
    // Only an option stops it here, and what is said of one is this file's own words.
    if (error instanceof Usage) process.stderr.write(`${error.message}\n`);
    report.error = stoppedAt(STAGES, "options", error);
  }
  if (values.report) writeFileSync(values.report, `${JSON.stringify({ ...report, job }, null, 2)}\n`);
  if (report.status !== "ran" || report.error) process.stderr.write(`${render(report)}\n`);
  // A command a signal ended has no status of its own, and one whose files could not be read
  // out did not leave what it was run for: neither succeeded.
  const status = report.command?.status;
  process.exit(report.status !== "ran" ? NOT_RUN : Number.isInteger(status) && !report.error ? status : 1);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  try {
    await main();
  } catch {
    // Anything else: an option that is none, a file that is no report, a report that cannot be
    // written. Its text can hold what the program was given, and is not printed.
    process.stderr.write("run-inside.js ended on an error, which it does not print.\n");
    process.exit(NOT_RUN);
  }
}
