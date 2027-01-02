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
 * and `--share 2/4` plays the second quarter of the scenarios.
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
import { onlyAsides, onlyOpenings, openingsOf } from "./compare/asides.mjs";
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
  "asks-ended": 11.5,
  "ssh-hosts": 9.5,
  "judge-agent-claude": 8.5,
  "delegations-files": 7.5,
  "phone-alerts": 7,
  "claude-made-up": 6.5,
  "workspace-files-random": 6.5,
  "judge-agent": 6,
  authority: 5.5,
  "delegations-taken": 5,
  "claude-stood-still": 4.5,
  "judge-claude": 4.5,
  "judge-setup": 4.5,
  "runs-cut-off": 4.5,
  "wire-fleet": 4.5,
  "phones-handover": 4,
  claude: 3.5,
  "damaged-store": 3.5,
  steps: 3.5,
  "workspace-files": 3.5,
  "coordinator-commands": 3,
  delegations: 3,
  "hook-commands": 3,
  "stood-still": 3,
  "tailnet-ingress": 3,
  "remote-files": 3,
  "workspace-files-history": 3,
  "agent-commands": 2.5,
  coordinator: 2.5,
  "delegations-bridged": 2.5,
  "evals-cuts": 2.5,
  "hooks-handover": 2.5,
  "hooks-random": 2.5,
  judge: 2.5,
  watchers: 2.5,
  "wire-coordinator-link-issued": 2.5,
  "wire-coordinator-link-watch-ends": 2.5,
  "wire-coordinator-linked-ends": 2.5,
  "acp-random": 2,
  "coordinator-crashes": 2,
  "dashboard-commands": 2,
  "dashboard-lan": 2,
  grants: 2,
  "plugins-handover": 2,
  program: 2,
  triggers: 2,
  "wire-coordinator-link-watches": 2,
  "wire-remotes": 2,
  files: 2,
  "file-list": 2,
  "claude-left-running": 1.5,
  "corrections-handback": 1.5,
  "delegations-pooled": 1.5,
  "hook-answers": 1.5,
  "memory-random": 1.5,
  permissions: 1.5,
  "plugin-hosts": 1.5,
  "plugin-parts": 1.5,
  "proxy-socket": 1.5,
  "wire-coordinator-link-records": 1.5,
  "wire-hooks": 1.5,
  "wire-turn-limit": 1.5,
  "workflow-steps": 1.5,
};

/** Those that take far longer on GitHub's Macs, by these. */
const MINUTES_ON_MAC = { "hooks-handover": 12.5, "two-records": 4.5, "two-locks": 1.5 };
const minutes = (name) => (process.platform === "darwin" && MINUTES_ON_MAC[name]) || (MINUTES[name] ?? 0.5);

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    against: { type: "string", default: "rust" },
    bin: { type: "string", default: BUILT },
    flags: { type: "string", default: "" },
    show: { type: "string", default: "20" },
    orders: { type: "boolean", default: false },
    share: { type: "string" },
    sqlite: { type: "boolean", default: false },
    dir: { type: "string" },
    receipts: { type: "string" },
  },
});
const chosen = shareOf(positionals.length > 0 ? positionals : names, flags.share, minutes);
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

/** What is said of two plays that differ, where all that does is excused. It is neither a match nor a failure. */
const MATCHED = "matched with documented opening-command variance";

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

/** The first `--show` differences, each with what both daemons have there. */
function tell(differences) {
  for (const { path, left: a, right: b } of differences.slice(0, Number(flags.show)))
    console.log(
      `  ${path}\n    TypeScript  ${short(a)}\n    ${other === "node" ? "again       " : "Rust        "}${short(b)}`,
    );
}

/**
 * Plays the scenario `name` on both daemons and tells what differs: "same" if nothing did, "different", "matched" if all
 * that did is excused (`onlyOpenings`), or "not played".
 */
