#!/usr/bin/env node
/**
 * One store, handed back and forth between the TypeScript and the Rust daemon: the daemons of one story
 * are cast by turns, and what they answer and leave behind must be what TypeScript alone does.
 *
 *   node rust/conformance/mixed.mjs                               every story, begun by each of the two
 *   node rust/conformance/mixed.mjs two-turns two-takeover        some of them
 *   node rust/conformance/mixed.mjs --legs node,rust,rust two-turns     another cast, repeated as needed
 *   node rust/conformance/mixed.mjs --against node                TypeScript in every leg: must be equal
 *
 * `--times <n>` plays each cast that often, `--bin <path>` casts another build, `--show <n>` prints more
 * differences, `--dir <path>` works there and leaves the transcripts and the store. See mixed/README.md.
 */
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { panics, requireBuild, unported } from "./program.mjs";
import { NotRust } from "./compare/daemon.mjs";
import { compareRuns } from "./compare/transcript.mjs";
import { contents, demoStore } from "./compare/workspace.mjs";
import { openCompany } from "./mixed/company.mjs";
import { spelled } from "./mixed/hands.mjs";

const STORIES = new URL("compare/scenarios/", import.meta.url);
const names = readdirSync(STORIES)
  .filter((name) => name.endsWith(".mjs"))
  .map((name) => name.slice(0, -4));

const { values: flags, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    against: { type: "string", default: "rust" },
    legs: { type: "string" },
    times: { type: "string", default: "1" },
    bin: { type: "string", default: fileURLToPath(new URL("../target/debug/orrery-daemon", import.meta.url)) },
    show: { type: "string", default: "20" },
    dir: { type: "string" },
  },
});
const chosen = positionals.length > 0 ? positionals : names.filter((name) => name.startsWith("two-"));
for (const name of chosen)
  if (!names.includes(name)) throw new Error(`no story "${name}"; there are ${names.join(", ")}`);
const casts =
  flags.against === "node"
    ? [["node"]]
    : flags.legs
      ? [flags.legs.split(",")]
      : [
          ["node", "rust"],
          ["rust", "node"],
        ];
for (const kind of casts.flat())
  if (!["node", "rust"].includes(kind)) throw new Error(`a leg is "node" or "rust", not "${kind}"`);
const rust = resolve(flags.bin);
const needsRust = casts.flat().includes("rust");
if (needsRust && !existsSync(rust)) throw new Error(`${rust} is missing: cargo build -p orrery-daemon`);
// There the witness that proves which daemon ran cannot stand in for a program, and there are no named pipes.
if (process.platform === "win32") throw new Error("play this on Linux or macOS");
requireBuild();

let company;
for (const signal of ["SIGINT", "SIGTERM"])
  process.once(signal, () => {
    company?.close();
    process.exit(1);
  });

const work = flags.dir ? resolve(flags.dir) : mkdtempSync(join(tmpdir(), "orrery-mixed-"));
let store;

/** One story with one cast: its transcript, the store it left, who played, and how the Rust daemon failed. */
async function play(story, cast) {
  store.restore();
  const { workspace, home } = store;
  story.prepare?.(workspace, home);
  const notes = join(work, "notes");
  rmSync(notes, { recursive: true, force: true });
  mkdirSync(notes);
  const since = Date.now() - 1_000;
  const troubles = [];
  company = openCompany({ cast, rust, workspace, home, notes, env: story.env ?? {} });
  const { transcript, legs } = company;
  try {
    await story.session(company);
  } catch (error) {
    if (error instanceof NotRust) throw error;
    const last = transcript.at(-1);
    const trouble = `it could not go on after "${last?.step ?? "nothing"}": ${error.message}`;
    // TypeScript alone is the measure.
    if (!cast.includes("rust")) throw new Error(`${trouble}\n${JSON.stringify(last?.value)}`, { cause: error });
    troubles.push(trouble);
  } finally {
    company.close();
  }
  for (const { name, notes: dir, without } of legs) {
    // Each leg says it. It is one daemon, and one trouble.
    for (const part of without) troubles.push(`the Rust daemon goes without ${part}`);
    for (const { message, place } of panics(dir)) {
      const waits = unported(message);
      troubles.push(
        waits ? `${name}: not ported yet: ${waits} (${place})` : `${name} panicked at ${place}: ${message}`,
      );
    }
  }
  const files = [...contents(workspace), ...contents(home, "home")];
  return { since, until: Date.now() + 1_000, transcript, troubles, legs, files: files.map((file) => spelled(file)) };
}

const short = (value) => {
  const text = typeof value === "string" ? value : (JSON.stringify(value) ?? "nothing");
  return text.length > 300 ? `${text.slice(0, 300)}…` : text;
};

let failed = 0;
try {
  store = demoStore(work);
  for (const name of chosen) {
    const story = await import(new URL(`${name}.mjs`, STORIES).href);
    if (!story.session) throw new Error(`"${name}" is the story of one daemon: there is nothing to hand over`);
    const alone = await play(story, ["node"]);
    let withRust = 0;
    for (const cast of Array.from({ length: Number(flags.times) }, () => casts).flat()) {
      const mixed = await play(story, cast);
      const { differences, reordered } = compareRuns(alone, mixed, store.before);
      const legs = mixed.legs.map(({ kind }) => kind).join(",");
      if (mixed.legs.some(({ kind }) => kind === "rust")) withRust++;
      if (flags.dir) {
        const dir = join(work, "mixed", name);
        mkdirSync(dir, { recursive: true });
        writeFileSync(join(dir, "alone.json"), JSON.stringify(alone, undefined, 2));
        writeFileSync(join(dir, `${cast.join("-")}.json`), JSON.stringify(mixed, undefined, 2));
      }
      const same = differences.length === 0 && mixed.troubles.length === 0;
      if (!same) failed++;
      console.log(
        `${same ? "same" : "DIFFERENT"} ${name} by ${legs}: ${alone.transcript.length} steps, ${alone.files.length} files, ${differences.length} differences`,
      );
      if (reordered.length > 0)
        console.log(
          `  ${reordered.length} orders of the same keys: fine for the fields of a type, not for the entries of a map`,
        );
      for (const text of new Set(mixed.troubles)) console.log(`  ${text.trimEnd().replaceAll("\n", "\n  ")}`);
      for (const { path, left, right } of differences.slice(0, Number(flags.show)))
        console.log(
          `  ${mixed.legs.reduce((text, leg) => text.replace(`${leg.name}: `, `${leg.name} (${leg.kind}): `), path)}\n    alone  ${short(left)}\n    mixed  ${short(right)}`,
        );
    }
    // A story may start fewer daemons than the cast has: then TypeScript can be all there was in one of them.
    if (flags.against !== "node" && withRust === 0) {
      failed++;
      console.log(`DIFFERENT ${name}: no Rust daemon took part in any cast, this says nothing about it`);
    }
  }
} finally {
  if (!flags.dir) rmSync(work, { recursive: true, force: true });
}
if (failed > 0) process.exitCode = 1;
