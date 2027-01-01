#!/usr/bin/env node
/**
 * How fast both daemons are, and how much memory they take, on copies of one store: the start, the reads
 * a client makes most, and whole runs.
 *
 *   (cd rust && cargo build --release -p orrery-daemon)
 *   node rust/conformance/speed.mjs                    three rounds, TypeScript and Rust in turn
 *   node rust/conformance/speed.mjs --history 2000     on a store with more finished runs
 *   node rust/conformance/speed.mjs --json out.json    every number of every round too
 *
 * `--bin <path>` measures another build (a debug build says nothing about speed), `--rounds <n>` and
 * `--seconds <n>` measure longer, `--dir <path>` works there and keeps the store for the next time.
 *
 * The client runs on the same machine and takes a processor of its own. Where it is slower than the
 * daemon, requests per second are its limit, not the daemon's: compare the processor time of a request.
 * Memory and processor time come from /proc, so they are measured on Linux only.
 */
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { Agent, request } from "node:http";
import { createRequire } from "node:module";
import { availableParallelism, cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { demoStore } from "./compare/workspace.mjs";

const CLI = fileURLToPath(new URL("../../packages/cli/dist/main.js", import.meta.url));
const WebSocket = createRequire(new URL("../../packages/daemon/package.json", import.meta.url))("ws");
const { values: flags } = parseArgs({
  options: {
    bin: { type: "string", default: fileURLToPath(new URL("../target/release/orrery-daemon", import.meta.url)) },
    rounds: { type: "string", default: "3" },
    seconds: { type: "string", default: "3" },
    history: { type: "string", default: "100" },
    dir: { type: "string" },
    json: { type: "string" },
  },
});
const [rounds, seconds, history] = [flags.rounds, flags.seconds, flags.history].map(Number);
const binary = resolve(flags.bin);
if (!existsSync(binary)) throw new Error(`${binary} is missing: cargo build --release -p orrery-daemon`);
const IMPLS = { TypeScript: "node", Rust: binary };

/** How many runs are started for the last measure, and how many requests are under way at a time. */
const RUNS = 10;
const AT_ONCE = 16;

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
  const agent = new Agent({ keepAlive: true, maxSockets: AT_ONCE });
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
  await new Promise((ready, reject) => {
    child.stdout.setEncoding("utf8").on("data", (text) => {
      output += text;
      if (/listening on \S+/.test(output) && /local token file: .+\n/.test(output)) ready();
    });
    child.stderr.setEncoding("utf8").on("data", (text) => (output += text));
    exited.then((code) => reject(new Error(`the daemon ended with ${code}:\n${output}`)));
  });
  const { hostname, port } = new URL(/listening on (\S+)/.exec(output)[1]);
  const token = readFileSync(/local token file: (.+)/.exec(output)[1].trim(), "utf8").trim();
  const headers = { "content-type": "application/json", authorization: `Bearer ${token}` };

  const call = (method, params) =>
    new Promise((answered, reject) => {
      const body = JSON.stringify({ kind: "request", id: "1", method, params });
      const sent = request({ hostname, port, method: "POST", path: "/rpc", headers, agent }, (answer) => {
        const chunks = [];
        answer.on("data", (chunk) => chunks.push(chunk));
        answer.once("error", reject);
        answer.once("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          // Reading each answer would measure this client. A refusal is short.
          if (text.length < 10_000 && !JSON.parse(text).ok) reject(new Error(`${method}: ${text}`));
          else answered(text);
        });
      });
      sent.once("error", reject);
      sent.end(body);
    });
  const must = async (method, params) => JSON.parse(await call(method, params)).result;
  /** Call `seen` with each event of each run, as an app that shows the runs gets them. */
  const events = (seen) =>
    new Promise((open, reject) => {
      const socket = new WebSocket(`ws://${hostname}:${port}/socket`, { headers });
      socket.once("error", reject);
      socket.on("message", (data) => {
        const { kind, ok, error, params } = JSON.parse(data);
        if (kind === "response") return ok ? open(() => socket.close()) : reject(new Error(error.message));
        if (params?.event) seen(params.event);
      });
      const params = { methods: ["event.appended"] };
      socket.once("open", () => socket.send(JSON.stringify({ kind: "request", id: "1", method: "subscribe", params })));
    });
  await must("runs.list", { limit: 1 });
  const start = performance.now() - began;
  return {
    start,
    call,
    must,
    events,
    usage: () => usage(child.pid),
    async stop() {
      agent.destroy();
      const since = performance.now();
      child.kill("SIGTERM");
      await exited;
      return performance.now() - since;
    },
  };
}

/**
 * Submit `count` runs one after the other, and wait until all have succeeded. They run side by side. Requests
 * that come at the same time are refused with STORE_LOCK_TIMEOUT once one of them waits for more than 100 ms.
 */
async function submit(daemon, count, title) {
  const ended = new Map();
  let look = () => {};
  const close = await daemon.events(({ type, runId }) => {
    if (!["run.completed", "run.failed", "run.cancelled"].includes(type)) return;
    ended.set(runId, type);
    look();
  });
  const started = [];
  for (let next = 0; next < count; next++) {
    const name = `${title} ${next}`;
    started.push((await daemon.must("requests.submit", { title: name, body: name, workflowId: "speed" })).runId);
  }
  await new Promise((all) => {
    look = () => started.every((runId) => ended.has(runId)) && all();
    look();
  });
  close();
  const failed = started.find((runId) => ended.get(runId) !== "run.completed");
  if (failed) throw new Error(`${ended.get(failed)} ${failed}`);
}