async function compared(name) {
  const scenario = await import(new URL(`${name}.mjs`, SCENARIOS).href);
  // Real agents are not in every checkout: `needs` are the variables that name the programs, `programs` their paths.
  const unnamed = (scenario.needs ?? []).filter((variable) => !process.env[variable]);
  if (unnamed.length > 0) {
    console.log(`not played ${name}: ${unnamed.join(" and ")} must name a program`);
    return "not played";
  }
  const missing = (scenario.programs ?? []).filter((program) => !existsSync(program));
  if (missing.length > 0) {
    console.log(`not played ${name}: there is no ${missing.join(" and no ")}`);
    return "not played";
  }
  if (flags.sqlite && scenario.inFiles) {
    console.log(`not played ${name}: it needs a store in files, because ${scenario.inFiles}`);
    return "not played";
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
    return "not played";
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
  /** How many of the lists that `onlyOpenings` is for each play of the two has heard. */
  const heard = { left: [], right: [] };
  const listen = (side, played) =>
    scenario.openings && heard[side].push(openingsOf(played, scenario.openings.agents).size);
  listen("left", left);
  listen("right", right);
  // All that one of them numbers after a note that it lost is another number, so that one plays again. A daemon that
  // always loses it still differs then.
  const differ = (one, two) => compareRuns(one, two, store.before, []).differences.length > 0;
  /** Which daemon plays again, and why. */
  const another = (tries) => {
    const [ours, theirs] = [right, left].map(notesLost);
    if (ours !== theirs) return [ours < theirs, "it alone lost a note that no daemon waits for"];
    // Which of the two heard its agent as usual is not known, so they take turns.
    if (scenario.asides && onlyAsides(left, right, differ))
      return [
        tries % 2 === 0,
        "its agent said something about its session at another moment, and nothing else differs",
      ];
    return undefined;
  };
  for (let tries = 0; differences.length > 0 && tries < 4; tries++) {
    const [ofFirst, why] = another(tries) ?? [];
    if (!why) break;
    console.log(`once more ${name}, by ${ofFirst ? "the first daemon" : "the second"}: ${why}`);
    // That reason may not be the only one, so all that differed is said too. The next two plays are compared whole again.
    console.log(`  ${differences.length} differences before that:`);
    tell(differences);
    // Past `--show`, where they are is said of each, without what is there.
    const more = differences.slice(Number(flags.show));
    if (more.length > 0) console.log(`  and ${more.length} more, of which the values are left out:`);
    for (const { path } of more) console.log(`  ${path}`);
    // What did not agree stays beside what is compared in the end.
    if (flags.dir) for (const [side, seen] of Object.entries({ left, right })) keep(name, `${side}-${tries + 1}`, seen);
    keepReceipt(name, { why, left, right, differences });
    if (ofFirst) listen("left", (left = await measure()));
    else listen("right", (right = await play(scenario, other)));
    ({ differences, reordered } = judged());
  }
  if (flags.dir) {
    keep(name, "left", left);
    keep(name, "right", right);
  }
  const same = isSame(left, right, differences);
  // No repeat settles this one. It stays a difference, and is told as what it is.
  const more =
    !same && scenario.openings && isSame(left, right, [])
      ? onlyOpenings(left, right, differ, scenario.openings.agents)
      : undefined;
  const matched = more !== undefined && (await proven(scenario.openings.provenBy));
  const plays = `${left.transcript.length} steps, ${left.files.length} files, ${differences.length} differences (${time})`;
  if (matched) {
    const [ours, theirs] = [heard.left, heard.right].map((all) => all.join(", "));
    const why = `${more.join(" and ")} lists of commands more, each sent as its agent opened a session; of such lists the plays of the first daemon heard ${ours}, and those of the second ${theirs}`;
    console.log(`${MATCHED} ${name}: ${plays}\n  ${why}`);
    keepReceipt(name, { why: `${MATCHED}: ${why}`, left, right, differences });
  } else {
    console.log(`${same ? "same" : "DIFFERENT"} ${name}: ${plays}`);
    if (!same) keepReceipt(name, { why: "they are not the same", left, right, differences });
    if (more) console.log(`  only such lists of commands differ, but ${scenario.openings.provenBy} is not the same`);
  }
  const late = [left, right].map(notedLate);
  if (late.some((many) => many > 0)) console.log(`  decisions noted too late: ${late.join(" and ")}`);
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
  tell(differences);
  if (same) return "same";
  return matched ? "matched" : "different";
}

/** What came of each scenario when it was last played. */
const verdicts = new Map();
async function verdictOf(name) {
  const verdict = await compared(name).catch((error) => {
    // A comparison with a daemon that is not Rust says nothing, whatever the scenario.
    if (error instanceof NotRust) throw error;
    // The next scenarios say more than this one alone.
    console.log(`BROKEN ${name}: ${error.stack ?? error}${error.cause ? `\n${error.cause.stack}` : ""}`);
    return "broken";
  });
  verdicts.set(name, verdict);
  return verdict;
}
/** Whether both daemons do the same in the scenario `name`, which is played now if it was not yet. */
const proven = async (name) => (verdicts.get(name) ?? (await verdictOf(name))) === "same";

let failed = 0;
try {
  store = demoStore(work, { sqlite: flags.sqlite });
  for (const name of chosen) {
    const verdict = await verdictOf(name);
    if (verdict === "different" || verdict === "broken") failed++;
  }
} finally {
  if (!flags.dir) tidy();
}
if (failed > 0) process.exitCode = 1;
