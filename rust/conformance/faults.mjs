#!/usr/bin/env node
/**
 * What becomes of a person's work when the machine fails the daemon: a full disk, a file system that turns
 * read-only, files that are taken away, too few descriptors or processes, a clock that jumps. Each case is
 * played with `orrery serve` of each language, which must answer, log and keep the same as the TypeScript does.
 * Then the trouble is over, and a daemon of the other language must read the store and work with it.
 *
 *   npx tsc -b tsconfig.build.json && (cd rust && cargo build -p orrery-daemon)
 *   node rust/conformance/faults.mjs                       every case
 *   node rust/conformance/faults.mjs "a torn line"         some of them
 *   node rust/conformance/faults.mjs --only node           the TypeScript daemon against itself
 *
 * Linux and root only: the disks are small file systems, in a mount namespace that ends with this program.
 * `--bin <path>` takes another build, `--jobs <n>` plays that many cases at once (2), `--show <n>` prints more
 * differences, `--orders` the objects whose keys have another order, and `--dir <path>` works there and
 * leaves the transcripts.
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { openSession } from "./compare/daemon.mjs";
import { compareRuns } from "./compare/transcript.mjs";
import { contents } from "./compare/workspace.mjs";
import { cases, isJson, rests, TooSlow } from "./faults/cases.mjs";
import { Clock, Disk } from "./faults/machine.mjs";
import { panicLog, panics, unported } from "./program.mjs";
import { ends, story } from "./runs-takeover/cases.mjs";
import { inOrder } from "./runs-takeover/order.mjs";
import { letFinish, writeWorkspace } from "./runs-takeover/workspace.mjs";

const APART = "ORRERY_FAULTS_APART";
if (process.platform !== "linux" || process.getuid() !== 0) {
  console.error("faults.mjs mounts small disks and changes limits, so it needs Linux and root.");
  process.exit(2);
}
if (!process.env[APART]) {
  // Its mounts are nobody else's, and are gone when it is, however it ends.
  const own = ["--mount", "--propagation", "private", process.execPath, ...process.execArgv, ...process.argv.slice(1)];
  process.execve("/usr/bin/unshare", ["unshare", ...own], { ...process.env, [APART]: "1" });
}

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    only: { type: "string" },
    bin: { type: "string", default: fileURLToPath(new URL("../target/debug/orrery-daemon", import.meta.url)) },
    jobs: { type: "string", default: "2" },
    show: { type: "string", default: "20" },
    orders: { type: "boolean", default: false },
    dir: { type: "string" },
  },
});
for (const name of positionals)
  if (!cases[name]) throw new Error(`no case "${name}"; there are ${Object.keys(cases).join(", ")}`);
if (flags.only !== undefined && !["node", "rust"].includes(flags.only)) throw new Error("--only takes node or rust");
const binary = resolve(flags.bin);
/** Who meets the trouble, and who takes the store over. */
const PAIRS = { node: [["node", "node"]], rust: [["rust", "rust"]] }[flags.only] ?? [
  ["rust", "node"],
  ["node", "rust"],
];
if (PAIRS.flat().includes("rust") && !existsSync(binary))
  throw new Error(`${binary} is missing: cargo build -p orrery-daemon`);

const top = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-faults-"));
const open = new Set();
const disks = new Set();
const tidyUp = () => {
  for (const session of open) session.close();
  for (const disk of disks) disk.remove();
  if (!flags.dir) rmSync(top, { recursive: true, force: true });
};
for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    tidyUp();
    process.exit(1);
  });

/** Agents write beside the store, on a disk of their own, so that only the daemon meets the trouble. */
const asides = (workspace) => [join(workspace, "agent"), join(workspace, "written")];

