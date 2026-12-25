#!/usr/bin/env node
/**
 * Runs that outlive the language of their daemon: a person turns the `rust-daemon` flag on, or off again,
 * in the middle of work. `orrery serve` of one language is ended while runs are at a known point, and the
 * other language serves the same store and goes on with them. What clients then read, and every file that is
 * left, must be what two TypeScript daemons make of the same case.
 *
 *   npx tsc -b tsconfig.build.json && (cd rust && cargo build -p orrery-daemon)
 *   node rust/conformance/runs-takeover.mjs                            every case, both ways
 *   node rust/conformance/runs-takeover.mjs queue "agent turn"         some of them
 *   node rust/conformance/runs-takeover.mjs --first node               from TypeScript to Rust only
 *   node rust/conformance/runs-takeover.mjs --first node --second node TypeScript against itself
 *
 * Each case is played with SIGKILL and with SIGTERM; `--signal <name>` takes one of them. `--bin <path>` takes
 * another build, `--jobs <n>` plays that many cases at once (2), `--show <n>` prints more differences,
 * `--orders` the objects whose keys have another order, and `--dir <path>` works there and leaves the
 * transcripts and stores.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { openSession } from "./compare/daemon.mjs";
import { compareRuns } from "./compare/transcript.mjs";
import { contents } from "./compare/workspace.mjs";
import { panicLog, panics, unported } from "./program.mjs";
import { cases as runs } from "./runs-takeover/cases.mjs";
import { cases as kept } from "./runs-takeover/kept.mjs";
import { inOrder } from "./runs-takeover/order.mjs";
import { letFinish, writeWorkspace } from "./runs-takeover/workspace.mjs";

const cases = { ...runs, ...kept };
const LANGUAGES = ["node", "rust"];
const SIGNALS = ["SIGKILL", "SIGTERM"];
const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    first: { type: "string" },
    second: { type: "string" },
    signal: { type: "string" },
    bin: { type: "string", default: fileURLToPath(new URL("../target/debug/orrery-daemon", import.meta.url)) },
    jobs: { type: "string", default: "2" },
    show: { type: "string", default: "20" },
    orders: { type: "boolean", default: false },
    dir: { type: "string" },
  },
});
const oneOf = (what, name, known) => {
  if (name !== undefined && !known.includes(name))
    throw new Error(`no ${what} "${name}"; there are ${known.join(", ")}`);
};
for (const name of positionals) oneOf("case", name, Object.keys(cases));
for (const name of [flags.first, flags.second]) oneOf("language", name, LANGUAGES);
oneOf("signal", flags.signal, SIGNALS);
const other = (language) => LANGUAGES.find((one) => one !== language);
const pairs = LANGUAGES.filter((language) => language === (flags.first ?? language)).map((first) => [
  first,
  flags.second ?? other(first),
]);
const binary = resolve(flags.bin);
if (pairs.flat().includes("rust") && !existsSync(binary))
  throw new Error(`${binary} is missing: cargo build -p orrery-daemon`);

const top = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-runs-takeover-"));
const open = new Set();
const closeAll = () => {
  for (const session of open) session.close();
};
for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    closeAll();
    process.exit(1);
  });

/** `cp -a`, because a daemon refuses a private directory whose mode became an open one. */
const copy = (from, to) => {
  rmSync(to, { recursive: true, force: true });
  execFileSync("cp", ["-a", from, to]);
};

/** A place for one play at a time, always at the same path, which the configuration and the events hold. */
async function place(name) {
  const dir = join(top, name);
  rmSync(dir, { recursive: true, force: true });
  const at = join(dir, "at");
  const [workspace, home] = [join(at, "workspace"), join(at, "home")];
  mkdirSync(home, { recursive: true });
  writeWorkspace(workspace);
  // The store, its identity and the owner's token are the same for every play.
  const session = openSession({ impl: "node", workspace, home });
  open.add(session);
  await (await session.start()).stop();
  open.delete(session);
  copy(at, join(dir, "kept"));
  return { dir, workspace, home, restore: () => copy(join(dir, "kept"), at) };
}

/** The processes that `pid` began, and those that they did. */
function offspring(pid) {
  const all = execFileSync("ps", ["-eo", "pid=,ppid="], { encoding: "utf8" })
    .trim()
    .split("\n")
    .map((line) => line.trim().split(/\s+/).map(Number));
  const found = [pid];
  for (const parent of found) for (const [child, by] of all) if (by === parent) found.push(child);
  return found.slice(1);
}
const kill = (pid) => {
  try {
    process.kill(pid, "SIGKILL");
  } catch {
    // It ended by itself.
  }
};
const lives = (pid) => {
  try {
    process.kill(pid, 0);
    return !/^State:\s+Z/m.test(readFileSync(`/proc/${pid}/status`, "utf8"));
  } catch {
    return false;
  }
};

