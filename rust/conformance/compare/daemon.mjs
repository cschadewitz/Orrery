/** One daemon under comparison: started, asked, and everything it answered written down. */
import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { request } from "node:http";
import { request as requestTls } from "node:https";
import { createRequire } from "node:module";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { witness } from "../program.mjs";
import { watchedEnv } from "../starts.mjs";
import { besideInOrder } from "./beside.mjs";
import { letGo } from "./stores.mjs";
import { ranOutOfTime } from "./verdict.mjs";
import { homeEnv, inOrder, usageWritten } from "./workspace.mjs";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
export const CLI = join(ROOT, "packages/cli/dist/main.js");
const WebSocket = createRequire(join(ROOT, "packages/daemon/package.json"))("ws");
const WINDOWS = process.platform === "win32";
const READY_MS = 30_000;
const ANSWER_MS = 30_000;
/** How long a daemon that has said how it authenticates may still need until it handles signals. */
const TAKES_SIGNALS_MS = 200;
/** These answer once the run that they drive rests again, so as late as its work takes on this machine. */
const DRIVES = /^(inputs\.answer|runs\.resume)$/;
const DRIVEN_MS = 180_000;
/**
 * How many times longer than it says `until` waits. What comes late is no difference, and where all comes, as it
 * does in a play that passes, waiting longer costs nothing. A run that takes half a minute took a whole one on a
 * busy Windows machine.
 */
const SLACK = 3;

/**
 * Headers as a client understands them: in any order, their names in any case. Left out is when the answer
 * was sent, and how the connection marks its end: Node chunks what it is not told the length of, and
 * another server may count first. A wrong count is an error before this is reached.
 */
export function headersOf(raw) {
  const pairs = [];
  for (let i = 0; i < raw.length; i += 2) pairs.push([raw[i].toLowerCase(), raw[i + 1]]);
  return pairs
    .filter(([name]) => !["date", "transfer-encoding", "content-length"].includes(name))
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map((pair) => pair.join(": "));
}

/**
 * How `node …args` is started. Windows has no signals: a process there is only ever ended at once. What tells
 * a daemon to close is that its launcher is gone (packages/cli/src/launcher-watch.ts), as on a managed
 * server, so there `cmd.exe` starts each `serve`, and to end that is this system's SIGTERM.
 */
function launched(args, serves) {
  if (!WINDOWS || !serves) return [process.execPath, args, {}];
  const line = [process.execPath, ...args].map((arg) => `"${arg}"`).join(" ");
  return [process.env.ComSpec ?? "cmd.exe", ["/d", "/s", "/c", `"${line}"`], { windowsVerbatimArguments: true }];
}

/** The errors a start can end with that may be named: the system's and Node's own. No other word of the output is. */
const START_CODES =
  /\b(EACCES|EADDRINUSE|EADDRNOTAVAIL|EBUSY|ECONNREFUSED|ECONNRESET|EEXIST|EINVAL|EIO|EISDIR|EMFILE|ENOENT|ENOMEM|ENOSPC|ENOTDIR|ENOTEMPTY|EPERM|EPIPE|EROFS|ETIMEDOUT|ETXTBSY|UNKNOWN|ERR_DLOPEN_FAILED|ERR_MODULE_NOT_FOUND|MODULE_NOT_FOUND|STORE_LOCK_TIMEOUT)\b/g;

/** What is said of a start that is not proven: whose it was and how it went, and nothing that the program printed. */
function aboutStart({ pid, exitCode, signalCode }, { stdout, stderr }, since) {
  const codes = stderr.match(START_CODES) ?? [];
  return {
    launcher: pid,
    ended: exitCode ?? signalCode ?? false,
    listens: /listening on \S+/.test(stdout),
    notes: since.slice(-6).map(({ start, pid, parent, daemon }) => ({ start, pid, parent, daemon })),
    codes: [...new Set(codes)].slice(0, 6),
  };
}

