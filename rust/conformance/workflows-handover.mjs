#!/usr/bin/env node
/**
 * The made-up workflows of rust/vectors/engine/workflows.mjs over stores on a disk, each call of a run (start, run,
 * answer, review, resume, recovery) made by a process of its own: of the TypeScript engine, or of the Rust one, as a
 * seed has it. Many of them die in the middle. What comes of it must be what comes of TypeScript processes alone,
 * and both languages must read the same from the files at the end.
 *
 *   (cd rust && cargo test -p orrery-engine --test made_up --no-run)   says which program it built
 *   node --import tsx rust/conformance/workflows-handover.mjs --bin <that program> [--from 1] [--stories 100]
 *
 * `--only <case>` plays one story and leaves its files, `--group run|agents|wide|given|binary|limited` takes one
 * kind of story, `--lead rust` gives every call to Rust.
 */
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, parseArgs } from "node:util";
import { needsEffectReview } from "@orrery/core";
import { fileStores, memoryStores, sqliteStores } from "@orrery/store";
import { withPrompts } from "../vectors/engine/agents.mjs";
import { workflows } from "../vectors/engine/workflows.mjs";
import {
  answerTo,
  bodies,
  family,
  installation,
  limitsOf,
  normal,
  story,
  withLimits,
} from "../vectors/engine/workflows.rec.mjs";

const ROOT = fileURLToPath(new URL("../..", import.meta.url));
const { values: flags } = parseArgs({
  options: {
    bin: { type: "string" },
    from: { type: "string", default: "1" },
    stories: { type: "string", default: "100" },
    group: { type: "string" },
    lead: { type: "string" },
    only: { type: "string" },
  },
});
const GROUPS = {
  run: {},
  agents: { agents: true },
  wide: { agents: true, wide: true },
  given: { agents: true, wide: true, given: true },
  binary: { agents: true, wide: true, given: true, binary: true },
  limited: { agents: true, wide: true, limited: true },
};
const ENDED = ["completed", "failed", "cancelled"];

/** From 0 to 1, the same for the same seed. */
function seeded(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), state | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

/* ---- a process ---- */

/** One call by the TypeScript engine, with nothing but the files and what the agents were left with. */
const byNode = (request) => (request.input.limit ? withLimits(() => callOfNode(request)) : callOfNode(request));

async function callOfNode({ input, dir, backend, runId, agents: from, crash, call: [name, ...args] }) {
  const open = (clock) => {
    const stores = backend === "sqlite" ? sqliteStores(dir, { clock }) : fileStores(dir, clock);
    // Whoever held a lease has died, or has ended.
    return { ...stores, leases: memoryStores(clock).leases };
  };
  const here = installation(input, [crash], open, from);
  here.runId = runId;
  const { vars, overrides, actor, note, limit } = input;
  const engine = here.engine();
  let value;
  const calls = {
    start: () =>
      engine.startRun({ workflowId: "main", vars, overrides, actor, turnLimit: limit }).then((id) => void (value = id)),
    run: () => engine.run(...args),
    resume: () => engine.resume(...args),
    answer: (id, answer) => engine.answer(id, answer, undefined, note, undefined, actor),
    review: (id, step) => engine.reviewEffect(id, step, "run-again", { note: "It did nothing." }),
    recover: (runId, checkpoint) =>
      engine.startCheckpointAttempt({ runId, checkpoint, actor }).then((id) => void (value = id)),
  };
  const looks = {
    runs: () => here.stores().events.listRuns(),
    story: async (id) => {
      const runs = await story(here.stores(), id);
      const states = await Promise.all((await family(here.stores(), id)).map((id) => engine.getState(id)));
      return { runs, states, bodies: await bodies(here.stores(), runs), limits: await limitsOf(here, id) };
    },
    look: async (id) => {
      const { run, stepOrder } = await engine.getState(id);
      const [asked] = await engine.pendingInputs();
      const doubts = [];
      for (const of of await family(here.stores(), id)) {
        const { steps, stepOrder } = await engine.getState(of);
        for (const step of stepOrder) if (needsEffectReview(steps[step])) doubts.push([of, step]);
      }
      return { status: run.status, stepOrder, asked: asked && { id: asked.id, options: asked.options }, doubts };
    },
  };
  if (calls[name]) await here.call(name, calls[name](...args));
  else value = await looks[name](...args);
  const died = here.steps[0]?.[1] === "died";
  const { agents } = here;
  here.stores().close?.();
  return {
    said: here.steps[0],
    value,
    left: died ? undefined : here.left(),
    agents: agents?.state(),
    heard: agents?.heard,
  };
}