/** One case, with the daemon ended by `signal` and the languages of `pair` taking turns. */
async function play(kase, { dir, workspace, home, restore }, pair, signal) {
  restore();
  kase.prepare?.(workspace, home);
  const panicDir = join(dir, "panics");
  rmSync(panicDir, { recursive: true, force: true });
  mkdirSync(panicDir);
  const since = Date.now() - 1_000;
  const [transcript, files, troubles] = [[], [], []];
  const [sessions, daemons] = [new Set(), new Set()];
  let turn = 0;
  let serving;
  const serve = async () => {
    const impl = pair[turn++ % 2] === "node" ? "node" : binary;
    const session = openSession({
      ...{ impl, workspace, home, transcript, without },
      ...{ env: kase.env, panicLog: panicLog(panicDir) },
    });
    for (const set of [open, sessions]) set.add(session);
    daemons.add((serving = await session.start()));
    return serving;
  };
  const end = async (daemon) => {
    const began = offspring(daemon.pid);
    await daemon.stop(signal);
    // An agent that is not in a turn ends when it notices that its daemon has.
    let left = began.filter(lives);
    for (let since = Date.now(); left.length > 0 && Date.now() - since < 1_000;) {
      await new Promise((next) => setTimeout(next, 50));
      const still = left.filter(lives);
      if (still.length < left.length) [left, since] = [still, Date.now()];
    }
    daemon.record("the processes that outlive it", left.length);
    left.forEach(kill);
    files.push(...contents(workspace, `left ${turn}`));
  };
  const change = async () => {
    await end(serving);
    letFinish(workspace);
    return serve();
  };
  try {
    const daemon = await serve();
    await kase.play({ daemon, change, beside: serve, end, workspace, home });
    await serving.stop();
    files.push(...contents(workspace), ...contents(home, "home"));
  } catch (error) {
    const last = transcript.at(-1);
    troubles.push(`it could not go on after "${last?.step ?? "nothing"}": ${error.message}\n${short(last?.value)}`);
    // Daemons that still write leave nothing to compare.
    files.length = 0;
    for (const { pid } of daemons) offspring(pid).forEach(kill);
  } finally {
    for (const session of sessions) {
      session.close();
      open.delete(session);
    }
  }
  for (const { message, place } of panics(panicDir)) {
    const waits = unported(message);
    troubles.push(waits ? `not ported yet: ${waits} (${place})` : `it panicked at ${place}: ${message}`);
  }
  return { since, until: Date.now() + 1_000, ...inOrder(transcript, files), troubles };
}

const short = (value) => {
  const text = typeof value === "string" ? value : (JSON.stringify(value) ?? "nothing");
  return text.length > 300 ? `${text.slice(0, 300)}…` : text;
};

/** The parts that the Rust daemons said they do not have yet: a case that needs one of them fails. */
const without = new Set();
let failed = 0;
async function check(name, where) {
  const kase = cases[name];
  for (const signal of SIGNALS.filter((one) => one === (flags.signal ?? one))) {
    let measure;
    for (const pair of [undefined, ...pairs]) {
      const title = `${name}, ${signal}, ${pair ? pair.join(" then ") : "node twice, to compare with"}`;
      const began = Date.now();
      const played = await play(kase, where, pair ?? ["node", "node"], signal);
      if (flags.dir) {
        const file = `${name} ${signal} ${pair?.join("-") ?? "measure"}.json`.replaceAll(/[ ']/g, "-");
        writeFileSync(join(top, file), JSON.stringify(played, undefined, 2));
      }
      const lines = played.troubles.map((text) => `  ${text.trimEnd().replaceAll("\n", "\n  ")}`);
      if (!pair) {
        measure = played;
        if (lines.length === 0) continue;
        failed++;
        console.log([`FAILED ${title}`, ...lines].join("\n"));
        break;
      }
      const against = played.files.length > 0 ? measure : { ...measure, files: [] };
      const { differences, reordered } = compareRuns(against, played, new Set());
      const ok = differences.length === 0 && lines.length === 0;
      if (!ok) failed++;
      for (const { path, left, right } of differences.slice(0, Number(flags.show)))
        lines.push(`  ${path}\n    alone     ${short(left)}\n    together  ${short(right)}`);
      if (flags.orders)
        for (const { path, left, right } of reordered) lines.push(`  ${path}\n    ${left}\n    ${right}`);
      const count = ok
        ? `${played.transcript.length} steps, ${played.files.length} files`
        : `${differences.length} differences`;
      console.log([`${ok ? "ok    " : "FAILED"} ${title}: ${count} (${Date.now() - began} ms)`, ...lines].join("\n"));
    }
  }
}

const waiting = positionals.length > 0 ? positionals : Object.keys(cases);
try {
  await Promise.all(
    Array.from({ length: Math.min(Number(flags.jobs), waiting.length) }, async (_, job) => {
      const where = await place(String(job));
      for (let name; (name = waiting.shift()) !== undefined;) await check(name, where);
    }),
  );
} finally {
  closeAll();
  if (!flags.dir) rmSync(top, { recursive: true, force: true });
}
for (const part of without) console.log(`Rust goes without ${part}`);
process.exitCode = failed > 0 ? 1 : 0;
