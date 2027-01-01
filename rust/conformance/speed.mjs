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
 *   node rust/conformance/speed.mjs --load 1,8          agents that stream side by side instead, 1 and then 8
 *
 * With `--load` each agent has a run of its own and streams at the pace of a fast model, and `--apps` apps (4) are
 * open that watch all runs and read the list and a run every five seconds. The runs are started one after the other.
 * Once all agents stream, what the apps see is measured for `--steady` seconds (30), and then the agents stop.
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
import { execFileSync } from "node:child_process";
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
import { work as loadWork } from "./speed/apps.mjs";
import { HELLO, serveWith } from "./speed/daemon.mjs";
import { lengthen, newestRun, runsOf } from "./speed/history.mjs";
import { measureReads } from "./speed/reads.mjs";
import { submit } from "./speed/runs.mjs";
import { markdown, plain, rowsOf } from "./speed/report.mjs";

const { values: flags } = parseArgs({
  options: {
    bin: { type: "string", default: fileURLToPath(new URL("../target/release/orrery-daemon", import.meta.url)) },
    rounds: { type: "string", default: "3" },
    seconds: { type: "string", default: "3" },
    history: { type: "string", default: "100" },
    patience: { type: "string", default: "120" },
    load: { type: "string" },
    apps: { type: "string", default: "4" },
    steady: { type: "string", default: "30" },
    dir: { type: "string" },
    json: { type: "string" },
    summary: { type: "string" },
  },
});
const [rounds, seconds, patience] = [flags.rounds, flags.seconds, flags.patience].map(Number);
const histories = flags.history.split(",").map(Number);
if (histories.some((runs, at) => !Number.isSafeInteger(runs) || runs < 1 || runs <= (histories[at - 1] ?? 0)))
  throw new Error(`--history is numbers of runs, the smallest first: ${flags.history}`);
const loads = flags.load?.split(",").map(Number);
const [apps, steady] = [flags.apps, flags.steady].map(Number);
if ([...(loads ?? []), apps, steady].some((count) => !Number.isSafeInteger(count) || count < 1))
  throw new Error("--load, --apps and --steady are whole numbers from 1");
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

const RUN = { workflowId: WORKFLOW.id, steps: STEPS, patience };

const serve = serveWith({ patience, atOnce: AT_ONCE });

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
    const { status, done, expected } = await submit(daemon, { ...RUN, count: originals, title: "History" });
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
  const runs = await submit(daemon, { ...RUN, count: RUNS, title: "Measured" });
  const after = look();
  const { done } = runs;
  const values = {
    "steps/s": (done * 1000) / runs.duration,
    ...(before && done > 0 && { "processor ms/step": (after.processor - before.processor) / done }),
  };
  note(`${RUNS} runs of ${STEPS.length} steps`, runs.status === "failed" ? runs : { ...runs, values });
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

const AGENT = fileURLToPath(new URL("./speed/agent.mjs", import.meta.url));

/** The agents stream until there is a file here. */
const stopOf = ({ workspace }) => join(workspace, "load.stop");

/** Give the workspace a workflow of one step, done by the agent that streams (speed/agent.mjs). */
function addAgent({ workspace }) {
  const [config, workflow] = [join(workspace, "orrery.config.yaml"), join(workspace, "load.yaml")];
  const nodes = {
    start: { type: "start" },
    write: { type: "agent", agent: { id: "load" }, prompt: "Write." },
    done: { type: "end", outcome: "success" },
  };
  const edges = [
    { from: "start", to: "write" },
    { from: "write", to: "done" },
  ];
  writeFileSync(workflow, JSON.stringify({ id: "load", name: "Load", version: "1", start: "start", nodes, edges }));
  const command = { command: process.execPath, args: [AGENT, stopOf({ workspace })] };
  const agent = { id: "load", name: "Load", type: "acp", ...command, hostId: "local" };
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${workflow}\n`)
    .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(agent)}\n`);
  writeFileSync(config, text);
}

/** One round of one daemon under each load: many agents that stream at once, and apps that watch (speed/apps.mjs). */
async function measureLoad(store, impl) {
  const figures = {};
  for (const agents of loads) {
    store.restore();
    addAgent(store);
    const daemon = await serve(store, impl);
    const name = `${agents} ${agents === 1 ? "agent" : "agents"}`;
    const readings = await loadWork(daemon, { agents, apps, steady, patience, stop: stopOf(store) });
    for (const [what, reading] of Object.entries(readings)) figures[`${name}: ${what}`] = reading;
    const used = daemon.usage();
    const complete = Object.values(readings).every(({ status }) => status === "completed");
    const status = complete ? "completed" : "timeout";
    if (used) figures[`${name}: memory, the most it took`] = { status, values: { MB: used.peak } };
    await (complete ? daemon.stop() : daemon.kill());
  }
  return figures;
}

const [cpu] = cpus();
const machine = `${availableParallelism()} processors (${cpu?.model ?? "unknown"}), Node ${process.versions.node}`;

/** Print the medians of both daemons beside each other, and add them to the summary. */
function report(history, taken) {
  const of = rounds > 1 ? `medians of ${rounds} rounds` : "one round";
  const load = loads ? `, ${apps} apps open, measured for ${steady} s` : "";
  const title = `${history} finished runs in the store${load}, ${of}, ${machine}`;
  const rows = rowsOf(taken);
  console.log(`${title}\n\n${plain(rows)}\n`);
  if (flags.summary) appendFileSync(flags.summary, `### ${title}\n\n${markdown(rows)}\n\n`);
}

const work = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-speed-"));
try {
  mkdirSync(work, { recursive: true });
  const store = demoStore(work);
  const results = [];
  for (const [size, history] of histories.entries()) {
    await makeHistory(work, store, history);
    const taken = { TypeScript: [], Rust: [] };
    const order = [];
    results.push({ history, order, taken });
    for (let round = 0; round < rounds; round++) {
      // In turn, so that a slow moment of the machine does not fall on one of them alone, and each first in turn,
      // because the files that the first one has read are in the machine's memory for the second.
      const pair = Object.keys(IMPLS);
      if ((size + round) % 2) pair.reverse();
      order.push(pair);
      for (const name of pair) {
        const began = performance.now();
        taken[name].push(await (loads ? measureLoad : measure)(store, IMPLS[name]));
        // After each, so that what was measured is kept if something later fails or takes too long.
        if (flags.json)
          writeFileSync(
            flags.json,
            `${JSON.stringify({ machine, rounds, seconds, patience, ...(loads && { apps, steady }), results }, undefined, 2)}\n`,
          );
        const took = ((performance.now() - began) / 1000).toFixed(0);
        console.error(`${history} runs, round ${round + 1} of ${rounds}, ${name}: ${took} s`);
      }
    }
    report(history, taken);
  }
} finally {
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