/** A `serve` that was to be the Rust daemon's and was not: nothing it did says anything about the port. */
export class NotRust extends Error {}

/**
 * What a daemon finds out beside its other work: where such a line falls among the others, and whether the
 * process was still there to look at, is a matter of speed. So is when an agent that was told to end has not yet,
 * and how far the first of the consolidations made up for at a start is, once all of them were counted.
 */
const PROCESS_GONE = /the Claude Code this session runs is not one Orrery verified/;
const BESIDE = new RegExp(
  `${PROCESS_GONE.source}|hook \\S+ is not trusted |WARN {2}lifecycle observer failed|claude did not exit|` +
    "WARN {2}memory consolidation deferred requests to a later start",
);

/**
 * Every five seconds a daemon looks after continued runs, under a lock that it waits 100 ms for. On a busy
 * machine it finds that taken by its own work, says so once, and says when it is over.
 */
const LOOKED_LATER = /WARN {2}Continuation recovery could not run.*"STORE_LOCK_TIMEOUT"/;
const LOOKS_AGAIN = /Continuation recovery is running again/;
const withoutLateLooks = (lines) =>
  lines.some((line) => LOOKED_LATER.test(line))
    ? lines.filter((line) => !LOOKED_LATER.test(line) && !LOOKS_AGAIN.test(line))
    : lines;

/** What an answer says of a run whose agent asked in its turn: the agent goes on by itself, at its own speed. */
const GOES_ON = ["status", "waitingOn", "waitingSince", "waitingDetail"];

/**
 * Whether a command was refused because the daemon's own sweep was reading the list of admissions, which it does
 * soon after its start. Either daemon waits 100 ms for that lock, and a machine whose disk stands still for that
 * long says nothing about the daemon. Whoever asks again is served.
 */
const heldByItsOwnSweep = ({ body }) =>
  body?.error?.code === "STORE_LOCK_TIMEOUT" &&
  /[\\/]admission-retries[\\/]catalog\.lock$/.test(body.error.details?.path ?? "");

/**
 * What makes a note, a view or a coordinator's thread. Each is made in a millisecond of its own: they are listed by
 * it, and those of the same one by their random ids.
 */
const LISTED = /^(memory\.(add|supersede|accept)|ui\.views\.save|coordinator\.threads\.open)$/;

/** A line of a daemon's log, its fields as a value: one that was measured has a name to know it by. */
function logged(line) {
  const at = line.indexOf(" {");
  const fields = at < 0 ? undefined : readable(line.slice(at + 1));
  return fields === undefined || "text" in fields ? line : { line: line.slice(0, at), fields };
}

/** That a judge's session is ready is such a line too: it begins while the run goes on. A step's names its run. */
const JUDGE_READY = /Claude Code session ready (?!.*"runId")/;
/** So is what is said of the work that ended runs left on a remote: it is looked for every five seconds (#2606). */
const CLEAN_UP = /work left on a remote by ended runs/;
const isBeside = (line) => BESIDE.test(line) || JUDGE_READY.test(line) || CLEAN_UP.test(line);

/** What several runs say that one thing stops at once: which of them says it first is a matter of speed. */
const STOPPED_TOGETHER =
  /^\S+ (ERROR (agent\.update append failed|(Run admission|Request execution) requires recovery)|WARN {2}run stopped without writing to its log)/;

/**
 * `lines` with such lines, where they follow each other, in the order in which the log first names their runs. What
 * one run says keeps its own order.
 */
function stoppedInOrder(lines) {
  const runs = [...new Set(lines.map(({ fields }) => fields?.runId))];
  const together = ({ line }) => STOPPED_TOGETHER.test(line ?? "");
  const groups = [];
  for (const line of lines) {
    const last = groups.at(-1);
    if (last && together(line) && together(last[0])) last.push(line);
    else groups.push([line]);
  }
  return groups.flatMap((group) => group.sort((a, b) => runs.indexOf(a.fields?.runId) - runs.indexOf(b.fields?.runId)));
}

