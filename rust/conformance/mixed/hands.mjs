/**
 * What else touches a store that daemons share: a lock that somebody holds, one that a dead process left,
 * a daemon stopped in the middle of its work, and the process ids that all of these are known by.
 */
import { execFile, execFileSync, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import {
  existsSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { open } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { withFileLock } from "../../../packages/store/dist/index.js";
import { needsPosix } from "../compare/systems.mjs";
import { homeEnv } from "../compare/workspace.mjs";

/** Where a process id stands in a text: a message, a lease's holder, a lock's token, a writer's entry. */
const PID = /(?<=\bpid"?[ =:]{1,2}|\bprocess |orrery-serve@[^\s:]+:|\(orrery |\bowner\.|\.store-writers\/)\d+\b/g;

/**
 * A process id as twelve hexadecimal digits, which `transcript.mjs` pairs with its twin like any other new
 * id. So a lease or a refusal that names the wrong process is a difference, not a number to overlook.
 */
const spelledPid = (pid) => String(pid).padStart(12, "0");

/** `value` with its process ids spelled as ids. */
export function spelled(value, key) {
  if (typeof value === "string") return value.replace(PID, spelledPid);
  if (typeof value === "number" && value >= 0) {
    if (/^(pid|processId)$/.test(key ?? "")) return spelledPid(value);
    // How long a contender watched a lock.
    if (key === "watchedMs") return "some time";
  }
  if (Array.isArray(value)) return value.map((item) => spelled(item));
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(Object.entries(value).map(([name, item]) => [spelled(name), spelled(item, name)]));
}

/**
 * Every five seconds a daemon looks after continued runs, under a lock for which it waits no longer than
 * 100 ms. Whether it finds that taken, by a scenario or by the other daemon that looks as well, is chance.
 */
const SWEEP = /Continuation recovery (could not run|is running again)/;
/** A daemon that is killed leaves the lock of a run's log if it writes there just then, and the next one breaks it. */
const LEFT = /jsonl log: broke a stale lock/;

/** A line of a daemon's log as text: `daemon.mjs` gives one with fields as a value. */
const textOf = (line) => (typeof line === "string" ? line : JSON.stringify(line));

/** What a daemon logged, run by run: the lines of two runs that go on at once come in any order. */
function byRun(lines) {
  const runs = new Map();
  for (const [index, line] of lines.entries()) {
    const run = /"runId":"([^"]+)"/.exec(textOf(line))?.[1] ?? index;
    runs.set(run, [...(runs.get(run) ?? []), line]);
  }
  return [...runs.values()].flat();
}

/**
 * From here on `transcript` is written without what is chance when several processes share a store: process
 * ids are spelled as ids, what a daemon logged stands run by run, and the lines about its sweep and about the
 * lock of a log that a killed daemon left are left out.
 * Of the lines that match `repeated` only the first is kept: how often a daemon says them is how often it
 * happened to look.
 */
export function steady(transcript, repeated) {
  const push = transcript.push.bind(transcript);
  transcript.push = ({ step, value, ...more }) => {
    let said = false;
    const kept = (line) => {
      if (SWEEP.test(textOf(line)) || LEFT.test(textOf(line))) return false;
      if (!repeated?.test(textOf(line))) return true;
      const first = !said;
      said = true;
      return first;
    };
    const known = Array.isArray(value?.stderr) ? { ...value, stderr: byRun(value.stderr.filter(kept)) } : value;
    return push({ step: spelled(step), value: spelled(known), ...more });
  };
}

const CLI = fileURLToPath(new URL("../../../packages/cli/dist/main.js", import.meta.url));

/**
 * The command line, `(args, env) => { code, stdout, stderr }`, with nothing of it in the transcript: for
 * several at once, whose order is a matter of speed.
 */
export const quietCli = (workspace, home) => (args, more) =>
  new Promise((resolve) => {
    const env = { PATH: process.env.PATH, LANG: "C.UTF-8", ...homeEnv(home), ...more };
    const command = [CLI, ...args, "--cwd", workspace];
    execFile(process.execPath, command, { cwd: workspace, env, maxBuffer: 1 << 26 }, (error, stdout, stderr) =>
      resolve({ code: error ? (error.code ?? error.signal) : 0, stdout, stderr }),
    );
  });

/**
 * A daemon whose keyed admissions are asked for again while the lock of the catalog of admissions is taken. They
 * wait a tenth of a second for it, and every daemon goes through the catalog every few seconds, so on a busy
 * machine one is refused by chance. A story that holds that lock itself asks `once`.
 */
export function patient(daemon) {
  const once = daemon.call;
  const asked = async (method, params, options) => {
    for (;;) {
      const answer = await once(method, params, { ...options, quiet: true });
      const { code, details } = answer.error ?? {};
      if (code !== "STORE_LOCK_TIMEOUT" || !details.path.endsWith("/catalog.lock")) return answer;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  };
  daemon.call = async (method, params, options) => {
    if (params?.idempotencyKey === undefined) return once(method, params, options);
    const answer = await asked(method, params, options);
    if (!options?.quiet) daemon.record(`${method} ${params.idempotencyKey}`, answer);
    return answer;
  };
  return Object.assign(daemon, { once });
}

/** Wait until `check()` gives something, and return it. */
export async function soon(what, check, timeoutMs = 20_000) {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const found = await check();
    if (found) return found;
    if (Date.now() > end) throw new Error(`${what} did not happen in ${timeoutMs} ms`);
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

/** Whether an agent has been given its work, and nothing more has been written to the run's log since. */
export const atWork = ({ events, lastSeq }) =>
  events.at(-1)?.type === "agent.turn.started" && events.at(-1).seq === lastSeq;

/**
 * Wait until the demo's agent has written down what it was asked for a step of `runId`. The run's log has the turn a
 * moment before the agent does. What a step is asked names the run's own folder for what it makes.
 */
export function prompted(workspace, runId) {
  const log = join(workspace, ".orrery-demo/prompts.jsonl");
  const given = () => {
    // The last line counts once it is whole.
    const lines = existsSync(log) ? readFileSync(log, "utf8").split("\n").slice(0, -1) : [];
    return lines.some((line) => JSON.parse(line).text.includes(runId));
  };
  return soon(`a prompt of ${runId} in ${log}`, given);
}

/** Who holds the lock at `path`, `{ token, holder }`, or undefined when nobody does. */
export function lockHolder(path) {
  try {
    const [token] = readdirSync(path);
    if (token === undefined) return { token: "none" };
    const text = readFileSync(join(path, token), "utf8");
    const { at, ...holder } = JSON.parse(text);
    return { token, holder: { ...holder, justNow: Math.abs(Date.now() - at) < 60_000 } };
  } catch {
    return undefined; // Not held, or being taken at this moment.
  }
}

/** Hold the lock at `path` as the TypeScript does, with this process's id. Returns a function that lets it go. */
export async function holdLock(path) {
  mkdirSync(dirname(path), { recursive: true });
  let letGo;
  let over;
  await new Promise((held, refused) => {
    over = withFileLock(path, () => {
      held();
      return new Promise((resolve) => (letGo = resolve));
    }).catch(refused);
  });
  return async () => {
    letGo();
    await over;
  };
}

/**
 * Hold the lock at `path` in a way that shows who comes for it. A contender reads who the holder is, and here
 * that is a pipe: it stands still there, with all that it holds itself, until the lock is let go or it dies.
 */
export function trapLock(path) {
  needsPosix("it holds a lock with a named pipe");
  mkdirSync(path, { recursive: true });
  const token = join(path, `owner.${process.pid}.${randomUUID()}.json`);
  execFileSync("mkfifo", ["-m", "600", token]);
  // Opening one end of a pipe waits for the other.
  const pipe = open(token, "w");
  const release = async (text) => {
    const handle = await pipe;
    // First the lock, then the answer: whoever waited finds it free.
    rmSync(path, { recursive: true });
    if (text) await handle.writeFile(text);
    await handle.close();
  };
  return {
    /** Resolves when somebody wants the lock. */
    reached: () => intime(`a contender for ${path}`, pipe, 60_000).then(() => undefined),
    letGo: () => release(JSON.stringify({ pid: process.pid, at: Date.now(), host: hostname() })),
    /** The same when the one that waited is dead. */
    undo: () => release(),
  };
}

/** The id of a process that has ended. */
export const deadPid = () => spawnSync(process.execPath, ["--version"]).pid;

/**
 * Leave the lock at `path` without saying whose it is. A daemon may hold it itself for a moment: what is put beside
 * its own is gone when it lets go, so that is waited for.
 */
export async function leaveNobodys(path) {
  mkdirSync(dirname(path), { recursive: true });
  const taken = () => {
    try {
      mkdirSync(path);
      return true;
    } catch (error) {
      // Windows says EPERM of a directory that is being removed.
      if (error.code !== "EEXIST" && error.code !== "EPERM") throw error;
      return false;
    }
  };
  await soon(`that nobody holds ${path}`, taken);
}

/** Leave a lock at `path` as a holder that is no more left it. Returns its token. */
export async function leaveLock(path, { pid = deadPid(), host = hostname(), text, name, ...more } = {}) {
  await leaveNobodys(path);
  const token = name ?? `owner.${pid}.${randomUUID()}.json`;
  writeFileSync(join(path, token), text ?? JSON.stringify({ pid, at: Date.now(), host, ...more }));
  return token;
}

/**
 * What a holder of a lock on this computer writes of itself, to leave locks with: `dead()` a process of it
 * that has ended, `earlier()` one from before the computer was last started.
 */
export async function sampleHolder() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-lock-"));
  const path = join(dir, "lock");
  try {
    return await withFileLock(path, () => {
      const [token] = readdirSync(path);
      const { domain, machine } = JSON.parse(readFileSync(join(path, token), "utf8"));
      return {
        dead: () => ({ domain, machine }),
        earlier: () => ({
          domain: `linux:${randomUUID()}:pid:[1]`,
          machine,
          name: `owner.${process.pid}.${randomUUID().replaceAll("-", "")}-${machine}-${randomUUID()}.json`,
          // It runs now, but the one that wrote this was another by the same number.
          pid: process.pid,
        }),
      };
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/**
 * Do `act`, and stop it at the moment when it reads the file at `path` with the lock at `lock` in its hands:
 * the file is a pipe until then, which nobody fills. A read without the lock is answered. Once it stands
 * still the file is there again for everybody else. `aside` is a directory on the same disk.
 */
export async function stallUnder(lock, path, aside, act) {
  needsPosix("it holds a reader with a named pipe");
  const kept = join(aside, `${basename(path)}.${randomUUID()}`);
  const text = readFileSync(path);
  linkSync(path, kept);
  const trap = () => {
    const fifo = join(aside, randomUUID());
    execFileSync("mkfifo", ["-m", "600", fifo]);
    renameSync(fifo, path);
    // Opening one end of a pipe waits for the other.
    return open(path, "w");
  };
  let pipe = trap();
  const acting = act();
  // Whoever awaits it later still gets its error; until then nobody has to.
  acting.catch(() => undefined);
  for (;;) {
    const handle = await intime(`a read of ${path}`, pipe, 60_000);
    const held = lockHolder(lock);
    if (held?.holder) {
      renameSync(kept, path);
      return {
        acting,
        holder: held.holder,
        /** Answer the read: it goes on as if nothing had been. */
        async letGo() {
          await handle.writeFile(text);
          await handle.close();
        },
        /** The same when the reader is dead. */
        gone: () => handle.close(),
      };
    }
    pipe = trap();
    await handle.writeFile(text);
    await handle.close();
  }
}

/** `promise`, or an error when it takes too long. */
function intime(what, promise, timeoutMs = 20_000) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${what} did not happen in ${timeoutMs} ms`)), timeoutMs);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

/**
 * The entries that killed daemons left in the writers' registry, which only a switch of the store takes
 * out. They are named by process id, so they are counted here and removed.
 */
export function clearDeadWriters(workspace, storeDir = ".orrery") {
  const dir = join(workspace, storeDir, ".store-writers");
  const names = readdirSync(dir);
  for (const name of names) rmSync(join(dir, name));
  return names.length;
}
