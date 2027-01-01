#!/usr/bin/env node
/**
 * Test vectors for the Rust daemon: runs TypeScript functions and records what they answer into
 * `rust/vectors/`, where the crate `orrery-vectors` reads it. See rust/vectors/README.md.
 *
 *   node --import tsx rust/tools/vectors.mjs record [<area>[/<name>] …]   write the vector files
 *   node --import tsx rust/tools/vectors.mjs check  [<area>[/<name>] …]   fail if one is out of date
 *   node --import tsx rust/tools/vectors.mjs list
 *   node --import tsx rust/tools/vectors.mjs oracle <area>/<name>         answer cases from stdin
 */
import { spawn } from "node:child_process";
import { appendFileSync, existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { decode } from "./vectors/codec.mjs";
import { answer, load, record, recorders, VECTORS_DIR } from "./vectors/run.mjs";

// The machine must not show in a vector.
process.env.TZ = "UTC";
for (const name of ["LC_ALL", "LANGUAGE"]) delete process.env[name];
process.env.LANG = "C.UTF-8";

// A recorder may silence the console for what it plays, and what is out of date must still be told.
const complain = console.error.bind(console);

const [command, ...names] = process.argv.slice(2);

/** Where what is recorded now first leaves the file, with some text around it: a machine that nobody can look at tells it. */
function firstDifference(file, text) {
  if (!existsSync(file)) return "  there is no such file";
  const [was, is] = [readFileSync(file, "utf8").split("\n"), text.split("\n")];
  const line = was.findIndex((each, at) => each !== is[at]);
  if (line === -1) return `  ${is.length - was.length} more lines now`;
  const [a, b] = [was[line], is[line] ?? ""];
  let at = 0;
  while (at < a.length && a[at] === b[at]) at++;
  const around = (each) => each.slice(Math.max(0, at - 120), at + 120);
  return `  line ${line + 1}, character ${at + 1}\n  in the file: ${around(a)}\n  now:         ${around(b)}`;
}

/** Lines of a stream, ended by `\n` alone: `node:readline` also ends one at U+2028, which JSON leaves as it is. */
async function* linesOf(stream) {
  let rest = "";
  for await (const chunk of stream.setEncoding("utf8")) {
    const lines = (rest + chunk).split("\n");
    rest = lines.pop();
    yield* lines;
  }
}

async function recorded(name) {
  const groups = await load(name);
  const files = new Map();
  for (const [group, spec] of Object.entries(groups)) {
    if (spec.cases === undefined) continue; // for the oracle only
    const lines = await record(name, group, spec);
    // Twice, so a clock or a random number in an answer is caught here and not in a Rust test.
    const again = await record(name, group, spec);
    const differs = lines.findIndex((line, i) => line !== again[i]);
    if (differs >= 0 || lines.length !== again.length)
      throw new Error(`${name}.${group}: a second run answered differently:\n  ${lines[differs]}\n  ${again[differs]}`);
    files.set(join(VECTORS_DIR, `${name}.${group}.jsonl`), { cases: lines.length, text: lines.join("\n") + "\n" });
  }
  return files;
}

/** Vector files of `name` whose group is gone. */
function leftovers(name, files) {
  const dir = join(VECTORS_DIR, dirname(name));
  return readdirSync(dir)
    .filter((file) => file.startsWith(`${basename(name)}.`) && file.endsWith(".jsonl"))
    .map((file) => join(dir, file))
    .filter((file) => !files.has(file));
}

const shown = (file) => file.slice(VECTORS_DIR.length);

/** Records or checks each area in a process of its own, a few at a time. */
async function eachArea(areas) {
  const waiting = [...areas];
  let failed = false;
  const worker = async () => {
    for (let area = waiting.shift(); area !== undefined; area = waiting.shift()) {
      const args = [...process.execArgv, fileURLToPath(import.meta.url), command, area];
      const child = spawn(process.execPath, args, { stdio: "inherit" });
      const [code, signal] = await new Promise((resolve, reject) => {
        child.once("error", reject);
        child.once("exit", (...how) => resolve(how));
      });
      if (code === 0) continue;
      failed = true;
      if (signal) console.error(`${area}: ended by ${signal}`);
    }
  };
  await Promise.all(Array.from({ length: Math.min(availableParallelism(), areas.length) }, worker));
  return failed ? 1 : 0;
}

/** The recorder at work. TypeScript that ends the process, or waits for ever, would leave no word of it. */
let working;
process.on("exit", (code) => {
  if (working === undefined) return;
  console.error(`${working}: the process ended (${code}) before its recorder did`);
  process.exitCode = 1;
});

async function main() {
  if (command === "list") {
    for (const name of recorders(names))
      for (const [group, spec] of Object.entries(await load(name)))
        console.log(`${name}.${group}${spec.cases === undefined ? "  (oracle only)" : ""}`);
    return 0;
  }
  if (command === "record" || command === "check") {
    const found = recorders(names);
    if (found.length === 0) throw new Error(`no recorder matches ${names.join(", ") || "rust/vectors"}`);
    const areas = [...new Set(found.map((name) => name.split("/")[0]))];
    if (areas.length > 1 && names.every((name) => areas.includes(name))) return eachArea(areas);
    let stale = 0;
    for (const name of found) {
      working = name;
      const files = await recorded(name);
      const gone = leftovers(name, files);
      for (const [file, { cases, text }] of files) {
        const same = existsSync(file) && readFileSync(file, "utf8") === text;
        if (command === "record") {
          if (!same) writeFileSync(file, text);
          console.log(`${shown(file)}: ${cases} cases${same ? "" : ", written"}`);
        } else if (!same) {
          stale++;
          complain(`${shown(file)}: out of date; run \`node --import tsx rust/tools/vectors.mjs record ${name}\``);
          complain(firstDifference(file, text));
        }
      }
      // `recorded_here` of orrery-vectors reads it: paths in an answer are of the system that it was recorded on.
      if (command === "record" && process.platform === "win32")
        appendFileSync(join(VECTORS_DIR, "recorded-on-windows"), `${name}\n`);
      for (const file of gone) {
        if (command === "record") rmSync(file);
        else stale++;
        complain(`${shown(file)}: no recorder writes it${command === "record" ? " any more; removed" : ""}`);
      }
    }
    working = undefined;
    if (command === "check" && stale === 0)
      console.log(`${areas.join(", ")}: ${found.length} recorders, all up to date`);
    return stale ? 1 : 0;
  }
  if (command === "oracle" && names.length === 1) {
    const groups = await load(names[0]);
    process.stdout.write('{"ready":true}\n');
    for await (const line of linesOf(process.stdin)) {
      const { group, input } = JSON.parse(line);
      const spec = groups[group];
      if (!spec) throw new Error(`${names[0]} has no group "${group}"`);
      process.stdout.write(JSON.stringify(await answer(spec.run, decode(input))) + "\n");
    }
    return 0;
  }
  complain("usage: vectors.mjs record|check|list [<area>[/<name>] …] | oracle <area>/<name>");
  return 2;
}

main().then(
  (code) => (process.exitCode = code),
  (error) => {
    working = undefined;
    complain(`vectors: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
    process.exitCode = 1;
  },
);
