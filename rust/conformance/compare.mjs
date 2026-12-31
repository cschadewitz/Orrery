#!/usr/bin/env node
/**
 * Runs the same requests against two daemons on copies of one store, and shows where they differ:
 * status, headers, answers, pushed messages, output, exit and every file they leave behind.
 *
 *   node rust/conformance/compare.mjs                        every scenario, TypeScript against Rust
 *   node rust/conformance/compare.mjs reads refusals         some of them
 *   node rust/conformance/compare.mjs --against node         TypeScript against itself: must be equal
 *
 * `--bin <path>` compares another build, `--flags <a,b>` turns incubating and experimental flags on,
 * `--show <n>` prints more differences, `--orders` prints which objects have their keys in another order,
 * and `--share 2/4` plays the second quarter of the scenarios. `--lane 1/2` plays one half of that share, for two
 * comparisons that run beside each other on one machine, each in a directory of its own.
 * `--sqlite` gives both a store that `orrery store sqlite convert` has made, and compares what its database holds.
 * `--dir <path>` works there and leaves the transcripts and the store, which the next comparison in that
 * directory uses again.
 * `--receipts <path>` leaves there what each two plays that did not agree have done, also where a daemon then plays
 * again, in words that hold no secret.
 */
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { BUILT, panics, requireBuild, unported } from "./program.mjs";
import { shareOf } from "./share.mjs";
import { onlyAsides } from "./compare/asides.mjs";
import { NotRust, openSession } from "./compare/daemon.mjs";
import { closeStores } from "./compare/stores.mjs";
import { receiptOf } from "./compare/receipts.mjs";
import { Left } from "./compare/systems.mjs";
import { compareRuns } from "./compare/transcript.mjs";
import { isSame, notedLate } from "./compare/verdict.mjs";
import { contents, demoStore, notesLost } from "./compare/workspace.mjs";

const SCENARIOS = new URL("compare/scenarios/", import.meta.url);
const names = readdirSync(SCENARIOS)
  .filter((name) => name.endsWith(".mjs"))
  .map((name) => name.slice(0, -4));

/** The slow ones, by GitHub's Linux machines: `--share` deals them out evenly. The others take about half a minute. */
const MINUTES = {
  authority: 8,
  "asks-ended": 7.5,
  "claude-made-up": 7,
  "judge-claude": 6.5,
  "phone-alerts": 6.5,
  "ssh-hosts": 6.5,
  claude: 5,
  delegations: 5,
  "delegations-taken": 5,
  "claude-stood-still": 4.5,
  "judge-agent-claude": 4.5,
  "judge-setup": 4.5,
  "damaged-store": 3.5,
  "wire-fleet": 3.5,
  "agent-commands": 3,
  "delegations-bridged": 3,
  "hook-answers": 3,
  "hook-tools": 3,
  "runs-cut-off": 3,
  "tailnet-ingress": 3,
  "acp-random": 2.5,
  "coordinator-commands": 2.5,
  "delegations-pooled": 2.5,
  "hooks-random": 2.5,
  "judge-agent": 2.5,
  permissions: 2.5,
  "wire-coordinator-link-issued": 2.5,
  "coordinator-crashes": 2,
  files: 2,
  "hook-commands": 2,
  "phones-handover": 2,
  "wire-coordinator-link-records": 2,
  "wire-coordinator-link-watches": 2,
  "wire-coordinator-linked-ends": 2,
  "wire-evals": 2,
  "wire-remotes": 2,
  "workflow-steps": 2,
  "dashboard-commands": 1.5,
  "dashboard-lan": 1.5,
  "plugin-hosts": 1.5,
  "evals-cuts": 2,
  "evals-random": 1.5,
  "evals-worktrees": 1.5,
  grants: 1.5,
  "hook-programs": 1.5,
  "hooks-handover": 1.5,
  judge: 1.5,
  program: 1.5,
  startup: 1.5,
  "stopped-as-a-service": 1.5,
  "stood-still": 1.5,
  triggers: 1.5,
  watchers: 1.5,
  "wire-cli-peers": 1.5,
  "wire-cli-ui": 1.5,
  "wire-coordinator-link-watch-ends": 1.5,
};

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    against: { type: "string", default: "rust" },
    bin: { type: "string", default: BUILT },
    flags: { type: "string", default: "" },
    show: { type: "string", default: "20" },
    orders: { type: "boolean", default: false },
    share: { type: "string" },
    lane: { type: "string" },
    sqlite: { type: "boolean", default: false },
    dir: { type: "string" },
    receipts: { type: "string" },
  },
});
/**
 * The scenarios that ask for a port by its number. Two of them at once on one machine could meet there, so they
 * all go to the first lane, where one plays after the other.
 */
