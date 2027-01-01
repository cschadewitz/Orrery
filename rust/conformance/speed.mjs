#!/usr/bin/env node
/**
 * How fast both daemons are, and how much memory they take, on copies of one store: the start, the reads
 * a client makes most, and whole runs.
 *
 *   (cd rust && cargo build --release -p orrery-daemon)
 *   node rust/conformance/speed.mjs                    three rounds, TypeScript and Rust in turn
 *   node rust/conformance/speed.mjs --history 10,1000  on a store with 10 finished runs, then with 1,000
 *   node rust/conformance/speed.mjs --json out.json    every number of every round too
 *
 * `--bin <path>` measures another build (a debug build says nothing about speed), `--rounds <n>` and
 * `--seconds <n>` measure longer, `--dir <path>` works there and keeps the store for the next time.
 * `--summary <path>` adds the tables to a file as Markdown, for GitHub.
 *
 * Both daemons take longer for almost everything the more runs the store has (#408), so each measure ends after
 * `--patience <seconds>`, two minutes if you do not say. What was cut short says so: `>120000` ms had no answer by
 * then, and `0.85 (102 of 200)` is the rate at which 102 steps of 200 were done. Another daemon serves a fresh copy
 * of the store for what follows. A `-` was not measured: many reads at once are not, if one after the other they
 * would take longer. There is a ratio only where every round of both daemons completed.
 *
 * The client runs on the same machine and takes a processor of its own. Where it is slower than the
 * daemon, requests per second are its limit, not the daemon's: compare the processor time of a request.
 * Memory and processor time come from /proc, so they are measured on Linux only.
 */
import { execFileSync, spawn } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { availableParallelism, cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { demoStore } from "./compare/workspace.mjs";
import { clientOf } from "./speed/client.mjs";
import { lengthen, newestRun, runsOf } from "./speed/history.mjs";
import { measureReads } from "./speed/reads.mjs";
import { markdown, plain, rowsOf } from "./speed/report.mjs";

const CLI = fileURLToPath(new URL("../../packages/cli/dist/main.js", import.meta.url));
const { values: flags } = parseArgs({
  options: {
    bin: { type: "string", default: fileURLToPath(new URL("../target/release/orrery-daemon", import.meta.url)) },
    rounds: { type: "string", default: "3" },
    seconds: { type: "string", default: "3" },
    history: { type: "string", default: "100" },
    patience: { type: "string", default: "120" },
    dir: { type: "string" },
    json: { type: "string" },
    summary: { type: "string" },
  },
});
const [rounds, seconds, patience] = [flags.rounds, flags.seconds, flags.patience].map(Number);
const histories = flags.history.split(",").map(Number);
if (histories.some((runs, at) => !Number.isSafeInteger(runs) || runs < 1 || runs <= (histories[at - 1] ?? 0)))
  throw new Error(`--history is numbers of runs, the smallest first: ${flags.history}`);
const binary = resolve(flags.bin);
if (!existsSync(binary)) throw new Error(`${binary} is missing: cargo build --release -p orrery-daemon`);
const IMPLS = { TypeScript: "node", Rust: binary };

/** How many runs are started for the last measure, and how many requests are under way at a time. */
const RUNS = 10;
const AT_ONCE = 16;
/** So many runs of a history are made by a daemon. The others are copies of them (speed/history.mjs). */
const ORIGINALS = 10;

/** Twenty steps that need no agent, so that all the time is the engine's and the store's. */
const STEPS = Array.from({ length: 20 }, (_, index) => `step${index}`);
const WORKFLOW = {
  id: "speed",
  name: "Speed",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    ...Object.fromEntries(STEPS.map((id, index) => [id, { type: "set", vars: { count: index, [id]: "=run.id" } }])),
    done: { type: "end", outcome: "success" },
  },
  edges: ["start", ...STEPS].map((from, index) => ({ from, to: STEPS[index] ?? "done" })),
};

const HELLO = { protocol: { major: 2, minor: 0 }, client: "speed/1.0.0" };

/** Ticks of processor time are hundredths of a second everywhere Linux runs. */
const TICKS = 100;
function usage(pid) {
  if (process.platform !== "linux") return undefined;
  const status = readFileSync(`/proc/${pid}/status`, "utf8");
  const kilobytes = (name) => Number(new RegExp(`^${name}:\\s+(\\d+) kB`, "m").exec(status)[1]);
  // The second field is the program's name, which may hold spaces.
  const fields = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1).split(" ");
  return {
    memory: kilobytes("VmRSS") / 1024,
    peak: kilobytes("VmHWM") / 1024,
    processor: ((Number(fields[11]) + Number(fields[12])) * 1000) / TICKS,
  };
}

const running = new Set();
process.once("exit", () => {
  for (const child of running) child.kill("SIGKILL");
});
for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => process.exit(1));

