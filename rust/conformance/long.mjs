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
 * started on the same store and does the same work until its first reading: what the old one has beyond that one, it
 * kept. In less than an hour both daemons are still warming up, so then the table says nothing about leaks.
 *
 * growth.mjs does one thing at a time many more times an hour, and so finds a smaller leak. This one finds what only
 * time or a mixture brings. `--bin`, `--dir`, `--json` and `--summary` are as in speed.mjs. Linux only.
 */
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { parseArgs } from "node:util";
import { demoStore } from "./compare/workspace.mjs";
import { collect, reading } from "./growth/readings.mjs";
import { RELEASE, serveWith } from "./speed/daemon.mjs";
import { longMarkdown } from "./speed/long-report.mjs";
import { longRun } from "./speed/long-run.mjs";
import { addAgent } from "./speed/workflow.mjs";

const { values: flags } = parseArgs({
  options: {
    bin: { type: "string", default: RELEASE },
    minutes: { type: "string", default: "240" },
    every: { type: "string", default: "10" },
    dir: { type: "string" },
    json: { type: "string" },
    summary: { type: "string" },
  },
});
const [minutes, every] = [Number(flags.minutes), Number(flags.every)];
if (
  ![minutes, every].every((count) => Number.isSafeInteger(count) && count > 0) ||
  minutes < 3 * every ||
  minutes % every
)
  throw new Error("--minutes is --every times a whole number from three: the last reading is at the end");
if (process.platform !== "linux") throw new Error("what a daemon holds is read from /proc: Linux only");
const binary = resolve(flags.bin);
if (!existsSync(binary)) throw new Error(`${binary} is missing: cargo build --release -p orrery-daemon`);

const [APPS, BEATS] = [4, 20];
const PATIENCE = 120;
/** What is freed but not given back must not count: TypeScript collects its garbage when it is told to (collect). */
const NODE = { NODE_OPTIONS: "--expose-gc --import=data:text/javascript,process.on('SIGUSR2',()=>gc())" };
const IMPLS = { TypeScript: "node", Rust: binary };
const serve = serveWith({ patience: PATIENCE, atOnce: APPS, env: NODE });

/** What the daemon holds once it has nothing to do. */
async function rest(daemon, { workspace }, minute) {
  await sleep(8_000); // It closes connections that were idle for some seconds.
  collect(daemon.pid);
  await sleep(1_000);
  const { open: _, ...held } = reading(daemon.pid, join(workspace, ".orrery"));
  return { minute, ...held };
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
  await Promise.all(
    stores.map(async ([name, store]) => {
      results[name] = await longRun({
        serve: () => serve(store, IMPLS[name]),
        rest: (daemon, minute) => rest(daemon, store, minute),
        save(result) {
          results[name] = result;
          save();
          const last = result.readings.at(-1);
          if (last) console.error(`${name}, minute ${last.minute}: ${(last.memory / 1_048_576).toFixed(1)} MB`);
        },
        ...{ minutes, every, apps: APPS, patience: PATIENCE },
      });
      save();
    }),
  );
  const text = longMarkdown(results, { minutes });
  console.log(text);
  if (flags.summary) appendFileSync(flags.summary, `${text}\n`);
  if (Object.values(results).some(({ status }) => status !== "completed")) process.exitCode = 1;
} finally {
  if (!flags.dir) rmSync(top, { recursive: true, force: true });
}
