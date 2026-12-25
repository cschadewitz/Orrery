#!/usr/bin/env node
/**
 * Whether a daemon can run for weeks: each load does the same thing again and again, and what the daemon holds
 * after a round (memory, descriptors, threads, connections, processes) must be what it held after the ones
 * before. The real `orrery serve` runs, of either language.
 *
 *   node rust/conformance/growth.mjs [load…] [--impl node|rust] [--bin <orrery-daemon>] [--rounds <n>]
 *                                  [--jobs <n>] [--dir <dir>]
 *
 * Without a load it runs all of them, two at a time, first with TypeScript and then with Rust, in 10 to 12
 * minutes. `--rounds` does more or fewer rounds than a load has by itself: for a small growth, do many.
 *
 * The first quarter of the rounds is warm-up. After that a reading is taken every few rounds, once the daemon
 * is at rest. What grows by more than noise until the end, and not in the TypeScript daemon too, is a fault.
 * How much a store grows with the work in it is compared too. The last load, `idle`, has no rounds: a daemon
 * with nothing to do is watched for a minute.
 *
 * Timers cannot be seen from outside: they are in the memory, and in what an idle daemon does.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { openSession } from "./compare/daemon.mjs";
import { everyFeature } from "./compare/features.mjs";
import { demoStore } from "./compare/workspace.mjs";
import { panicLog, panics } from "./program.mjs";
import { clientOf, pause } from "./growth/client.mjs";
import { loads, prepare } from "./growth/loads.mjs";
import { collect, grows, reading, slope, use } from "./growth/readings.mjs";

const LANGUAGES = ["node", "rust"];
const READINGS = 12;
const IDLE_MS = 60_000;
/** How long a daemon may take after the last round to be as it was. */
const REST_MS = 12_000;

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    impl: { type: "string" },
    bin: { type: "string", default: fileURLToPath(new URL("../target/debug/orrery-daemon", import.meta.url)) },
    rounds: { type: "string" },
    jobs: { type: "string", default: "2" },
    dir: { type: "string" },
  },
});
const names = [...Object.keys(loads), "idle"];
const unknown = positionals.filter((name) => !names.includes(name));
if (unknown.length > 0 || (flags.impl && !LANGUAGES.includes(flags.impl))) {
  console.error(`The loads are: ${names.join(", ")}. The languages are: ${LANGUAGES.join(", ")}.`);
  process.exit(2);
}
const languages = LANGUAGES.filter((impl) => impl === (flags.impl ?? impl));
const binary = resolve(flags.bin);
if (languages.includes("rust") && !existsSync(binary)) {
  console.error(`There is no ${binary}: run cargo build -p orrery-daemon.`);
  process.exit(2);
}

const top = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-soak-"));
const running = new Set();
const leave = () => {
  for (const session of running) session.close();
  if (!flags.dir) rmSync(top, { recursive: true, force: true });
};
for (const end of ["SIGINT", "SIGTERM", "uncaughtException"])
  process.once(end, (error) => {
    if (error instanceof Error) console.error(error);
    leave();
    process.exit(1);
  });

/** What a daemon is asked and says is not kept: this program must not grow either. */
const forgotten = { push() {} };
/**
 * What a daemon has let go must not count as its memory. A TypeScript daemon collects its garbage before it is
 * read, as does the process in which a Rust daemon runs plugins. Its own allocator keeps nothing back for each
 * thread, which it does up to a limit.
 */
const NODE = { NODE_OPTIONS: "--expose-gc --import=data:text/javascript,process.on('SIGUSR2',()=>gc())" };
const TIDY = { node: NODE, rust: { ...NODE, GLIBC_TUNABLES: "glibc.malloc.arena_max=1:glibc.malloc.tcache_count=0" } };