const FIXED_PORTS = new Set(["dashboard-lan", "startup", "wire-dashboard-lan", "wire-remotes", "wire-session"]);
const weight = (name) => MINUTES[name] ?? 0.5;
const shared = shareOf(positionals.length > 0 ? positionals : names, flags.share, weight);
const laned = new Set(
  shareOf(
    shared.filter((name) => !FIXED_PORTS.has(name)),
    flags.lane,
    weight,
  ),
);
const chosen =
  flags.lane === undefined
    ? shared
    : shared.filter((name) => laned.has(name) || (FIXED_PORTS.has(name) && flags.lane.startsWith("1/")));
for (const name of chosen)
  if (!names.includes(name)) throw new Error(`no scenario "${name}"; there are ${names.join(", ")}`);
const other = flags.against === "node" ? "node" : resolve(flags.bin);
if (other !== "node" && !existsSync(other)) throw new Error(`${other} is missing: cargo build -p orrery-daemon`);
requireBuild();

let session;
for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    session?.close();
    process.exit(1);
  });

// On Windows below the person's own folder: Orrery keeps nothing of a person where other accounts can write, and
// on a second drive they can.
const parent = process.platform === "win32" ? homedir() : tmpdir();
const work = flags.dir ? resolve(flags.dir) : mkdtempSync(join(parent, "orrery-compare-"));
let store;

/**
 * One scenario on one daemon: its transcript, the store it left and how the daemon failed, if it did.
 * Only the Rust daemon may fail here: the TypeScript one is the measure.
 */
async function play(scenario, impl) {
  store.restore();
  const { workspace, home } = store;
  await scenario.prepare?.(workspace, home);
  const notes = join(work, "notes");
  rmSync(notes, { recursive: true, force: true });
  mkdirSync(notes);
  const since = Date.now() - 1_000;
  const env = {
    ...scenario.env,
    ...(flags.flags && { ORRERY_INCUBATING: flags.flags, ORRERY_EXPERIMENTAL: flags.flags }),
  };
  const result = { since, transcript: [], files: [], troubles: [] };
  const without = new Set();
  session = openSession({ impl, workspace, home, notes, env, without });
  result.transcript = session.transcript;
  let reached;
  try {
    if (scenario.session) await scenario.session(session);
    else {
      const daemon = await session.start({ args: scenario.args });
      try {
        await scenario.run(daemon);
      } catch (error) {
        // Stopping it is a step too, and says nothing about this.
        reached = session.transcript.at(-1);
        throw error;
      } finally {
        await daemon.stop();
      }
    }
  } catch (error) {
    if (error instanceof NotRust || error instanceof Left) throw error;
    const last = reached ?? session.transcript.at(-1);
    const trouble = `it could not go on after "${last?.step ?? "nothing"}": ${error.message}`;
    if (impl === "node") throw new Error(`${trouble}\n${JSON.stringify(last?.value)}`, { cause: error });
    result.troubles.push(trouble);
  } finally {
    session.close();
    await closeStores();
  }
  for (const part of without) result.troubles.push(`it goes without ${part}`);
  for (const { message, place } of panics(notes)) {
    const waits = unported(message);
    result.troubles.push(waits ? `not ported yet: ${waits} (${place})` : `it panicked at ${place}: ${message}`);
  }
  result.until = Date.now() + 1_000;
  result.files = [...contents(workspace), ...contents(home, "home")];
  return result;
}

