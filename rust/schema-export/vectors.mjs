/**
 * Writes values with what Zod makes of them, for the Rust to repeat.
 *
 * `node rust/schema-export/vectors.mjs <folder> [--seed n] [--each n] [--longest n] [--stub] [--digest] [--json-schema]`
 *
 * One file for each crate, `<crate>.jsonl`. A line is `[node, input, accepted, result]`: the result is the
 * value, or the error's message, as text. `--digest` has a hash of it in its place.
 * `--stub` replaces every function that a schema calls with one that Rust has too, so that the runtime
 * can be tested without the port of those functions. Without it only the schemas that call a function are
 * here, and it prints the functions that saw no value to accept, or none to refuse.
 * `--json-schema` writes no values: a line is `[node, input, output]`, the two JSON Schemas of each schema.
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
const longest = option("longest", 20_000);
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
  for (const part of partsOf(schema)) stub(part, seen);
}

/** The schemas that one is made of. */
function partsOf(schema) {
  const at = schema._zod.def;
  const parts = [at.innerType, at.element, at.catchall, at.keyType, at.valueType, at.in, at.out, at.left, at.right];
  if (at.type === "object") parts.push(...Object.values(at.shape));
  if (at.type === "lazy") parts.push(schema._zod.innerType);
  return [...parts, ...(at.options ?? []), ...(at.items ?? [])];
}

/** How often each function took a value as it was, and how often it did something to it. */
const outcomes = new Map();

/** Counts what a schema's functions do. Returns whether it calls any. */
function count(schema, seen) {
  if (!schema?._zod || seen.has(schema)) return false;
  seen.add(schema);
  const at = schema._zod.def;
  let calls = false;
  const checks = [...(schema._zod.traits.has("$ZodCheck") ? [schema] : []), ...(at.checks ?? [])];
  const wrap = (fn, make) => {
    const known = loaded.functions.get(fn);
    if (known === undefined) return fn;
    calls = true;
    if (counted.has(fn)) return counted.get(fn);
    if (!outcomes.has(known.name)) outcomes.set(known.name, { kept: 0, changed: 0 });
    const tally = outcomes.get(known.name);
    const wrapped = make(fn, (kept) => (kept ? tally.kept++ : tally.changed++));
    wrapped.source = fn.toString();
    loaded.functions.set(wrapped, known);
    counted.set(fn, wrapped).set(wrapped, wrapped);
    return wrapped;
  };
  const issuesOf = (fn, tell) => (value, ctx) => {
    const before = ctx.issues.length;
    const out = fn(value, ctx);
    tell(ctx.issues.length === before && (out === undefined || JSON.stringify(out) === JSON.stringify(value)));
    return out;
  };
  for (const check of checks) {
    if (check._zod.userFn) check._zod.userFn = wrap(check._zod.userFn, issuesOf);
    else if (check._zod.def.fn)
      check._zod.def.fn = wrap(check._zod.def.fn, (fn, tell) => (value) => {
        const out = fn(value);
        tell(!!out);
        return out;
      });
  }
  if (at.type === "transform") at.transform = wrap(at.transform, issuesOf);
  for (const part of partsOf(schema)) if (count(part, seen)) calls = true;
  return calls;
}
const counted = new Map();
const errorStub = (issue) => (lot(issue.input) % 2 === 0 ? `stub ${lot(issue.input)}` : undefined);

if (process.argv.includes("--json-schema")) {
  mkdirSync(folder, { recursive: true });
  for (const [crate, graph] of graphs) {
    const lines = new Set();
    for (const [id, line] of graph.ids) {
      if (Array.isArray(line)) continue;
      const { schema } = types.roots.get(id);
      const texts = ["input", "output"].map((io) =>
        JSON.stringify(loaded.toJSONSchema(schema, { io, unrepresentable: "any" })),
      );
      lines.add(JSON.stringify([line, ...(process.argv.includes("--digest") ? texts.map(sha) : texts)]));
    }
    if (lines.size > 0) writeFileSync(join(folder, `${crate}.jsonl`), `${[...lines].join("\n")}\n`);
  }
  process.exit(0);
}

