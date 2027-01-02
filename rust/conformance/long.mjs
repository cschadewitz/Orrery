#!/usr/bin/env node
/**
 * What a daemon still holds after hours of steady work. Both daemons work at the same time, each on a store of its own,
 * at a pace that leaves the machine mostly idle: each minute a run whose agent streams for twenty seconds, while four
 * apps watch, read every five seconds, and leave and come back in turn, half of them without a goodbye.
 *
 *   (cd rust && cargo build --release -p orrery-daemon)
 *   node rust/conformance/long.mjs --minutes 240
 *
 * Every `--every` minutes (10) the apps leave, the daemon rests, and its memory, threads, descriptors, connections
 * and children are read. Memory may grow because the store did (#408), which is no leak. So at the end a new daemon is
 * started on the same store and does one minute of the same work: what the old one has beyond that one, it kept.
 *
 * growth.mjs does one thing at a time many more times an hour, and so finds a smaller leak. This one finds what only
 * time or a mixture brings. `--bin`, `--dir`, `--json` and `--summary` are as in speed.mjs. Linux only.
 */
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { demoStore } from "./compare/workspace.mjs";
import { collect, reading, slope } from "./growth/readings.mjs";
import { serveWith } from "./speed/daemon.mjs";
import { kept, longMarkdown } from "./speed/long-report.mjs";
import { addAgent } from "./speed/workflow.mjs";

const { values: flags } = parseArgs({
  options: {
    bin: { type: "string", default: fileURLToPath(new URL("../target/release/orrery-daemon", import.meta.url)) },
    minutes: { type: "string", default: "240" },
    every: { type: "string", default: "10" },
    dir: { type: "string" },
    json: { type: "string" },
    summary: { type: "string" },
  },
});
const [minutes, every] = [Number(flags.minutes), Number(flags.every)];
if (![minutes, every].every((count) => Number.isSafeInteger(count) && count > 0) || minutes < 3 * every)
  throw new Error("--minutes and --every are whole numbers, and there are at least three readings");
if (process.platform !== "linux") throw new Error("what a daemon holds is read from /proc: Linux only");
const binary = resolve(flags.bin);
if (!existsSync(binary)) throw new Error(`${binary} is missing: cargo build --release -p orrery-daemon`);

const [MINUTE_MS, APPS, BEATS, READ_MS] = [60_000, 4, 20, 5_000];
const PATIENCE = 120;
/** What is freed but not given back must not count: TypeScript collects its garbage when it is told to (collect). */
const NODE = { NODE_OPTIONS: "--expose-gc --import=data:text/javascript,process.on('SIGUSR2',()=>gc())" };
const IMPLS = { TypeScript: "node", Rust: binary };
const serve = serveWith({ patience: PATIENCE, atOnce: APPS, env: NODE });
const deadline = () => performance.now() + PATIENCE * 1000;
const WATCHED = ["run.changed", "step.changed", "agent.update", "event.appended", "agent.changed"];

/** What works on one daemon minute after minute. */
function working(daemon) {
  const ends = new Map();
  const apps = [];
  let [runId, updates] = ["", 0];
  const open = async (at) => {
    apps[at] = await daemon.watch(WATCHED, (method, params) => {
      if (method === "agent.update") updates++;
      if (method === "run.changed" && ["run.completed", "run.failed", "run.cancelled"].includes(params.event))
        ends.set(params.runId, params.event);
    });
  };
  const ask = async (method, params) => {
    for (;;)
      try {
        const text = await daemon.call(method, params, deadline());
        if (text === undefined) throw new Error(`${method} had no answer in ${PATIENCE} s`);
        return text;
      } catch (error) {
        if (error.refusal !== "STORE_LOCK_TIMEOUT") throw error;
      }
  };
  return {
    updates: () => updates,
    come: () => Promise.all(Array.from({ length: APPS }, (_, at) => open(at))),
    leave: () => apps.splice(0).forEach((close) => close()),
    async minute(round) {
      const end = performance.now() + MINUTE_MS;
      const params = { title: `Minute ${round}`, body: "Work.", workflowId: "load" };
      ({ runId } = JSON.parse(await ask("requests.submit", params)).result);
      apps[round % APPS]?.({ cut: round % 2 === 1 });
      await open(round % APPS);
      while (performance.now() < end) {
        const next = sleep(Math.min(READ_MS, Math.max(0, end - performance.now())));
        await ask("runs.list", { limit: 50 });
        await ask("runs.get", { runId });
        await next;
      }
      for (const until = deadline(); !ends.has(runId); await sleep(100))
        if (performance.now() > until) throw new Error(`${runId} did not end`);
      if (ends.get(runId) !== "run.completed") throw new Error(`${ends.get(runId)} ${runId}`);
      ends.clear();
    },
  };
}

/** What the daemon holds once it has nothing to do. */
async function rest(daemon, { workspace }, minute) {
  await sleep(8_000); // It closes connections that were idle for some seconds.
  collect(daemon.pid);
  await sleep(1_000);
  const { open: _, ...held } = reading(daemon.pid, join(workspace, ".orrery"));
  return { minute, ...held };
}

async function long(name, store, results, save) {
  const daemon = await serve(store, IMPLS[name]);
  const work = working(daemon);
  const readings = [];
  results[name] = { readings };
  await work.come();
  for (let minute = 1; minute <= minutes; minute++) {
    await work.minute(minute);
    if (minute % every) continue;
    work.leave();
    readings.push(await rest(daemon, store, minute));
    results[name].updates = work.updates();
    save();
    console.error(`${name}, minute ${minute}: ${(readings.at(-1).memory / 1_048_576).toFixed(1)} MB`);
    await work.come();
  }
  work.leave();
  if ((await daemon.stop()) === undefined) throw new Error("it did not stop");
  const next = await serve(store, IMPLS[name]);
  const again = working(next);
  await again.come();
  await again.minute(0);
  again.leave();
  results[name].again = await rest(next, store, minutes + 1);
  await next.stop();
  const at = readings.map(({ minute }) => minute / 60);
  const memory = readings.map((one) => one.memory / 1_048_576);
  results[name].perHour = slope(at, memory);
  results[name].kept = kept(results[name]);
  save();
}

const top = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-long-"));
try {
  const results = {};
  const save = () =>
    flags.json && writeFileSync(flags.json, `${JSON.stringify({ minutes, every, results }, undefined, 2)}\n`);
  const stores = Object.keys(IMPLS).map((name) => {
    const dir = join(top, name);
    mkdirSync(dir, { recursive: true });
    const store = demoStore(dir);
    store.restore();
    addAgent(store, BEATS);
    return [name, store];
  });
  const ended = await Promise.allSettled(stores.map(([name, store]) => long(name, store, results, save)));
  const text = longMarkdown(results, { minutes });
  console.log(text);
  if (flags.summary) appendFileSync(flags.summary, `${text}\n`);
  for (const [at, { reason }] of ended.entries()) if (reason) console.error(`${stores[at][0]}: ${reason.stack}`);
  if (ended.some(({ reason }) => reason)) process.exitCode = 1;
} finally {
  if (!flags.dir) rmSync(top, { recursive: true, force: true });
}
