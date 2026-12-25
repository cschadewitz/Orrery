#!/usr/bin/env node
/**
 * Test vectors from the TypeScript tests: runs test files and keeps every input they give to the
 * functions a recorder names, so a Rust test can check each of them against what the TypeScript
 * answers. A ported function is then held to every case its own tests thought of.
 *
 *   node rust/tools/capture.mjs <area>/<name> <test file> …
 *
 * The recorder (rust/vectors/<area>/<name>.rec.mjs) says what to capture, by module and function, and
 * which group each goes into. Its groups take the arguments as an array and read their cases back:
 *
 *   export const capture = { "packages/core/src/x.ts": { reduceThing: "reduce" } };
 *   export default { reduce: { run: (args) => reduceThing(...args), cases: kept(import.meta.url, "reduce") } };
 *
 * Only arguments a vector can hold are kept (vectors/codec.mjs); a call with a callback or a class
 * instance is counted and left out. A call inside the captured module itself is not seen. Afterwards
 * run `vectors.mjs record <area>/<name>`, which writes the answers.
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));
const [name, ...tests] = process.argv.slice(2);
if (!name || tests.length === 0) {
  console.error("usage: capture.mjs <area>/<name> <test file> …");
  process.exit(2);
}

const recorder = join(ROOT, "rust/vectors", `${name}.rec.mjs`);
// The recorder imports TypeScript, so only its `capture` declaration is read here.
const declared = /^export const capture = (\{[\s\S]*?^\}|\{.*\});$/m.exec(readFileSync(recorder, "utf8"));
if (!declared) throw new Error(`${name}.rec.mjs declares no \`export const capture = { … };\``);
const capture = new Function(`return ${declared[1]};`)();

const work = mkdtempSync(join(tmpdir(), "orrery-capture-"));
const out = join(work, "calls.jsonl");
const config = join(ROOT, `.capture-${process.pid}.config.ts`);
writeFileSync(
  config,
  `import base from "./vitest.config.js";
import { mergeConfig } from "vitest/config";
import { captured } from "./rust/tools/vectors/capture-plugin.mjs";
export default mergeConfig(base, {
  plugins: [captured(${JSON.stringify(ROOT)}, ${JSON.stringify(capture)}, ${JSON.stringify(out)})],
  test: { fileParallelism: false },
});
`,
);
let status;
try {
  writeFileSync(out, "");
  ({ status } = spawnSync("pnpm", ["exec", "vitest", "run", "--config", config, ...tests.map((t) => resolve(t))], {
    cwd: ROOT,
    stdio: "inherit",
  }));
  if (status === 0) {
    const groups = new Map();
    let left = 0;
    for (const line of readFileSync(out, "utf8").split("\n").filter(Boolean)) {
      const { group, test, input } = JSON.parse(line);
      if (input === undefined) {
        left++;
        continue;
      }
      if (!groups.has(group)) groups.set(group, new Map());
      const cases = groups.get(group);
      const key = JSON.stringify(input);
      if (!cases.has(key)) cases.set(key, test);
    }
    for (const group of new Set(Object.values(capture).flatMap((f) => Object.values(f)))) {
      const cases = [...(groups.get(group) ?? [])];
      if (cases.length === 0) {
        console.error(`${name}.${group}: no call was captured`);
        status = 1;
        continue;
      }
      const seen = new Map();
      const lines = cases.map(([input, test]) => {
        const nth = (seen.get(test) ?? 0) + 1;
        seen.set(test, nth);
        return `{"case":${JSON.stringify(nth === 1 ? test : `${test} (${nth})`)},"input":${input}}`;
      });
      writeFileSync(join(ROOT, "rust/vectors", `${name}.${group}.jsonl`), lines.join("\n") + "\n");
      console.log(`${name}.${group}: ${lines.length} cases`);
    }
    if (left) console.log(`${left} calls had arguments a vector cannot hold`);
    console.log(`now run: node --import tsx rust/tools/vectors.mjs record ${name}`);
  }
} finally {
  rmSync(config, { force: true });
  rmSync(work, { recursive: true, force: true });
}
process.exitCode = status ?? 1;
