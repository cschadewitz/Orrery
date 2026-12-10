#!/usr/bin/env node
// Builds the documentation diagrams. Each module in tools/diagrams/src/ draws one diagram
// once; this script resolves its colours from packages/design/tokens.json for the Paper
// (light) and Ink (dark) themes and writes both files to docs/assets/diagrams/.
//
//   node tools/diagrams/build.mjs            write every diagram
//   node tools/diagrams/build.mjs layers     write the diagrams whose name contains "layers"
//   node tools/diagrams/build.mjs --check    exit 1 if a written file differs from its source
import { readFileSync, readdirSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { makeKit, svgDocument } from "./lib.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const out = join(root, "docs/assets/diagrams");
const tokens = JSON.parse(readFileSync(join(root, "packages/design/tokens.json"), "utf8"));

const args = process.argv.slice(2);
const check = args.includes("--check");
const filter = args.find((a) => !a.startsWith("--"));

const sources = readdirSync(join(here, "src"))
  .filter((f) => f.endsWith(".mjs"))
  .sort();

mkdirSync(out, { recursive: true });
let stale = 0;
let written = 0;
for (const file of sources) {
  const mod = (await import(pathToFileURL(join(here, "src", file)).href)).default;
  if (filter && !mod.name.includes(filter)) continue;
  for (const theme of ["light", "dark"]) {
    const kit = makeKit(tokens, theme);
    const svg = svgDocument(kit, {
      width: mod.width,
      height: mod.height,
      title: mod.title,
      desc: mod.desc,
      body: mod.draw(kit),
    });
    const target = join(out, `${mod.name}-${theme}.svg`);
    if (check) {
      if (!existsSync(target) || readFileSync(target, "utf8") !== svg) {
        console.error(`stale: ${target}`);
        stale++;
      }
    } else {
      writeFileSync(target, svg);
      written++;
    }
  }
}
if (check) {
  if (stale) process.exit(1);
  process.stdout.write("Every diagram is current.\n");
} else {
  process.stdout.write(`Wrote ${written} files to docs/assets/diagrams/.\n`);
}