/** A program that makes one call after another by the Rust engine, each with an engine of its own. */
function rustProgram() {
  const args = ["relay::plays_the_calls_it_is_given", "--exact", "--nocapture", "--test-threads=1"];
  const env = { ...process.env, MADE_UP_RELAY: "1" };
  const child = spawn(flags.bin, args, { cwd: join(ROOT, "rust"), env, stdio: ["pipe", "pipe", "pipe"] });
  let errors = "";
  child.stderr.on("data", (text) => (errors = (errors + text).slice(-4000)));
  const lines = createInterface({ input: child.stdout });
  const waiting = [];
  lines.on("line", (line) => line.startsWith("@@") && waiting.shift()?.resolve(JSON.parse(line.slice(2))));
  child.once("close", (code) =>
    waiting.splice(0).forEach(({ reject }) => reject(new Error(`exit ${code}: ${errors}`))),
  );
  return {
    ask: (request) =>
      new Promise((resolve, reject) => {
        waiting.push({ resolve, reject });
        child.stdin.write(JSON.stringify(request) + "\n");
      }),
    end: () => child.stdin.end(),
  };
}

/* ---- a story ---- */

/** `input` played in `dir`; `next` says who makes the next call, `readers` read what came of it. */
async function play(input, dir, backend, next, readers) {
  mkdirSync(dir, { recursive: true });
  const crashes = [input.crash, input.crashAgain].filter(Boolean);
  const { crash: _, crashAgain: __, ...rest } = input;
  const steps = [];
  const heard = [];
  let agents;
  /** The run that all others are part of. */
  const main = {};
  const ask = async (...call) => {
    const dies = !["runs", "story", "look"].includes(call[0]);
    const crash = dies ? crashes[0] : undefined;
    const by = next();
    const told = await by({ input: { ...rest, crash }, dir, backend, runId: main.id, agents, crash, call });
    if (told.said) steps.push(told.said);
    if (told.said?.[1] === "died") crashes.shift();
    else if (told.left) crashes[0] = told.left;
    agents = told.agents ?? agents;
    heard.push(...(told.heard ?? []));
    return told.value ?? undefined;
  };
  const pending = [...input.answers];
  const goOn = async (id) => {
    await ask("run", id);
    for (let turn = 0; turn < 12; turn++) {
      const { status, asked, doubts } = await ask("look", id);
      if (ENDED.includes(status)) break;
      if (asked && pending.length > 0) await ask("answer", asked.id, answerTo(asked, pending.shift()));
      for (const doubt of doubts) await ask("review", ...doubt);
      await ask("resume", id);
    }
  };
  main.id = (await ask("start")) ?? (await ask("runs"))[0];
  const runId = main.id;
  const runs = [];
  const limits = [];
  const read = async (id) => {
    const request = { input: rest, dir, backend, runId: main.id, agents, call: ["story", id] };
    const read = [];
    for (const by of readers) read.push(JSON.parse(JSON.stringify((await by(request)).value)));
    for (const other of read.slice(1))
      if (!isDeepStrictEqual(other, read[0])) {
        writeFileSync(join(dir, "read.json"), JSON.stringify(read, null, 1));
        throw new Error(`the languages read ${id} differently: ${join(dir, "read.json")}`);
      }
    runs.push(...read[0].runs);
    limits.push(...read[0].limits);
  };
  if (runId) {
    await goOn(runId);
    await read(runId);
    if (input.recover !== undefined) {
      const { stepOrder } = await ask("look", runId);
      const from = input.recover === "latest" ? undefined : stepOrder[input.recover];
      const again = await ask("recover", runId, from);
      if (again) {
        await goOn(again);
        await read(again);
      }
    }
  }
  return normal({ steps, runs: runs.map((events) => withPrompts(events, heard)), heard, limits });
}