/**
 * On Windows a program that ends may hold its directory for a moment longer. What it holds for good stays, and
 * says nothing about the scenarios.
 */
function tidy() {
  try {
    rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  } catch (error) {
    if (process.platform !== "win32") throw error;
    console.log(`left behind ${work}: ${error.message}`);
  }
}

const short = (value) => {
  const text = typeof value === "string" ? value : (JSON.stringify(value) ?? "nothing");
  return text.length > 300 ? `${text.slice(0, 300)}…` : text;
};

/** With `--dir`, what one side did stays there. */
function keep(name, side, result) {
  mkdirSync(join(work, name), { recursive: true });
  writeFileSync(join(work, name, `${side}.json`), JSON.stringify(result, undefined, 2));
}

/** With `--receipts`, what the plays that did not agree have done stays there. */
function keepReceipt(name, plays) {
  if (!flags.receipts) return;
  mkdirSync(flags.receipts, { recursive: true });
  const nth = readdirSync(flags.receipts).filter((file) => file.startsWith(`${name}.`)).length + 1;
  writeFileSync(join(flags.receipts, `${name}.${nth}.json`), JSON.stringify(receiptOf(plays), undefined, 2));
}

/** What `one` was refused and `other` was not, with the reason: all that follows may differ for that alone. */
const refusals = (one, other) =>
  one.transcript.flatMap(({ step, value }, i) => {
    const { step: beside, value: answered } = other.transcript[i] ?? {};
    return step === beside && value?.body?.ok === false && answered?.body?.ok === true
      ? [`${step}: ${JSON.stringify(value.body.error)}`]
      : [];
  });