const stubbed = process.argv.includes("--stub");
const calling = new Set();
if (stubbed) {
  const seen = new Set();
  for (const root of types.roots.values()) stub(root.schema, seen);
} else for (const root of types.roots.values()) if (count(root.schema, new Set())) calling.add(root.schema);

const later = (time, by) => new Date(Date.parse(time) + by).toISOString();
const soon = () => rng.pick([-1000, 0, 1000, 600_000, 86_400_000, 86_400_001]);
const pick = (value, keys) => Object.fromEntries(keys.map((key) => [key, value[key]]));

/** Makes fields fit each other that chance would not. */
const ARRANGED = {
  HookHttpEffectIntentSchema: (v) => (v.effectId = `${v.deliveryId}.${v.attempt}`),
  HookMcpEffectIntentSchema: (v) => (v.effectId = `${v.deliveryId}.${v.attempt}`),
  PeerEnvelopeSchema: (v) => (v.expiresAt = later(v.createdAt, soon())),
  PeerTokenClaimsSchema: (v) => (v.expiresAt = later(v.issuedAt, soon())),
  FeedbackDispatchIntentSchema: (v) =>
    Object.assign(v.command.vars, { batchId: v.batchId }, pick(v.lane, ["repositoryId", "prNumber"])),
  FeedbackEffectIntentSchema: (v) => v.kind === "push" && (v.candidate = v.expectedHead),
  DashboardAgentHealthSchema: (v) => (v.total = Object.values(v.health).reduce((sum, n) => sum + n, 0)),
  DashboardRunCountsSchema: (v) => (v.total = Object.values(v.counts).reduce((sum, n) => sum + n, 0)),
  OperatorBoundaryProjectionSchema: (v) => {
    v.params.collection = v.before.kind === "run" ? "runs" : "inputs";
    v.before.id = v.before.runId = v.params.runId = "run_1";
    for (const key of ["stepRunId", "requestId", "workflowId", "workflowVersion"]) delete v.params[key];
    v.after = { ...v.before, ...pick(v.after, ["continuationState", "expectedBoundary", "revisionState"]) };
    delete v.after.revision;
    v.after.revisionActionId = v.declaredRevisionActionId;
  },
  OperatorHostResourcesResultSchema: (v) => (v.warnings = resourceWarnings(v)),
};
const { resourceWarnings } = Object.fromEntries(
  Object.entries(loaded.modules.get("packages/protocol/src/host-resources.ts")).map(([name, get]) => [name, get()]),
);

mkdirSync(folder, { recursive: true });
let accepted = 0;
let total = 0;
for (const [crate, graph] of graphs) {
  const lines = [];
  for (const [id, line] of graph.ids) {
    if (Array.isArray(line)) continue;
    const { schema, name } = types.roots.get(id);
    if (!stubbed && !calling.has(schema)) continue;
    for (let i = 0; i < each; i++) {
      const fits = sample(schema, rng);
      if (!stubbed && ARRANGED[name] && rng.chance(0.7))
        try {
          ARRANGED[name](fits);
        } catch {
          // It is not of the right form after all.
        }
      const text = JSON.stringify(i % 2 === 0 ? fits : spoil(fits ?? null, rng));
      if (text === undefined || text.length > longest) continue;
      // A function in Rust reads a type, whose integers end before these. The schema has refused them already.
      if (!stubbed && /\b1152921504606847000\b/.test(text)) continue;
      let result;
      try {
        result = schema.safeParse(JSON.parse(text));
      } catch {
        // A function met a value that it cannot read, such as a URL that is none. Rust gives an issue there.
        continue;
      }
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
for (const [name, { kept, changed }] of outcomes)
  if (kept === 0 || changed === 0) process.stdout.write(`${name}: ${kept} kept, ${changed} refused or changed\n`);
process.exit(0);