/** Where two stories part. */
function parting(expected, actual) {
  for (const [place, of] of [
    ["heard", (story) => story.heard],
    ...expected.runs.map((_, i) => [`run ${i}, event`, (story) => story.runs[i] ?? []]),
    ["call", (story) => story.steps],
    ["what is left of the turns of run", (story) => story.limits],
  ]) {
    const [a, b] = [of(expected), of(actual)];
    for (let i = 0; i < Math.max(a.length, b.length); i++)
      if (!isDeepStrictEqual(a[i], b[i]))
        return `${place} ${i}\n  TypeScript ${JSON.stringify(a[i])}\n  both       ${JSON.stringify(b[i])}`;
  }
  return "the number of runs";
}

/* ---- all of them ---- */

const home = mkdtempSync(join(tmpdir(), "handover-"));
const rust = rustProgram();
const first = Number(flags.only ?? flags.from);
const count = flags.only ? 1 : Number(flags.stories);
const tally = { same: 0, unsteady: 0, differ: 0, calls: { node: 0, rust: 0 } };
for (let seed = first; seed < first + count; seed++) {
  const group = flags.group ?? Object.keys(GROUPS)[seed % Object.keys(GROUPS).length];
  const input = JSON.parse(JSON.stringify(workflows(seeded(seed), { crash: seed % 3 !== 0, ...GROUPS[group] })));
  const random = seeded(seed ^ 0x5bd1e995);
  const backend = random() < 0.5 ? "sqlite" : "file";
  const alone = (n) => play(input, join(home, `${seed}-alone-${n}`), backend, () => byNode, [byNode]);
  const either = () => {
    const lead = flags.lead ?? (random() < 0.5 ? "rust" : "node");
    tally.calls[lead]++;
    return lead === "rust" ? rust.ask : byNode;
  };
  const both = (n) => play(input, join(home, `${seed}-both-${n}`), backend, either, [byNode, rust.ask]);
  const [expected, actual] = [await alone(0), await both(0)];
  let same = isDeepStrictEqual(expected, actual);
  // With files, which of two branches is first may depend on the disk: then neither play is the only right one.
  const [all, mixed] = [[expected], [actual]];
  for (let n = 1; !same && n < 6; n++) {
    all.push(await alone(n));
    mixed.push(await both(n));
    same = all.some((a) => mixed.some((b) => isDeepStrictEqual(a, b)));
  }
  const steady = all.every((one) => isDeepStrictEqual(one, expected));
  if (same) tally.same++;
  else if (steady) tally.differ++;
  else tally.unsteady++;
  if (!same) {
    console.log(`--- ${seed} (${group}, ${backend})${steady ? "" : ", not steady"}: ${parting(expected, actual)}`);
    writeFileSync(join(home, `${seed}.json`), JSON.stringify({ input, expected, actual }, null, 1));
  } else if (!flags.only)
    for (let n = 0; n < 6; n++)
      for (const kind of ["alone", "both"])
        rmSync(join(home, `${seed}-${kind}-${n}`), { recursive: true, force: true });
}
rust.end();
console.log(JSON.stringify(tally));
if (tally.differ + tally.unsteady === 0 && !flags.only) rmSync(home, { recursive: true });
else console.log(home);
process.exit(tally.differ > 0 ? 1 : 0);