/** Plays the scenario `name` on both daemons and tells what differs. Whether nothing did. */
async function compared(name) {
  const scenario = await import(new URL(`${name}.mjs`, SCENARIOS).href);
  // Real agents are not in every checkout: `needs` are the variables that name the programs, `programs` their paths.
  const unnamed = (scenario.needs ?? []).filter((variable) => !process.env[variable]);
  if (unnamed.length > 0) {
    console.log(`not played ${name}: ${unnamed.join(" and ")} must name a program`);
    return true;
  }
  const missing = (scenario.programs ?? []).filter((program) => !existsSync(program));
  if (missing.length > 0) {
    console.log(`not played ${name}: there is no ${missing.join(" and no ")}`);
    return true;
  }
  if (flags.sqlite && scenario.inFiles) {
    console.log(`not played ${name}: it needs a store in files, because ${scenario.inFiles}`);
    return true;
  }
  let began = Date.now();
  const seconds = (since) => Math.round((Date.now() - since) / 1_000);
  // The TypeScript daemon is the measure. Where it could not go on by chance, as with a file that another
  // program holds on Windows, there is nothing to compare with yet, and it plays once more.
  const measure = () =>
    play(scenario, "node").catch((error) => {
      if (error instanceof NotRust || error instanceof Left) throw error;
      console.log(`once more ${name}, for the TypeScript daemon alone broke off: ${error.message}`);
      began = Date.now();
      return play(scenario, "node");
    });
  let left;
  try {
    left = await measure();
  } catch (error) {
    if (!(error instanceof Left)) {
      if (flags.dir) keep(name, "left", { transcript: session?.transcript });
      throw error;
    }
    console.log(`left ${name}: ${error.message}`);
    return true;
  }
  const first = seconds(began);
  const again = Date.now();
  let right = await play(scenario, other);
  const time = `${first} s and ${seconds(again)} s`;
  // A daemon that never served left nothing to compare.
  let unfinished;
  const judged = () => {
    unfinished = [];
    return right.transcript.length > 0
      ? compareRuns(left, right, store.before, unfinished)
      : { differences: [], reordered: [] };
  };
  let { differences, reordered } = judged();
  // All that one of them numbers after a note that it lost is another number, so that one plays again. A daemon that
  // always loses it still differs then. The Rust daemon writes every decision whose record was begun before the run
  // stops, so one that it notes too late is a fault, and no reason to play again. The TypeScript one loses it in up to
  // half of its plays on a slow disk.
  const lateInRust = () => (other === "node" ? 0 : notedLate(right));
  const differ = (one, two) => compareRuns(one, two, store.before, []).differences.length > 0;
  /** Which daemon plays again, and why. */
  const another = (tries) => {
    const [ours, theirs] = [right, left].map(notesLost);
    if (ours !== theirs) return [ours < theirs, "it alone lost a note of a run that stopped, on a slow disk"];
    // Which of the two heard its agent as usual is not known, so they take turns.
    if (scenario.asides && tries < 4 && onlyAsides(left, right, differ))
      return [
        tries % 2 === 0,
        "its agent said something about its session at another moment, and nothing else differs",
      ];
    return undefined;
  };
  for (let tries = 0; differences.length > 0 && lateInRust() === 0 && tries < 6; tries++) {
    const [ofFirst, why] = another(tries) ?? [];
    if (!why) break;
    console.log(`once more ${name}, by ${ofFirst ? "the first daemon" : "the second"}: ${why}`);
    // What did not agree stays beside what is compared in the end.
    if (flags.dir) for (const [side, seen] of Object.entries({ left, right })) keep(name, `${side}-${tries + 1}`, seen);
    keepReceipt(name, { why, left, right, differences });
    if (ofFirst) left = await measure();
    else right = await play(scenario, other);
    ({ differences, reordered } = judged());
  }
  if (flags.dir) {
    keep(name, "left", left);
    keep(name, "right", right);
  }
  const same = isSame(right, differences, other !== "node");
  if (!same) keepReceipt(name, { why: "they are not the same", left, right, differences });
  console.log(
    `${same ? "same" : "DIFFERENT"} ${name}: ${left.transcript.length} steps, ${left.files.length} files, ${differences.length} differences (${time})`,
  );
  if (lateInRust() > 0) console.log(`  decisions that Rust noted too late: ${lateInRust()}`);
  // What neither daemon came to is the same with both, and says little.
  const ranOut = ({ transcript }) => transcript.filter(({ value }) => value?.timedOut).map(({ step }) => step);
  const never = new Set(ranOut(right));
  for (const step of new Set(ranOut(left))) if (never.has(step)) console.log(`  never came with either: ${step}`);
  for (const text of new Set(right.troubles)) console.log(`  ${text.trimEnd().replaceAll("\n", "\n  ")}`);
  for (const step of unfinished) console.log(`  a killed process was still writing: ${step}`);
  if (reordered.length > 0)
    console.log(
      `  ${reordered.length} orders of the same keys: fine for the fields of a type, not for the entries of a map`,
    );
  if (flags.orders) for (const { path, left: a, right: b } of reordered) console.log(`  ${path}\n    ${a}\n    ${b}`);
  for (const refused of refusals(right, left).slice(0, 5))
    console.log(`  refused by ${other === "node" ? "the second" : "Rust"} alone: ${refused}`);
  for (const refused of refusals(left, right).slice(0, 5)) console.log(`  refused by TypeScript alone: ${refused}`);
  for (const { path, left: a, right: b } of differences.slice(0, Number(flags.show)))
    console.log(
      `  ${path}\n    TypeScript  ${short(a)}\n    ${other === "node" ? "again       " : "Rust        "}${short(b)}`,
    );
  return same;
}

let failed = 0;
try {
  store = demoStore(work, { sqlite: flags.sqlite });
  for (const name of chosen) {
    const same = await compared(name).catch((error) => {
      // A comparison with a daemon that is not Rust says nothing, whatever the scenario.
      if (error instanceof NotRust) throw error;
      // The next scenarios say more than this one alone.
      console.log(`BROKEN ${name}: ${error.stack ?? error}${error.cause ? `\n${error.cause.stack}` : ""}`);
      return false;
    });
    if (!same) failed++;
  }
} finally {
  if (!flags.dir) tidy();
}
if (failed > 0) process.exitCode = 1;