/** Do `work` with a daemon that serves `at`, and end it. */
async function serving(impl, { workspace, home, dir }, work, args = []) {
  const session = openSession({
    ...{ impl: impl === "node" ? "node" : binary, workspace, home, transcript: forgotten, panicLog: panicLog(dir) },
    env: { ...everyFeature, ...TIDY[impl] },
  });
  running.add(session);
  try {
    const daemon = await session.start({ args });
    const result = await work(daemon);
    await daemon.stop();
    return result;
  } finally {
    for (const { message, place } of panics(dir)) wrong(`the daemon panicked at ${place}: ${message}`);
    rmSync(panicLog(dir), { force: true });
    session.close();
    running.delete(session);
  }
}

/** A place where one load after another works: a store that a daemon has served once, and a copy to begin with. */
async function place(name) {
  const dir = join(top, name);
  rmSync(dir, { recursive: true, force: true });
  const [at, kept] = [join(dir, "at"), join(dir, "kept")];
  const [workspace, home] = [join(at, "workspace"), join(at, "home")];
  mkdirSync(home, { recursive: true });
  prepare(workspace);
  await serving("node", { workspace, home, dir }, () => {});
  const copy = (from, to) => {
    rmSync(to, { recursive: true, force: true });
    execFileSync("cp", ["-a", from, to]);
  };
  copy(at, kept);
  return { dir, workspace, home, restore: () => copy(kept, at) };
}

/** The readings of one load with one daemon. */
async function soak(load, impl, where) {
  const { workspace, home, restore, dir } = where;
  restore();
  load.prepare?.(workspace, home);
  const rounds = Number(flags.rounds ?? load.rounds);
  const warm = Math.ceil(rounds / 4);
  const every = Math.max(1, Math.floor((rounds - warm) / (READINGS - 1)));
  const work = async (daemon) => {
    const client = clientOf(daemon);
    const readings = [];
    /** A reading at rest: as few of everything as there were at first, or as few as `ms` bring. */
    const read = async (round, ms, more = 0) => {
      for (const until = Date.now() + ms; ;) {
        await pause(200);
        collect(daemon.pid);
        await pause(100);
        const now = { round, ...reading(daemon.pid, join(workspace, ".orrery")) };
        const back = (key) => now[key] <= (readings[0]?.[key] ?? Infinity) + more;
        if (["descriptors", "threads", "children"].every(back) || Date.now() > until) return now;
      }
    };
    const began = Date.now();
    for (let round = 1; round <= rounds; round++) {
      await load.round({ client, round });
      if (round >= warm && (round - warm) % every === 0) readings.push(await read(round, 1_000));
    }
    const ms = Date.now() - began;
    client.close();
    const rest = await read(rounds, REST_MS, 2);
    return { readings, rest, ms, rounds };
  };
  return serving(impl, { workspace, home, dir }, work, load.args);
}

/** What a daemon does in a minute in which nobody asks it anything. */
async function idle(impl, { workspace, home, dir, restore }) {
  restore();
  return serving(impl, { workspace, home, dir }, async ({ pid }) => {
    await pause(5_000); // Its start is over.
    const store = join(workspace, ".orrery");
    const [before, stored] = [use(pid), reading(pid, store)];
    await pause(IDLE_MS);
    const [after, storedNow] = [use(pid), reading(pid, store)];
    const used = Object.fromEntries(Object.entries(after).map(([key, value]) => [key, value - before[key]]));
    return { ...used, files: storedNow.files - stored.files, bytes: storedNow.bytes - stored.bytes };
  });
}

// ------------------------------------------------------------------------------- what is wrong

const HELD = ["memory", "helpers", "threads", "descriptors", "connections", "children"];
const STORED = ["files", "bytes"];

const amount = (key, value) => {
  if (!["memory", "helpers", "bytes"].includes(key)) return String(Math.round(value * 100) / 100);
  return Math.abs(value) >= 1_048_576 ? `${(value / 1_048_576).toFixed(1)}M` : `${(value / 1024).toFixed(1)}K`;
};

let faults = 0;
function wrong(what) {
  faults++;
  console.log(`  FAULT: ${what}`);
}

/** What descriptors there are at the end that were not there at first. */
function opened({ readings: [first], rest }) {
  const before = [...first.open];
  const fresh = rest.open.filter((kind) => !(before.includes(kind) && before.splice(before.indexOf(kind), 1)));
  return [...new Set(fresh)].map((kind) => `${fresh.filter((one) => one === kind).length} ${kind}`).join(", ");
}

