/**
 * Writes values with what Zod makes of them, for the Rust to repeat.
 *
 * `node rust/schema-export/vectors.mjs <folder> [--seed n] [--each n] [--stub] [--digest]`
 *
 * One file for each crate, `<crate>.jsonl`. A line is `[node, input, accepted, result]`: the result is the
 * value, or the error's message, as text. `--digest` has a hash of it in its place.
 * `--stub` replaces every function that a schema calls with one that Rust has too, so that the runtime
 * can be tested without the port of those functions.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { crateOf } from "./crates.mjs";
import { describe } from "./describe.mjs";
import { load, sha } from "./load.mjs";
import { random, sample, spoil } from "./samples.mjs";
import { Types } from "./types.mjs";

const option = (name, otherwise) => {
  const at = process.argv.indexOf(`--${name}`);
  return at < 0 ? otherwise : Number(process.argv[at + 1]);
};
const folder = process.argv[2];
const each = option("each", 4);
const rng = random(option("seed", 1));

const loaded = await load();
const types = new Types(loaded, crateOf);
const graphs = describe(types, loaded, [...new Set([...types.roots.values()].map((root) => crateOf(root.file)))]);

/** The first byte of a hash of a value's text: a function without a meaning of its own. */
const lot = (value) => Number.parseInt(sha(JSON.stringify(value) ?? "undefined").slice(0, 2), 16);

function stub(schema, seen) {
  if (!schema?._zod || seen.has(schema)) return;
  seen.add(schema);
  const at = schema._zod.def;
  const checks = [...(schema._zod.traits.has("$ZodCheck") ? [schema] : []), ...(at.checks ?? [])];
  for (const check of checks) {
    if (check._zod.userFn)
      check._zod.userFn = (value, ctx) => {
        const drawn = lot(value);
        if (drawn % 5 === 0) ctx.addIssue({ code: "custom", path: ["a", drawn], message: "stub" });
        if (drawn % 7 === 0) ctx.addIssue({ code: "custom", message: "stub first", path: ["b c"] });
        if (drawn % 11 === 0) ctx.addIssue({ code: "custom", message: "stub alone" });
      };
    else if (check._zod.def.fn) check._zod.def.fn = (value) => lot(value) % 5 !== 0;
    const error = check._zod.def.error;
    if (error && error.length > 0) check._zod.def.error = errorStub;
  }
  if (at.error && at.error.length > 0) at.error = errorStub;
  if (at.type === "transform")
    at.transform = (value, ctx) => {
      if (lot(value) % 5 === 0) ctx.addIssue({ code: "custom", message: "stub" });
      return value;
    };
  const parts = [at.innerType, at.element, at.catchall, at.keyType, at.valueType, at.in, at.out, at.left, at.right];
  if (at.type === "object") parts.push(...Object.values(at.shape));
  if (at.type === "lazy") parts.push(schema._zod.innerType);
  for (const part of [...parts, ...(at.options ?? []), ...(at.items ?? [])]) stub(part, seen);
}
const errorStub = (issue) => (lot(issue.input) % 2 === 0 ? `stub ${lot(issue.input)}` : undefined);

if (process.argv.includes("--stub")) {
  const seen = new Set();
  for (const root of types.roots.values()) stub(root.schema, seen);
}

mkdirSync(folder, { recursive: true });
let accepted = 0;
let total = 0;
for (const [crate, graph] of graphs) {
  const lines = [];
  for (const [id, line] of graph.ids) {
    if (Array.isArray(line)) continue;
    const { schema } = types.roots.get(id);
    for (let i = 0; i < each; i++) {
      const fits = sample(schema, rng);
      const text = JSON.stringify(i % 2 === 0 ? fits : spoil(fits ?? null, rng));
      if (text === undefined || text.length > 20_000) continue;
      const result = schema.safeParse(JSON.parse(text));
      let out = result.success ? (JSON.stringify(result.data) ?? "null") : result.error.message;
      if (process.argv.includes("--digest")) out = sha(out);
      total++;
      if (result.success) accepted++;
      lines.push(`[${line},${text},${result.success},${JSON.stringify(out)}]`);
    }
  }
  const path = join(folder, `${crate}.jsonl`);
  if (lines.length > 0) writeFileSync(path, `${lines.join("\n")}\n`);
}
process.stdout.write(`${total} values, ${accepted} accepted\n`);
process.exit(0);