/** The demo, with the workflow above and `history` finished runs of it, made by the TypeScript daemon. */
async function storeWithHistory(dir) {
  const store = demoStore(dir);
  const [kept, made] = [join(dir, "kept"), join(dir, `history-${history}`)];
  if (existsSync(made)) return store;
  const parts = join(dir, "kept.part");
  store.restore();
  const config = join(store.workspace, "orrery.config.yaml");
  const workflow = join(store.workspace, "speed.yaml");
  if (!existsSync(workflow)) {
    writeFileSync(workflow, JSON.stringify(WORKFLOW, undefined, 2));
    writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${workflow}\n`));
  }
  const daemon = await serve(store, "node");
  const present = (await daemon.must("runs.list", {})).runs.filter(({ workflowId }) => workflowId === "speed").length;
  if (present > history) throw new Error(`${dir} has ${present} runs already: give another --dir`);
  await submit(daemon, history - present, "History");
  await daemon.stop();
  rmSync(parts, { recursive: true, force: true });
  execFileSync("cp", ["-a", join(dir, "at"), parts]);
  rmSync(kept, { recursive: true });
  renameSync(parts, kept);
  writeFileSync(made, "");
  return store;
}

const percentile = (sorted, part) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * part))];

/** Ask the same again and again for the time given, with `atOnce` requests under way. */
async function load(daemon, method, params, atOnce) {
  // The first few compile the code of one daemon and fill the caches of both.
  for (const end = performance.now() + 1_000; performance.now() < end;) await daemon.call(method, params);
  const before = daemon.usage();
  const [took, began] = [[], performance.now()];
  await Promise.all(
    Array.from({ length: atOnce }, async () => {
      while (performance.now() - began < seconds * 1000) {
        const since = performance.now();
        await daemon.call(method, params);
        took.push(performance.now() - since);
      }
    }),
  );
  const elapsed = performance.now() - began;
  const after = daemon.usage();
  took.sort((a, b) => a - b);
  return {
    "requests/s": (took.length * 1000) / elapsed,
    "median ms": percentile(took, 0.5),
    "99% ms": percentile(took, 0.99),
    ...(before && { "processor ms/request": (after.processor - before.processor) / took.length }),
  };
}

async function measure(store, impl) {
  store.restore();
  const figures = {};
  const note = (what, values) => {
    for (const [unit, value] of Object.entries(values)) figures[`${what}, ${unit}`] = value;
  };
  const daemon = await serve(store, impl);
  note("start until the first answer", { ms: daemon.start });
  await sleep(2_000);
  const memory = (what) => {
    const used = daemon.usage();
    if (used) note(what, { MB: used.memory });
  };
  memory("memory, idle after the start");

  const { runs } = await daemon.must("runs.list", { limit: 1 });
  const [{ id: runId }] = runs;
  for (const [name, method, params] of [
    ["hello", "hello", { protocol: { major: 2, minor: 0 }, client: "speed/1.0.0" }],
    ["the newest 50 runs", "runs.list", { limit: 50 }],
    ["one run", "runs.get", { runId }],
    ["a run's events", "runs.events", { runId }],
    ["the configuration", "config.get", {}],
  ])
    for (const atOnce of [1, AT_ONCE])
      note(`${name}${atOnce > 1 ? `, ${atOnce} at once` : ""}`, await load(daemon, method, params, atOnce));
  memory("memory after the reads");

  const [before, began] = [daemon.usage(), performance.now()];
  await submit(daemon, RUNS, "Measured");
  const elapsed = performance.now() - began;
  note(`${RUNS} runs of ${STEPS.length} steps`, {
    "steps/s": (RUNS * STEPS.length * 1000) / elapsed,
    ...(before && { "processor ms/step": (daemon.usage().processor - before.processor) / (RUNS * STEPS.length) }),
  });
  memory("memory after the runs");
  if (before) note("memory, the most it took", { MB: daemon.usage().peak });
  note("stop", { ms: await daemon.stop() });
  return figures;
}

const median = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const shown = (value) => (value >= 100 ? value.toFixed(0) : value >= 10 ? value.toFixed(1) : value.toFixed(2));

const work = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-speed-"));
try {
  mkdirSync(work, { recursive: true });
  const store = await storeWithHistory(work);
  const taken = { TypeScript: [], Rust: [] };
  for (let round = 0; round < rounds; round++)
    // In turn, so that a slow moment of the machine does not fall on one of them alone.
    for (const [name, impl] of Object.entries(IMPLS)) taken[name].push(await measure(store, impl));

  const [cpu] = cpus();
  const machine = `${availableParallelism()} processors (${cpu?.model ?? "unknown"}), Node ${process.versions.node}`;
  console.log(`${history} finished runs in the store, medians of ${rounds} rounds, ${machine}\n`);
  const rows = Object.keys(taken.Rust[0]).map((what) => {
    const [typescript, rust] = Object.values(taken).map((all) => median(all.map((figures) => figures[what])));
    return [what, shown(typescript), shown(rust), shown(rust / typescript)];
  });
  const table = [["", "TypeScript", "Rust", "Rust / TypeScript"], ...rows];
  const widths = table[0].map((_, column) => Math.max(...table.map((row) => row[column].length)));
  for (const row of table)
    console.log(row.map((cell, i) => (i ? cell.padStart(widths[i]) : cell.padEnd(widths[i]))).join("  "));
  if (flags.json) writeFileSync(flags.json, `${JSON.stringify({ machine, history, taken }, undefined, 2)}\n`);
} finally {
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