/** The slopes of one language's readings, and what they are made of. */
function told(impl, { readings, rest, ms, rounds }) {
  const at = readings.map(({ round }) => round);
  const lines = [`  ${impl}: ${rounds} rounds in ${Math.round(ms / 1000)} s`];
  const slopes = {};
  for (const key of [...HELD, ...STORED]) {
    const values = readings.map((one) => one[key]);
    slopes[key] = slope(at, values);
    const all = new Set([...values, rest[key]]);
    const shown = all.size === 1 ? "always" : `${values.map((value) => amount(key, value)).join(" ")}, at the end`;
    lines.push(
      `    ${key.padEnd(11)} ${amount(key, slopes[key]).padStart(7)} a round: ${shown} ${amount(key, rest[key])}`,
    );
  }
  return { lines, slopes };
}

function judge(name, results) {
  const { about, units } = loads[name];
  const each = Object.entries(units).map(([unit, count]) => `${count} ${unit}`);
  console.log(`${name}: ${about} (a round has ${each.join(" and ")})`);
  const slopes = {};
  for (const [impl, result] of Object.entries(results)) {
    const { lines, slopes: of } = told(impl, result);
    slopes[impl] = of;
    console.log(lines.join("\n"));
  }
  const { rust, node } = results;
  for (const key of HELD) {
    // What a plugin holds is in the TypeScript daemon itself, and in a process beside the Rust daemon.
    const like = key === "helpers" ? "memory" : key;
    const [byNode, byRust] = [node && grows(like, node), rust && grows(key, rust)];
    if (byNode && like === key) console.log(`  The TypeScript daemon's ${key} grows.`);
    if (byRust && !(byNode && slopes.node[like] >= slopes.rust[key] / 2))
      wrong(`the Rust daemon's ${key} grows${key === "descriptors" ? `: ${opened(rust)}` : ""}`);
  }
  if (!rust || !node) return;
  // Of two stores with the same work in them, one may have a file or an event that the other has not yet.
  for (const key of STORED)
    if (slopes.rust[key] > slopes.node[key] * 1.03 + (key === "files" ? 0.5 : 512))
      wrong(`the Rust daemon's store grows faster: ${key}`);
}

/** An idle daemon of Rust may do a little more than one of TypeScript, not much more. */
const IDLE = { cpuMs: 200, wakeups: 500, writes: 20, written: 4_096, files: 0, bytes: 512 };
function judgeIdle(results) {
  console.log("idle: a minute in which nobody asks anything");
  for (const [impl, used] of Object.entries(results))
    console.log(
      `  ${impl}: ${Object.entries(used)
        .map(([key, value]) => `${key} ${value}`)
        .join(", ")}`,
    );
  for (const [key, more] of Object.entries(IDLE))
    if (results.rust && results.node && results.rust[key] > results.node[key] + more)
      wrong(`an idle Rust daemon: ${key}`);
}

const began = Date.now();
const waiting = positionals.length > 0 ? positionals : names;
// First, because nothing else goes on while it is made: a daemon would seem not to start in time.
const demoAt = join(top, "demo");
const demo = waiting.some((name) => loads[name]?.demo) && { ...demoStore(demoAt), dir: demoAt };
await Promise.all(
  Array.from({ length: Math.min(Number(flags.jobs), waiting.length) }, async (_, job) => {
    const where = await place(String(job));
    for (let name; (name = waiting.shift()) !== undefined;)
      try {
        const results = {};
        for (const impl of languages)
          results[impl] =
            name === "idle" ? await idle(impl, where) : await soak(loads[name], impl, loads[name].demo ? demo : where);
        if (name === "idle") judgeIdle(results);
        else judge(name, results);
      } catch (error) {
        wrong(`${name}: ${error.stack}`);
      }
  }),
);
leave();
console.log(
  `${faults === 0 ? "Nothing grows" : `Faults: ${faults}`}, in ${Math.round((Date.now() - began) / 1000)} s.`,
);
process.exit(faults === 0 ? 0 : 1);