/** Serve the store, and give back what asks the daemon, with how long it took to answer first. */
async function serve({ workspace, home }, impl) {
  const began = performance.now();
  const child = spawn(process.execPath, [CLI, "serve", "--port", "0", "--cwd", workspace], {
    cwd: workspace,
    env: {
      PATH: process.env.PATH,
      LANG: "C.UTF-8",
      HOME: home,
      ...(impl !== "node" && {
        ORRERY_INCUBATING: "rust-daemon",
        ORRERY_DAEMON_IMPL: "rust",
        ORRERY_DAEMON_BIN: impl,
      }),
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  running.add(child);
  let output = "";
  const exited = new Promise((end) => child.once("close", end)).finally(() => running.delete(child));
  const until = began + patience * 1000;
  await new Promise((ready, reject) => {
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`the daemon did not start in ${patience} s:\n${output}`));
    }, patience * 1000);
    exited.finally(() => clearTimeout(timer));
    child.stdout.setEncoding("utf8").on("data", (text) => {
      output += text;
      if (/listening on \S+/.test(output) && /local token file: .+\n/.test(output)) {
        clearTimeout(timer);
        ready();
      }
    });
    child.stderr.setEncoding("utf8").on("data", (text) => (output += text));
    exited.then((code) => reject(new Error(`the daemon ended with ${code}:\n${output}`)));
  });
  const { hostname, port } = new URL(/listening on (\S+)/.exec(output)[1]);
  const token = readFileSync(/local token file: (.+)/.exec(output)[1].trim(), "utf8").trim();
  const headers = { "content-type": "application/json", authorization: `Bearer ${token}` };

  const client = clientOf({ hostname, port, headers, atOnce: AT_ONCE });
  await client.must("hello", HELLO, until);
  const start = performance.now() - began;
  return {
    ...client,
    start,
    usage: () => usage(child.pid),
    /** Gives how long it took to end, or nothing if it had to be killed. */
    async stop() {
      client.close();
      const since = performance.now();
      child.kill("SIGTERM");
      let killed = false;
      const timer = setTimeout(() => (killed = child.kill("SIGKILL")), patience * 1000);
      await exited;
      clearTimeout(timer);
      return killed ? undefined : performance.now() - since;
    },
    /** End it in the middle of its work. Its store is not used again. */
    async kill() {
      client.close();
      child.kill("SIGKILL");
      await exited;
    },
  };
}

/**
 * Submit `count` runs one after the other, and wait until all have succeeded or time is up. They run side by side.
 * Requests that come at the same time are refused with STORE_LOCK_TIMEOUT once one of them waits for more than
 * 100 ms. Gives a reading (speed/reads.mjs) of the steps done.
 */
async function submit(daemon, count, title) {
  const ended = new Map();
  const nodes = new Map();
  const started = [];
  let [done, look, close] = [0, () => {}, () => {}];
  const began = performance.now();
  const until = began + patience * 1000;
  const work = (async () => {
    close = await daemon.events(({ type, runId, payload }) => {
      if (type === "step.completed" && STEPS.includes(nodes.get(payload.stepRunId))) done++;
      if (type === "step.scheduled") nodes.set(payload.stepRunId, payload.nodeId);
      if (!["run.completed", "run.failed", "run.cancelled"].includes(type)) return;
      ended.set(runId, type);
      look();
    });
    for (let next = 0; next < count; next++) {
      const name = `${title} ${next}`;
      const params = { title: name, body: name, workflowId: "speed" };
      const text = await daemon.call("requests.submit", params, until);
      if (text === undefined) return false;
      started.push(JSON.parse(text).result.runId);
    }
    await new Promise((all) => {
      look = () => started.every((runId) => ended.has(runId)) && all();
      look();
    });
    return true;
  })();
  let timer;
  const late = new Promise((end) => (timer = setTimeout(end, patience * 1000, false)));
  const all = await Promise.race([work, late]);
  // What is still under way fails when the daemon ends.
  work.catch(() => {});
  clearTimeout(timer);
  const duration = performance.now() - began;
  close();
  const failed = started.find((runId) => ended.has(runId) && ended.get(runId) !== "run.completed");
  if (failed) throw new Error(`${ended.get(failed)} ${failed}`);
  return { status: all ? "completed" : "timeout", duration, done, expected: count * STEPS.length };
}

const storeOf = ({ workspace }) => join(workspace, ".orrery");

