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
 * `--patience <seconds>`, two minutes if you do not say. A read without an answer by then is shown as `>120000` ms,
 * and another daemon serves a fresh copy of the store for what follows. The runs count by the steps done by then.
 * A read is not asked 16 times at once if 16 in turn would take longer. A `-` was not measured.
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
import { Agent, request } from "node:http";
import { createRequire } from "node:module";
import { availableParallelism, cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { demoStore } from "./compare/workspace.mjs";
import { lengthen, newestRun, runsOf } from "./speed/history.mjs";

const CLI = fileURLToPath(new URL("../../packages/cli/dist/main.js", import.meta.url));
const WebSocket = createRequire(new URL("../../packages/daemon/package.json", import.meta.url))("ws");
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

  /** Gives the answer's text, or nothing if there is none after `limit` ms. */
  const call = (method, params, limit = 0) =>
    new Promise((answered, reject) => {
      const body = JSON.stringify({ kind: "request", id: "1", method, params });
      let gaveUp = false;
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
      // A daemon closes a connection that was idle for some seconds, perhaps just as this request goes out on it.
      sent.once("error", (error) =>
        sent.reusedSocket && error.code === "ECONNRESET" && !gaveUp
          ? call(method, params, limit).then(answered, reject)
          : reject(error),
      );
      if (limit) {
        const late = setTimeout(() => {
          gaveUp = true;
          answered(undefined);
          sent.destroy();
        }, limit);
        sent.once("close", () => clearTimeout(late));
      }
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
  await must("hello", HELLO);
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
    /** End it in the middle of its work. Its store is not used again. */
    async kill() {
      agent.destroy();
      child.kill("SIGKILL");
      await exited;
    },
  };
}

/**
 * Submit `count` runs one after the other, and wait until all have succeeded, or for `limit` ms. They run side by
 * side. Requests that come at the same time are refused with STORE_LOCK_TIMEOUT once one of them waits for more
 * than 100 ms. Gives back how many steps were done in which time, and whether that was all of them.
 */
async function submit(daemon, count, title, limit = Infinity) {
  const ended = new Map();
  const nodes = new Map();
  let steps = 0;
  let look = () => {};
  const close = await daemon.events(({ type, runId, payload }) => {
    if (type === "step.completed" && /^step\d+$/.test(nodes.get(payload.stepRunId))) steps++;
    if (type === "step.scheduled") nodes.set(payload.stepRunId, payload.nodeId);
    if (!["run.completed", "run.failed", "run.cancelled"].includes(type)) return;
    ended.set(runId, type);
    look();
  });
  const began = performance.now();
  const started = [];
  const work = (async () => {
    for (let next = 0; next < count && performance.now() - began < limit; next++) {
      const name = `${title} ${next}`;
      started.push((await daemon.must("requests.submit", { title: name, body: name, workflowId: "speed" })).runId);
    }
    await new Promise((all) => {
      look = () => started.every((runId) => ended.has(runId)) && all();
      look();
    });
  })();
  // What is under way when the time is up fails when the daemon stops.
  work.catch(() => {});
  let timer;
  const late = new Promise((end) => {
    if (limit < Infinity) timer = setTimeout(end, limit);
  });
  await Promise.race([work, late]);
  clearTimeout(timer);
  const elapsed = performance.now() - began;
  close();
  const failed = started.find((runId) => ended.has(runId) && ended.get(runId) !== "run.completed");
  if (failed) throw new Error(`${ended.get(failed)} ${failed}`);
  return { steps, elapsed, all: started.length === count && started.every((runId) => ended.has(runId)) };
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
    await submit(daemon, originals, "History");
    await daemon.stop();
  }
  const copies = history - present - originals;
  if (copies > 0) lengthen(storeOf(store), "speed", copies);
  rmSync(parts, { recursive: true, force: true });
  execFileSync("cp", ["-a", join(dir, "at"), parts]);
  rmSync(kept, { recursive: true });
  renameSync(parts, kept);
}

const percentile = (sorted, part) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * part))];

/**
 * Ask the same again and again for the time given, with `atOnce` requests under way. Gives nothing if one
 * request alone has no answer in time.
 */
