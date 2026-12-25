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
import { appendFileSync, existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { decode } from "./vectors/codec.mjs";
import { answer, load, record, recorders, VECTORS_DIR } from "./vectors/run.mjs";

// The machine must not show in a vector.
process.env.TZ = "UTC";
for (const name of ["LC_ALL", "LANGUAGE"]) delete process.env[name];
process.env.LANG = "C.UTF-8";

// A recorder may silence the console for what it plays, and what is out of date must still be told.
const complain = console.error.bind(console);

const [command, ...names] = process.argv.slice(2);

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
    let stale = 0;
    for (const name of found) {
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
    if (command === "check" && stale === 0) console.log(`${found.length} recorders: every vector is up to date`);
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
    complain(`vectors: ${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
    process.exitCode = 1;
  },
);