/**
 * Whether `line` says that a log holds a line that is not JSON, and the log holds none. Then it was read while
 * the daemon was writing that line, which is a matter of speed.
 */
function halfWritten(line) {
  const said = /WARN {2}jsonl log: skipping a line that is not JSON (.+)$/.exec(line);
  if (!said) return false;
  const { file } = JSON.parse(said[1]);
  const isJson = (text) => {
    try {
      return text === "" || Boolean(JSON.parse(text));
    } catch {
      return false;
    }
  };
  return existsSync(file) && readFileSync(file, "utf8").split("\n").every(isJson);
}

/**
 * What a scenario works with: `start` serves the workspace, `attempt` runs a `serve` that should end by
 * itself, `cli` runs the TypeScript command line beside the daemon. All of it goes into `transcript`.
 *
 * `impl` is "node", or the path of a Rust daemon. Every start of that goes through a witness in the directory
 * `notes`, where a debug build also notes its panics, and a start that the witness did not see is an error.
 * `without` collects the parts that a Rust daemon says it does not have yet. Two sessions that take turns
 * on one workspace are given one `transcript`. `through` is a program that starts the daemon and becomes it.
 */
export function openSession(options) {
  const {
    impl,
    workspace,
    home,
    notes,
    env = {},
    through = [],
    without = new Set(),
    transcript = [],
    running = new Set(),
  } = options;
  const record = (step, value) => void transcript.push({ step, value: JSON.parse(JSON.stringify(value ?? null)) });

  const starts = notes && join(notes, "starts.jsonl");
  // Only on Windows does the TypeScript daemon need one: `kill` asks it for the command line's process id.
  const watched =
    impl === "node" && !WINDOWS
      ? {}
      : witness(impl === "node" ? "" : impl, { suite: "compare", log: starts, dir: notes });
  const noted = () =>
    (starts && existsSync(starts) ? readFileSync(starts, "utf8").split("\n").filter(Boolean) : []).map(JSON.parse);
  /**
   * The process id of the command line that `child` is, or on Windows started. The last such note counts: Windows
   * soon gives the id of a process that has ended to another one.
   */
  const cliOf = ({ pid }) => (WINDOWS ? noted().findLast((note) => note.parent === pid)?.pid : pid);
  /** Send `signal` to the command line that `child` is. For Windows see `launched`: only SIGKILL is another thing. */
  const kill = (child, signal) => {
    if (!WINDOWS) return child.kill(signal);
    const cli = signal === "SIGKILL" ? cliOf(child) : undefined;
    try {
      if (cli) process.kill(cli);
    } catch {
      // It has ended.
    }
    return child.kill();
  };
  /**
   * Throws unless `child`, which ran `serve`, became the Rust daemon that it should have been, or started it if
   * it is a launcher. One that the command line refused `before` any daemon must not have become it.
   */
  const prove = ({ child, output, earlier }, step, { before = false, launcher = false } = {}) => {
    if (impl === "node") return;
    const cli = cliOf(child);
    const since = noted().slice(earlier);
    const became = since.some((note) => note.start === "rust" && (launcher || note.pid === cli));
    if (became !== before) return;
    throw new NotRust(
      before
        ? `"${step}" became ${impl}, where the command line should have refused it`
        : `"${step}" never became ${impl}: this comparison says nothing about the Rust daemon. ` +
            JSON.stringify(aboutStart(child, output, since)),
    );
  };

  const run = (args, more = {}, by = impl, { starter = through, program = CLI } = {}) => {
    const own = { ...env, ...more };
    const rust = by !== "node";
    const earlier = noted().length;
    const incubating = [own.ORRERY_INCUBATING, rust ? "rust-daemon" : undefined].filter(Boolean).join(",");
    const serves = program !== CLI || args[0] === "serve";
    const [command, given, how] = launched([program, ...args], serves);
    const [first, ...before] = [...starter, command];
    const wroteUsage = incubating.split(",").includes("usage-ledger") ? usageWritten(workspace) : undefined;
    const child = spawn(first, [...before, ...given], {
      ...how,
      cwd: workspace,
      env: {
        PATH: process.env.PATH,
        LANG: "C.UTF-8",
        ...homeEnv(home),
        // On macOS and Windows the TypeScript daemon creates files with this addon, and records less without it.
        ...(process.env.ORRERY_OWNED_FS_ADDON && { ORRERY_OWNED_FS_ADDON: process.env.ORRERY_OWNED_FS_ADDON }),
        ...(WINDOWS && serves && { ORRERY_STOP_WITH_LAUNCHER: "1", ...watchedEnv(watched) }),
        ...own,
        ...(incubating && { ORRERY_INCUBATING: incubating }),
        ...(rust && { ORRERY_DAEMON_IMPL: "rust", ORRERY_DAEMON_BIN: watched.ORRERY_DAEMON_BIN }),
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    const output = { stdout: "", stderr: "" };
    child.stdout.setEncoding("utf8").on("data", (text) => (output.stdout += text));
    child.stderr.setEncoding("utf8").on("data", (text) => (output.stderr += text));
    running.add(child);
    const exited = new Promise((resolve) =>
      child.once("close", (code, signal) => {
        running.delete(child);
        resolve({ code, signal });
      }),
    );
    return { child, output, exited, earlier, wroteUsage };
  };
  const serving = ({ stdout }) => /listening on \S+/.test(stdout) && /authentication: /.test(stdout);
  /** Resolves with whether `process` serves; it may also end, or say nothing for too long. */
  const settles = async ({ child, output }) => {
    const started = Date.now();
    while (!serving(output)) {
      if (child.exitCode !== null || child.signalCode !== null || Date.now() - started > READY_MS) return false;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    return true;
  };
  const recordEnd = (step, end, output) => {
    // One warning would hide every line after it. It is a trouble of its own (compare.mjs), not a difference.
    const stderr = withoutLateLooks(output.stderr.split("\n")).filter((line) => {
      const missing = impl === "node" ? undefined : /WARN {2}this build of the daemon is not complete (.+)$/.exec(line);
      for (const part of missing ? JSON.parse(missing[1]).without : []) without.add(part);
      return !missing && !halfWritten(line);
    });
    // What the ACP library prints itself, the Rust daemon says in its log, with the agent and the run.
    const own = / WARN {2}(Error handling notification|Got response to unknown request) \{.+\}$/;
    if (impl !== "node") for (const [i, line] of stderr.entries()) stderr[i] = own.exec(line)?.[1] ?? line;
    const beside = stderr.filter(isBeside).map(logged);
    besideInOrder(beside);
    for (const { line, fields } of beside) if (PROCESS_GONE.test(line)) delete fields?.reason;
    const rest = stoppedInOrder(stderr.filter((line) => !isBeside(line)).map(logged));
    record(step, { ...end, stdout: output.stdout.split("\n"), stderr: rest, ...(beside.length > 0 && { beside }) });
  };
  /** When which hook was no longer to be trusted, by a daemon's client or by the command line. */
  const revocations = [];
  /**
   * `cli` with several commands that change nothing, all at once. They are recorded in their order here,
   * with what they printed as `said` puts it: a part of an id is not known for one when the runs are compared.
   */
  const clis = async (commands, more, said = (text) => text) => {
    for (const [group, act, hookRef] of commands)
      if (group === "hooks" && act === "revoke") revocations.push({ hookRef, at: Date.now() });
    const ended = await Promise.all(
      commands.map(async (args) => {
        const process = run([...args, "--cwd", workspace], more, "node");
        return { args, end: await process.exited, ...process.output };
      }),
    );
    for (const { args, end, stdout, stderr } of ended)
      record(`orrery ${args.join(" ")}`, { ...end, stdout: readable(said(stdout)), stderr: stderr.split("\n") });
    return ended.map(({ stdout }) => stdout);
  };

  return {
    impl,
    workspace,
    home,
    transcript,
    record,
    /** A session for a second workspace, with a home of its own. */
    beside: (place) => openSession({ ...options, without, transcript, running, ...place }),
    /**
     * Serve the workspace. Resolves with a daemon to ask, or throws if it does not start. `by` "node" is
     * the TypeScript daemon whichever is under comparison. `launcher` is a program that serves the workspace
     * in place of `orrery serve`. `through` stands for the session's, for this one.
     */
    async start({ args = [], env: more, by, launcher, through: starter } = {}) {
      const asked = launcher ? args : ["serve", "--port", "0", "--cwd", workspace, ...args];
      const process = run(asked, more, by, { starter, program: launcher });
      const served = await settles(process);
      if (by !== "node") prove(process, [launcher ?? "serve", ...args].join(" "), { launcher: Boolean(launcher) });
      if (!served) {
        kill(process.child, "SIGKILL");
        await process.exited;
        const { stdout, stderr } = process.output;
        throw new Error(`the ${impl === "node" ? "TypeScript" : "Rust"} daemon did not start:\n${stdout}${stderr}`);
      }
      const typescript = (by ?? impl) === "node";
      const known = { impl, typescript, workspace, home, transcript, revocations };
      return connect({ ...process, kill, ...known, record, recordEnd });
    },
    /**
     * Run `serve` with `args` to its end, which it should reach by itself, and record how it ended.
     * `before` says that the command line refuses these arguments before it starts either daemon.
     */
    async attempt(step, args, { env: more, before = false, ...others } = {}) {
      if (Object.keys(others).length > 0) throw new Error(`attempt has no option ${Object.keys(others).join(", ")}`);
      const process = run(["serve", ...args], more);
      const served = await settles(process);
      if (served) {
        // The TypeScript daemon takes the signal as its own only after the last line that it prints at its start.
        await new Promise((resolve) => setTimeout(resolve, TAKES_SIGNALS_MS));
        kill(process.child, "SIGTERM");
      }
      const timer = setTimeout(() => kill(process.child, "SIGKILL"), ANSWER_MS);
      const end = await process.exited;
      clearTimeout(timer);
      prove(process, step, { before });
      recordEnd(step, { served, ...end }, process.output);
    },
    /** Run another command of the TypeScript command line and record what it printed. */
    cli: async (args, more) => (await clis([args], more))[0],
    clis,
    /** End whatever a scenario that failed, or was interrupted, left running. */
    close() {
      for (const child of running) kill(child, "SIGKILL");
    },
  };
}

const ENDED = new Set(["completed", "succeeded", "failed", "cancelled"]);

/**
 * `log` without what the TypeScript daemon says of a check of its hooks that was overtaken. After each act of trust
 * it checks all of them anew, and does not wait for the check before: one that read a hook before it was trusted
 * and ends after the next says again what was wrong with it. The Rust daemon checks one after the other, so there
 * such a line is a fault. After one of the `revocations` both say it again. (So they do when a program is
 * changed, trusted and changed once more under one daemon. No scenario does that; it would be a difference here.)
 */
function withoutOvertaken(log, revocations) {
  const last = new Map();
  const isNew = (line) => {
    const [, at, hook, reason] = /^(\S+) WARN {2}hook (\S+) is not trusted \((\S+)\)/.exec(line) ?? [];
    if (!hook) return true;
    const now = { at: Date.parse(at), reason };
    const before = last.get(hook);
    last.set(hook, now);
    const revoked = (one) => one.hookRef === hook && before.at <= one.at && one.at <= now.at;
    return before?.reason !== reason || revocations.some(revoked);
  };
  return log.split("\n").filter(isNew).join("\n");
}

/** An answer without what is a matter of speed in the order of a run's events. */
function inTurn(method, answer) {
  const events = method === "runs.events" && answer.body?.result?.events;
  if (!events) return answer;
  return {
    ...answer,
    body: { ...answer.body, result: { ...answer.body.result, events: inOrder(events) } },
  };
}

/** Every process that `pid` started, and those that they started. */
function descendants(pid) {
  const { stdout } = spawnSync("ps", ["-eo", "pid=,ppid="], { encoding: "utf8" });
  const all = stdout.split("\n").map((line) => line.trim().split(/\s+/).map(Number));
  const found = [pid];
  for (const parent of found) found.push(...all.filter(([, its]) => its === parent).map(([child]) => child));
  return found.slice(1);
}

function tell(pid, signal) {
  try {
    process.kill(pid, signal);
  } catch {
    // It has ended, by itself or because another one did.
  }
}

/** A daemon that serves, as an object whose calls are recorded. */
function connect(options) {
  const { child, output, exited, kill, impl, typescript, workspace, home, transcript, revocations, wroteUsage } =
    options;
  const { record, recordEnd } = options;
  const url = new URL(/listening on (\S+)/.exec(output.stdout)[1]);
  const tokenFile = /local token file: (.+)/.exec(output.stdout)?.[1].trim();
  const token = tokenFile ? readFileSync(tokenFile, "utf8").trim() : "none";
  record("the local owner's token", token);

  /**
   * One HTTP request, answered with its status, headers and body. Not recorded. `at` is another listener
   * of the daemon, a URL or the path of a socket, and `tls` how to connect to one that wants TLS.
   */
  const exchange = ({
    method = "POST",
    path = "/rpc",
    headers = {},
    body,
    at = url,
    tls = {},
    patienceMs = ANSWER_MS,
  }) =>
    new Promise((resolve, reject) => {
      const send = at.protocol === "https:" ? requestTls : request;
      const listener = typeof at === "string" ? { socketPath: at } : { ...tls, host: at.hostname, port: at.port };
      const to = { ...listener, method, path, headers, agent: false };
      const sent = send(to, (answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.once("error", reject);
        answer.once("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          resolve({ status: answer.statusCode, headers: headersOf(answer.rawHeaders), body: readable(text) });
        });
      });
      sent.setTimeout(patienceMs, () => sent.destroy(new Error(`no answer to ${method} ${path} in ${patienceMs} ms`)));
      // A daemon that hangs up is an answer too.
      sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
      sent.end(body);
    });

  const told = new Set();
  /** A daemon writes that a run parks or ends a moment before it lets it go: what is asked in between is refused. */
  const calm = async () => {
    for (const runId of await letGo(workspace)) {
      if (!told.has(runId)) console.log(`  still held although it rests: ${runId}`);
      told.add(runId);
    }
  };

  const authorization = { authorization: `Bearer ${token}` };
  let id = 0;
  /** The number of the last event of each run that this daemon has told. */
  const lastTold = new Map();
  const daemon = {
    impl,
    pid: child.pid,
    url,
    token,
    workspace,
    home,
    transcript,
    record,
    exchange,
    output,
    /** From here on calls are made with this token. The workspace's own is another one for each daemon that serves. */
    speakAs(other) {
      authorization.authorization = `Bearer ${other}`;
    },
    /** Send any HTTP request and record the whole answer. */
    async http(step, options) {
      const answer = await exchange(options);
      record(step, answer);
      return answer;
    },
    /** Call a method as the local owner and record the answer. Returns the response message. */
    async call(method, params, { as, quiet = false, patienceMs, at, headers: more } = {}) {
      patienceMs ??= DRIVES.test(method) ? DRIVEN_MS : ANSWER_MS;
      const headers = {
        ...more,
        "content-type": "application/json",
        ...(as === undefined ? authorization : as && { authorization: `Bearer ${as}` }),
      };
      // How often a client polled must not show in the ids of what it asked next.
      const asked = { kind: "request", id: quiet ? "poll" : ++id, method, ...(params !== undefined && { params }) };
      const ask = () => exchange({ at, headers, patienceMs, body: JSON.stringify(asked) });
      if (!quiet) await calm();
      if (LISTED.test(method)) await new Promise((resolve) => setTimeout(resolve, 2));
      if (method === "hooks.revoke") revocations.push({ hookRef: params?.hookRef, at: Date.now() });
      let answer = await ask();
      for (let again = 0; again < 3 && heldByItsOwnSweep(answer); again++) {
        console.log(`  asked again: ${method} came while the daemon itself held the list of admissions`);
        await new Promise((resolve) => setTimeout(resolve, 200));
        answer = await ask();
      }
      // How far a search comes in its time is a matter of speed. One that is a part still in the end is never the same.
      const had = () =>
        `${answer.body.result.hits?.length} of its hits, ${answer.body.result.scannedRuns} runs scanned`;
      for (let again = 1; again <= 3 && method === "search" && ranOutOfTime(answer); again++) {
        const before = had();
        answer = await ask();
        const then = ranOutOfTime(answer) ? "out of time again" : "whole";
        console.log(
          `  asked ${typescript ? "TypeScript" : "Rust"} again (${again} of 3): ${method} ${shown(params)} ran out of time with ${before}; then ${then}, with ${answer.body?.result ? had() : "no result"}`,
        );
      }
      // An event stands in the log, and is told, a moment before the daemon counts it.
      const last = () => answer.body?.result?.lastSeq;
      for (let again = 0; again < 20 && last() < lastTold.get(params?.runId); again++) {
        await new Promise((resolve) => setTimeout(resolve, 50));
        answer = await ask();
      }
      if (params?.runId && last() !== undefined) lastTold.set(params.runId, last());
      if (method === "inputs.answer" && params?.live)
        for (const field of GOES_ON) delete answer.body?.result?.run?.[field];
      if (!quiet) record(`${method} ${shown(params)}`, inTurn(method, answer));
      return typeof answer.body === "object" ? answer.body : answer;
    },
    /** Call a method that the rest of the scenario needs. Returns its result, and throws if it was refused. */
    async must(method, params, options) {
      const answer = await daemon.call(method, params, options);
      if (!answer.ok) throw new Error(`${method} should have succeeded: ${JSON.stringify(answer.error ?? answer)}`);
      return answer.result;
    },
    /**
     * Ask until `done(result)` holds, then record that answer alone: how often a client has to ask
     * is a matter of speed.
     */
    async until(method, params, done, timeoutMs = 60_000) {
      const end = Date.now() + timeoutMs * SLACK;
      for (;;) {
        const answer = await daemon.call(method, params, { quiet: true });
        const over = Date.now() > end;
        if (over || (answer.ok && done(answer.result))) {
          await calm();
          // The number of a run's last event is read before its state and before its events: the answer that first
          // says it has ended, or that first has the event waited for, may be one short.
          const ended = !over && ENDED.has(answer.result.run?.status);
          const { lastSeq, events } = answer.result ?? {};
          const short =
            !over && Number.isInteger(lastSeq) && Array.isArray(events) && events.some(({ seq }) => seq > lastSeq);
          const last = ended || short ? await daemon.call(method, params, { quiet: true }) : answer;
          record(`${method} ${shown(params)} until settled`, over ? { timedOut: true, answer } : last);
          return last;
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    },
    /** Until the daemon has said `what` so many `times`. One that is killed says no more of what it finds out beside. */
    async says(what, times = 1) {
      for (const end = Date.now() + ANSWER_MS; output.stderr.split(what).length <= times;) {
        if (Date.now() > end) throw new Error(`the daemon never said ${times} times: ${what}`);
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
    },
    socket: (step, options) => openSocket(step, options),
    /** `everyone` is as systemd stops a service: its first process is told, and in the same moment all others. */
    async stop(signal = "SIGTERM", { everyone = false } = {}) {
      if (signal === "SIGTERM") {
        const held = await letGo(workspace);
        if (held.length > 0) record("runs that rest and are held", held);
      }
      if (signal === "SIGKILL") await wroteUsage?.();
      const others = everyone ? descendants(child.pid) : [];
      kill(child, signal);
      for (const pid of others) tell(pid, signal);
      const timer = setTimeout(() => kill(child, "SIGKILL"), 20_000);
      const end = await exited;
      clearTimeout(timer);
      const stderr = typescript ? withoutOvertaken(output.stderr, revocations) : output.stderr;
      recordEnd(`stopped by ${signal}`, end, { ...output, stderr });
    },
  };

  /** Open a WebSocket. Every message it gets is kept in order and recorded by `drain`. `at` is as for `exchange`. */
  function openSocket(step, { headers = authorization, protocols = [], path = "/socket", at = url } = {}) {
    return new Promise((resolve) => {
      const listener = typeof at === "string" ? `ws+unix://${at}:` : `ws://${at.host}`;
      const socket = new WebSocket(`${listener}${path}`, protocols, { headers });
      const messages = [];
      let wake = () => {};
      const arrived = (message) => {
        messages.push(message);
        wake();
      };
      socket.on("message", (data, binary) =>
        arrived(binary ? { binary: data.toString("base64") } : readable(data.toString())),
      );
      socket.on("close", (code, reason) => arrived({ closed: code, reason: reason.toString() }));
      socket.once("unexpected-response", (_request, answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.on("end", () => {
          record(step, { status: answer.statusCode, body: readable(Buffer.concat(chunks).toString()) });
          resolve(undefined);
        });
      });
      socket.once("error", (error) => {
        if (socket.readyState === WebSocket.OPEN) return;
        record(step, { error: error.message.replace(/:\d+$/, "") });
        resolve(undefined);
      });
      socket.once("open", () => {
        record(step, { open: true, protocol: socket.protocol });
        const api = {
          messages,
          send: (message) =>
            socket.send(typeof message === "string" || Buffer.isBuffer(message) ? message : JSON.stringify(message)),
          request: async (requestId, method, params) => {
            api.send({ kind: "request", id: requestId, method, ...(params !== undefined && { params }) });
            return api.wait((message) => message.kind === "response" && message.id === requestId);
          },
          /** The first message, already here or still to come, that `matches`. */
          wait: async (matches, timeoutMs = ANSWER_MS) => {
            const end = Date.now() + timeoutMs;
            for (;;) {
              const found = messages.find(matches);
              if (found) return found;
              if (Date.now() > end) return undefined;
              await new Promise((ready) => {
                wake = ready;
                setTimeout(ready, 50);
              });
            }
          },
          /** Record what arrived so far under `name`, and forget it. */
          drain: (name) => record(name, messages.splice(0)),
          close: (code, reason) => socket.close(code, reason),
        };
        resolve(api);
      });
    });
  }
  return daemon;
}

/** JSON as a value, so a difference inside it has a path; anything else as the text it is. */
export function readable(text) {
  try {
    const value = JSON.parse(text);
    // Text that JSON writes differently (spacing, escapes) must still show as a difference.
    const [line, page] = [JSON.stringify(value), JSON.stringify(value, undefined, 2)];
    const plain = [line, `${line}\n`, `${page}\n`].includes(text);
    return typeof value === "object" && value !== null && plain ? value : { text };
  } catch {
    return { text };
  }
}

/** Parameters for a step's name, cut short, but not within an id: the start of a new one has no twin. */
function shown(params) {
  const text = JSON.stringify(params) ?? "";
  return text.length > 160 ? `${text.slice(0, 160).replace(/[\w-]+$/, "")}…` : text;
}