async function load(daemon, method, params, atOnce) {
  // The first few compile the code of one daemon and fill the caches of both.
  for (const end = performance.now() + 1_000; performance.now() < end;)
    if ((await daemon.call(method, params, patience * 1000)) === undefined) return undefined;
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
  let daemon = await serve(store, impl);
  let [most, same] = [0, true];
  const look = () => {
    const used = daemon.usage();
    most = Math.max(most, used?.peak ?? 0);
    return used;
  };
  const memory = (what) => {
    const used = look();
    if (used && same) note(what, { MB: used.memory });
  };
  /** A daemon that still works on a request nobody waits for would be slower in what follows. */
  const another = async () => {
    look();
    await daemon.kill();
    store.restore();
    daemon = await serve(store, impl);
    same = false;
  };
  note("start until the first answer", { ms: daemon.start });
  await sleep(2_000);
  memory("memory, idle after the start");

  // What a person waits for who opens the app.
  const since = performance.now();
  const listed = (await daemon.call("runs.list", { limit: 50 }, patience * 1000)) !== undefined;
  note("the newest 50 runs for the first time", { ms: listed ? performance.now() - since : Infinity });
  if (!listed) await another();

  const runId = newestRun(storeOf(store), "speed");
  for (const [name, method, params] of [
    ["hello", "hello", HELLO],
    ["the newest 50 runs", "runs.list", { limit: 50 }],
    ["one run", "runs.get", { runId }],
    ["a run's events", "runs.events", { runId }],
    ["the configuration", "config.get", {}],
  ]) {
    if (method === "runs.list" && !listed) continue;
    const alone = await load(daemon, method, params, 1);
    note(name, alone ?? { "median ms": Infinity });
    if (!alone) await another();
    else if (alone["median ms"] * AT_ONCE <= patience * 1000)
      note(`${name}, ${AT_ONCE} at once`, await load(daemon, method, params, AT_ONCE));
  }
  memory("memory after the reads");

  const before = look();
  const { steps, elapsed, all } = await submit(daemon, RUNS, "Measured", patience * 1000);
  const after = look();
  note(`${RUNS} runs of ${STEPS.length} steps`, {
    "steps/s": (steps * 1000) / elapsed,
    ...(before && steps && { "processor ms/step": (after.processor - before.processor) / steps }),
  });
  memory("memory after the runs");
  if (before) note("memory, the most it took", { MB: most });
  if (all) note("stop", { ms: await daemon.stop() });
  else await daemon.kill();
  return figures;
}

const median = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const shown = (value) => {
  if (value === Infinity) return `>${patience * 1000}`;
  if (!Number.isFinite(value)) return "-";
  return value >= 100 ? value.toFixed(0) : value >= 10 ? value.toFixed(1) : value.toFixed(2);
};

const [cpu] = cpus();
const machine = `${availableParallelism()} processors (${cpu?.model ?? "unknown"}), Node ${process.versions.node}`;

/** Print the medians of both daemons beside each other, and add them to the summary. */
function report(history, taken) {
  const of = rounds > 1 ? `medians of ${rounds} rounds` : "one round";
  const title = `${history} finished runs in the store, ${of}, ${machine}`;
  const names = new Set(
    [taken.Rust, taken.TypeScript].flatMap((all) => all.flatMap((figures) => Object.keys(figures))),
  );
  const rows = [...names].map((what) => {
    const [typescript, rust] = Object.values(taken).map((all) => {
      const values = all.map((figures) => figures[what]).filter((value) => value !== undefined);
      return values.length ? median(values) : undefined;
    });
    const ratio = Number.isFinite(rust) && typescript > 0 && typescript < Infinity ? rust / typescript : undefined;
    return [what, shown(typescript), shown(rust), shown(ratio)];
  });
  const table = [["", "TypeScript", "Rust", "Rust / TypeScript"], ...rows];
  const widths = table[0].map((_, column) => Math.max(...table.map((row) => row[column].length)));
  console.log(`${title}\n`);
  for (const row of table)
    console.log(row.map((cell, i) => (i ? cell.padStart(widths[i]) : cell.padEnd(widths[i]))).join("  "));
  console.log();
  if (!flags.summary) return;
  const lines = [table[0], ["---", "--:", "--:", "--:"], ...rows].map((row) => `| ${row.join(" | ")} |`);
  appendFileSync(flags.summary, `### ${title}\n\n${lines.join("\n")}\n\n`);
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
        if (flags.json) writeFileSync(flags.json, `${JSON.stringify({ machine, patience, results }, undefined, 2)}\n`);
        const took = ((performance.now() - began) / 1000).toFixed(0);
        console.error(`${history} runs, round ${round + 1} of ${rounds}, ${name}: ${took} s`);
      }
    report(history, taken);
  }
} finally {
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