/** A place for one play at a time, always at the same path, which the configuration and the events hold. */
async function place(name) {
  const dir = join(top, name);
  rmSync(dir, { recursive: true, force: true });
  const [at, kept] = [join(dir, "at"), join(dir, "kept")];
  const [workspace, home] = [join(at, "workspace"), join(at, "home")];
  mkdirSync(home, { recursive: true });
  writeWorkspace(workspace);
  const written = join(workspace, "workflows");
  execFileSync("sed", [
    "-i",
    "s,\\.orrery/written/,written/,",
    ...execFileSync("find", [written, "-name", "*.yaml"], { encoding: "utf8" }).trim().split("\n"),
  ]);
  // The store, its identity and the owner's token are the same for every play.
  const session = openSession({ impl: "node", workspace, home });
  open.add(session);
  await (await session.start()).stop();
  open.delete(session);
  execFileSync("mv", [at, kept]);
  const disk = new Disk(at);
  disks.add(disk);
  const renew = () => {
    disk.renew();
    // `cp -a`, because a daemon refuses a private directory whose mode became an open one.
    execFileSync("cp", ["-a", `${kept}/.`, at]);
    for (const path of asides(workspace)) disk.aside(path);
  };
  return { dir, workspace, home, disk, renew };
}

/**
 * What may not be so whatever went wrong, in either language: something that a daemon said was done is gone,
 * a log has a line that nobody can read, or a lock is held for ever.
 */
function broken(kase, transcript, workspace) {
  if (kase.ruined) return [];
  const found = [];
  const next = transcript.findLastIndex(({ step }) => step === "the local owner's token");
  const kept = new Set();
  for (const { value } of transcript.slice(next))
    for (const { type, runId, payload } of value.body?.result?.events ?? [])
      kept.add(runId).add(type === "human.answered" && payload.requestId);
  for (const { step, value } of transcript.slice(0, next)) {
    const { ok, result } = value?.body ?? {};
    const [method] = step.split(" ");
    if (!ok || result.failure || kase.forgets) continue;
    if (["runs.admit", "runs.start", "requests.submit"].includes(method) && !kept.has(result.runId))
      found.push(`${result.runId} was started and is gone`);
    if (method === "inputs.answer" && !kept.has(result.requestId))
      found.push(`${result.requestId} was answered and the answer is gone`);
  }
  for (const entry of readdirSync(workspace, { recursive: true, withFileTypes: true })) {
    const path = join(entry.parentPath, entry.name);
    if (entry.isDirectory() && entry.name.endsWith(".lock")) found.push(`${path} is held for ever`);
    if (!entry.isFile() || !entry.name.endsWith(".jsonl")) continue;
    const unreadable = readFileSync(path, "utf8")
      .split("\n")
      .filter((line) => line !== "" && !isJson(line));
    if (unreadable.length > 0) found.push(`${path} has ${unreadable.length} lines that nobody can read`);
  }
  return found;
}

/** One case: the first of `pair` meets the trouble, and the second takes over what is left. */
async function play(kase, where, pair, tries = 4) {
  const { dir, workspace, home, disk, renew } = where;
  renew();
  if (kase.turnMs) {
    const file = join(workspace, "playbook.json");
    const playbook = JSON.parse(readFileSync(file, "utf8"));
    playbook.kinds.report[0].delayMs = kase.turnMs;
    writeFileSync(file, JSON.stringify(playbook));
  }
  kase.prepare?.(workspace);
  const panicDir = join(dir, "panics");
  rmSync(panicDir, { recursive: true, force: true });
  mkdirSync(panicDir, { mode: 0o777 });
  const clock = kase.clock && new Clock(dir);
  const since = Date.now() - 3_700_000;
  const [transcript, files, troubles, sessions] = [[], [], [], []];
  let tooSlow = false;
  const serve = async (language) => {
    const session = openSession({
      ...{ impl: language === "node" ? "node" : binary, workspace, home, transcript, without },
      ...{ env: { ...kase.env, ...clock?.env }, through: kase.through?.(workspace), panicLog: panicLog(panicDir) },
    });
    open.add(session);
    sessions.push(session);
    return session.start();
  };
  try {
    const daemon = await serve(pair[0]);
    const later = [];
    await kase.play({ daemon, disk, clock, workspace, home, later });
    await daemon.stop();
    files.push(...contents(workspace, "left"));
    letFinish(workspace);
    const next = await serve(pair[1]);
    const { result: listed } = await next.call("runs.list", {});
    if (!listed && !kase.ruined) throw new Error("the runs cannot be listed any more");
    for (const { id } of listed?.runs.toReversed() ?? []) await story(next, id);
    for (const [method, params] of later) {
      const { result, ok } = await next.call(method, params);
      const runId = params.runId ?? result?.runId;
      if (!ok || result.failure) continue;
      await rests(next, runId);
      await story(next, runId);
    }
    const after = await next.call("runs.admit", { workflowId: "quick", vars: { topic: "what comes after" } });
    if (!after.ok && !kase.ruined) throw new Error("no run can be started any more");
    if (after.ok) {
      await ends(next, after.result.runId);
      await story(next, after.result.runId);
    }
    await next.stop();
    troubles.push(...broken(kase, transcript, workspace));
    files.push(...contents(workspace), ...contents(home, "home"));
  } catch (error) {
    tooSlow = error instanceof TooSlow;
    const last = transcript.at(-1);
    troubles.push(`it could not go on after "${last?.step ?? "nothing"}": ${error.stack}\n${short(last?.value)}`);
    // Daemons that still write leave nothing to compare.
    files.length = 0;
  } finally {
    for (const session of sessions) {
      session.close();
      open.delete(session);
    }
  }
  if (tooSlow && tries > 1) {
    if (flags.dir) console.log(`again, because ${troubles[0].split("\n")[0]}`);
    return play(kase, where, pair, tries - 1);
  }
  for (const { message, place } of panics(panicDir)) {
    const waits = unported(message);
    troubles.push(waits ? `not ported yet: ${waits} (${place})` : `it panicked at ${place}: ${message}`);
  }
  return { since, until: Date.now() + 3_700_000, ...evenOut(transcript, files, kase.whole), troubles };
}