/** Give the store the workflow above and `history` finished runs of it, made by the TypeScript daemon or copied. */
async function makeHistory(dir, store, history) {
  const [kept, parts] = [join(dir, "kept"), join(dir, "kept.part")];
  const present = runsOf(join(kept, "workspace/.orrery"), "speed");
  if (present === history) return;
  if (present > history) throw new Error(`${dir} has ${present} runs already: give another --dir`);
  store.restore();
  const config = join(store.workspace, "orrery.config.yaml");
  const workflow = join(store.workspace, "speed.yaml");
  if (!existsSync(workflow)) {
    writeFileSync(workflow, JSON.stringify(WORKFLOW, undefined, 2));
    writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${workflow}\n`));
  }
  const originals = Math.max(0, Math.min(ORIGINALS, history) - present);
  if (originals > 0) {
    const daemon = await serve(store, "node");
    const { status, done, expected } = await submit(daemon, originals, "History");
    if (status !== "completed") throw new Error(`only ${done} of ${expected} steps of the history were done in time`);
    await daemon.stop();
  }
  const copies = history - present - originals;
  if (copies > 0) lengthen(storeOf(store), "speed", copies);
  rmSync(parts, { recursive: true, force: true });
  execFileSync("cp", ["-a", join(dir, "at"), parts]);
  rmSync(kept, { recursive: true });
  renameSync(parts, kept);
}

/** One round of one daemon: a reading (speed/reads.mjs) for each figure. */
async function measure(store, impl) {
  store.restore();
  const figures = {};
  const note = (what, reading) => (figures[what] = reading);
  let daemon = await serve(store, impl);
  let [most, same] = [0, true];
  const look = () => {
    const used = daemon.usage();
    most = Math.max(most, used?.peak ?? 0);
    return used;
  };
  const memory = (what) => {
    const used = look();
    if (!used) return;
    if (same) note(what, { status: "completed", values: { MB: used.memory } });
    else note(what, { status: "not measured", why: "this daemon did not serve all that came before" });
  };
  /** A daemon that still works on a request nobody waits for would be slower in what follows. */
  const another = async () => {
    look();
    await daemon.kill();
    store.restore();
    same = false;
    return (daemon = await serve(store, impl));
  };
  note("start until the first answer", { status: "completed", values: { ms: daemon.start } });
  await sleep(2_000);
  memory("memory, idle after the start");

  // What a person waits for who opens the app.
  const since = performance.now();
  const listed = (await daemon.call("runs.list", { limit: 50 }, since + patience * 1000)) !== undefined;
  const duration = performance.now() - since;
  note(
    "the newest 50 runs for the first time",
    listed
      ? { status: "completed", duration, done: 1, values: { ms: duration } }
      : { status: "timeout", duration, done: 0, atLeast: { ms: patience * 1000 } },
  );
  if (!listed) await another();

  const runId = newestRun(storeOf(store), "speed");
  const skip = !listed && "the first time was not answered in time";
  const reads = [
    { name: "hello", method: "hello", params: HELLO },
    { name: "the newest 50 runs", method: "runs.list", params: { limit: 50 }, skip },
    { name: "one run", method: "runs.get", params: { runId } },
    { name: "a run's events", method: "runs.events", params: { runId } },
    { name: "the configuration", method: "config.get", params: {} },
  ];
  await measureReads(daemon, reads, { another, note, atOnce: AT_ONCE, seconds, patience });
  memory("memory after the reads");

  const before = look();
  const runs = await submit(daemon, RUNS, "Measured");
  const after = look();
  const { done } = runs;
  note(`${RUNS} runs of ${STEPS.length} steps`, {
    ...runs,
    values: {
      "steps/s": (done * 1000) / runs.duration,
      ...(before && done > 0 && { "processor ms/step": (after.processor - before.processor) / done }),
    },
  });
  const all = runs.status === "completed";
  same &&= all;
  memory("memory after the runs");
  // Daemons that did not do the same work did not need their memory for the same.
  if (before) note("memory, the most it took", { status: same ? "completed" : "timeout", values: { MB: most } });
  const stopped = all ? await daemon.stop() : await daemon.kill();
  if (stopped !== undefined) note("stop", { status: "completed", values: { ms: stopped } });
  else if (all) note("stop", { status: "timeout", done: 0, atLeast: { ms: patience * 1000 } });
  else note("stop", { status: "not measured", why: "it was killed with runs under way" });
  return figures;
}

const [cpu] = cpus();
const machine = `${availableParallelism()} processors (${cpu?.model ?? "unknown"}), Node ${process.versions.node}`;

/** Print the medians of both daemons beside each other, and add them to the summary. */
function report(history, taken) {
  const of = rounds > 1 ? `medians of ${rounds} rounds` : "one round";
  const title = `${history} finished runs in the store, ${of}, ${machine}`;
  const rows = rowsOf(taken);
  console.log(`${title}\n\n${plain(rows)}\n`);
  if (flags.summary) appendFileSync(flags.summary, `### ${title}\n\n${markdown(rows)}\n\n`);
}

const work = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-speed-"));
try {
  mkdirSync(work, { recursive: true });
  const store = demoStore(work);
  const results = [];
  for (const history of histories) {
    await makeHistory(work, store, history);
    const taken = { TypeScript: [], Rust: [] };
    results.push({ history, taken });
    for (let round = 0; round < rounds; round++)
      // In turn, so that a slow moment of the machine does not fall on one of them alone.
      for (const [name, impl] of Object.entries(IMPLS)) {
        const began = performance.now();
        taken[name].push(await measure(store, impl));
        // After each, so that what was measured is kept if something later fails or takes too long.
        if (flags.json)
          writeFileSync(
            flags.json,
            `${JSON.stringify({ machine, rounds, seconds, patience, results }, undefined, 2)}\n`,
          );
        const took = ((performance.now() - began) / 1000).toFixed(0);
        console.error(`${history} runs, round ${round + 1} of ${rounds}, ${name}: ${took} s`);
      }
    report(history, taken);
  }
} finally {
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