/**
 * What is left to speed and to the order of an event's fields. A daemon looks for continuations every five
 * seconds, whatever else it does. It says at each reading that a line is cut short, and how often this script
 * reads depends on how fast it is. Where the line is cut depends on what is first in it. In a case where nothing
 * cuts a line short, a daemon that says so has read a line that crosses a page while the line was written.
 */
function evenOut(transcript, files, whole) {
  for (const { value } of transcript) {
    if (!Array.isArray(value?.stderr)) continue;
    const looks = ({ line }) => line?.includes("Continuation recovery ");
    const said = new Set();
    value.stderr = [...value.stderr.filter(looks), ...value.stderr.filter((entry) => !looks(entry))].filter((entry) => {
      if (!entry.line?.endsWith("skipping a line that is not JSON")) return true;
      const same = entry.fields.file;
      return !whole && !said.has(same) && said.add(same);
    });
  }
  for (const { step, value } of files)
    if (/runs\/[^/]+\.jsonl$/.test(step) && value.lines)
      value.lines = value.lines.map((line) => (typeof line === "string" && line !== "" ? "an event cut short" : line));
  return inOrder(transcript, files);
}

const short = (value) => {
  const text = typeof value === "string" ? value : (JSON.stringify(value) ?? "nothing");
  return text.length > 400 ? `${text.slice(0, 400)}…` : text;
};

/** The parts that the Rust daemons said they do not have yet: a case that needs one of them fails. */
const without = new Set();
let failed = 0;
async function check(name, where) {
  const kase = cases[name];
  const missing = kase.needs?.();
  if (missing) return console.log(`left out ${name}: it needs ${missing}`);
  let measure;
  for (const pair of [undefined, ...PAIRS]) {
    const title = `${name}, ${pair ? `${pair[0]}, taken over by ${pair[1]}` : "node twice, to compare with"}`;
    const began = Date.now();
    const played = await play(kase, where, pair ?? ["node", "node"]);
    if (flags.dir) {
      const file = `${name} ${pair?.join("-") ?? "measure"}.json`.replaceAll(/[ ':]+/g, "-");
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
    if (flags.orders) for (const { path, left, right } of reordered) lines.push(`  ${path}\n    ${left}\n    ${right}`);
    const count = ok
      ? `${played.transcript.length} steps, ${played.files.length} files`
      : `${differences.length} differences`;
    console.log([`${ok ? "ok    " : "FAILED"} ${title}: ${count} (${Date.now() - began} ms)`, ...lines].join("\n"));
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
  tidyUp();
}
for (const part of without) console.log(`Rust goes without ${part}`);
process.exitCode = failed > 0 ? 1 : 0;
