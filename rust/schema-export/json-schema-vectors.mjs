/**
 * Writes JSON Schemas with what `z.fromJSONSchema` makes of them, for the Rust to repeat.
 *
 * `node rust/schema-export/json-schema-vectors.mjs <file> [--seed n] [--count n] [--digest]`
 *
 * A line is `[schema, error]` when Zod refuses the schema, and `[schema, null, values]` when it does not. Each
 * of the values is `[input, accepted, result]`: the result is the value, or the error's message, as text.
 * `--digest` has a hash of it in its place.
 */
import { writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { sha } from "./load.mjs";
import { random, sample, spoil } from "./samples.mjs";

const require = createRequire(fileURLToPath(new URL("../../packages/core/package.json", import.meta.url)));
const { z } = require("zod");

const option = (name, otherwise) => {
  const at = process.argv.indexOf(`--${name}`);
  return at < 0 ? otherwise : Number(process.argv[at + 1]);
};
const rng = random(option("seed", 1));
const { pick, chance } = rng;
const digested = process.argv.includes("--digest") ? sha : (text) => text;

const FORMATS =
  "email uri uri-reference uuid guid date-time date time duration hostname ipv4 ipv6 mac cidr cidr-v6 base64 base64url e164 credit_card iban jwt emoji nanoid cuid cuid2 ulid xid ksuid password".split(
    " ",
  );
const PATTERNS = ["^a", "\\d+", "^x-", "[a-z]{2,}$", ".", "é", "^\\S+$"];
/** Texts in the formats, or nearly. */
const TEXTS = [
  "ada@example.com",
  "a..b@example.com",
  "https://example.com/a?b",
  "/relative",
  "6f1c1f0e-5a43-4b0e-9a53-0c8f3d3b7a11",
  "2026-01-02T03:04:05Z",
  "2026-01-02T03:04:05",
  "2024-02-29",
  "2026-02-29",
  "03:04:05Z",
  "03:04",
  "P1DT2H",
  "P",
  "example.com",
  "-bad-.com",
  "127.0.0.1",
  "256.1.1.1",
  "::1",
  "fe80::1:2",
  "::1\n",
  ":::",
  "00:1A:2b:3c:4d:5e",
  "00:1a:2b:3c:4d:5e",
  "10.0.0.0/8",
  "10.0.0.0/33",
  "fe80::/64",
  "fe80::/129",
  "fe80::/064",
  "aGk=",
  "aGk",
  "aGl=",
  "a+/=",
  "a-_b",
  "====",
  "+14155552671",
  "4242 4242 4242 4242",
  "4242424242424241",
  "GB82WEST12345698765432",
  "GB82WEST12345698765431",
  "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.e30.x",
  "eyJhbGciOiJub25lIiwidHlwIjoiSldFIn0.e30.x",
  "e30.e30.x",
  "👍🏽",
  "1",
  "V1StGXR8_Z5jdHi6B-myT",
  "cjld2cjxh0000qzrmn831i7rn",
  "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  "9m4e2mr0ui3e8a215n4g",
  "0ujtsYcgvSTl8PAuAdqWYSMnLOv",
  "abc",
  "x-a",
  "",
];
const NAMES = ["a", "b", "x-1", "name", "7", "é"];
const JUNK = [null, 5, "string", [], true, false];
const maybe = (p, make) => (chance(p) ? make() : undefined);
const clean = (schema) => Object.fromEntries(Object.entries(schema).filter(([, value]) => value !== undefined));
const value = () => pick([null, true, 0, 1, -2.5, 3, "a", "b", "x-1", [], ["a", 1], {}, { a: 1 }, "7", ...TEXTS]);

function jsonSchema(depth = 0) {
  if (chance(0.03)) return pick(JUNK);
  const inner = () => (depth > 3 ? pick([true, {}, { type: "string" }, { type: "integer" }]) : jsonSchema(depth + 1));
  const several = (make) => Array.from({ length: pick([0, 1, 2, 2, 3]) }, make);
  const named = (make) => Object.fromEntries(several(() => [pick(NAMES), make()]));
  const limit = () => pick([0, 1, 2, 3, 5]);
  const parts = {
    description: maybe(0.1, () => "What it is."),
    default: maybe(0.1, value),
    anyOf: maybe(0.08, () => several(inner)),
    oneOf: maybe(0.08, () => several(inner)),
    allOf: maybe(0.08, () => several(inner)),
    not: maybe(0.02, () => pick([{}, { type: "string" }, [], true])),
    $ref: maybe(0.08, () =>
      pick(["#", "#/$defs/a", "#/$defs/b", "#/$defs/b", "#/$defs/none", "#/definitions/a", "a.json"]),
    ),
    [pick(["if", "unevaluatedItems", "unevaluatedProperties", "dependentRequired", "x-other"])]: maybe(
      0.02,
      () => ({}),
    ),
    enum: maybe(0.06, () => several(value)),
    const: maybe(0.04, value),
    nullable: maybe(0.02, () => true),
    readOnly: maybe(0.02, () => true),
  };
  const kind = pick([
    "string",
    "string",
    "number",
    "integer",
    "boolean",
    "null",
    "object",
    "object",
    "object",
    "array",
    "array",
  ]);
  const type = chance(0.08) ? [kind, pick(["null", "string", "number", null])] : kind;
  Object.assign(parts, { type: maybe(0.95, () => (chance(0.01) ? pick(["text", 5, {}]) : type)) });
  if (kind === "string")
    Object.assign(parts, {
      format: maybe(0.6, () => pick(FORMATS)),
      minLength: maybe(0.2, limit),
      maxLength: maybe(0.2, () => pick([3, 20, 60])),
      pattern: maybe(0.2, () => (chance(0.05) ? "(" : pick(PATTERNS))),
    });
  if (kind === "number" || kind === "integer")
    Object.assign(parts, {
      minimum: maybe(0.3, () => pick([0, 1, -5, 0.5])),
      maximum: maybe(0.3, () => pick([3, 10, 2.5])),
      exclusiveMinimum: maybe(0.2, () => pick([0, 1, true, false])),
      exclusiveMaximum: maybe(0.2, () => pick([3, 10, true])),
      multipleOf: maybe(0.3, () => pick([1, 2, 0.5, 0.07, 0.01, 0, -3])),
    });
  if (kind === "object")
    Object.assign(parts, {
      properties: maybe(0.8, () => named(inner)),
      required: maybe(0.5, () => (chance(0.03) ? pick([true, "ab", 5]) : several(() => pick(NAMES)))),
      additionalProperties: maybe(0.5, () => pick([true, false, false, inner()])),
      patternProperties: maybe(0.2, () => Object.fromEntries(several(() => [pick(PATTERNS), inner()]))),
      propertyNames: maybe(0.15, () =>
        pick([true, { pattern: "^[a-z]" }, { maxLength: 2 }, { enum: ["a", "b"] }, inner()]),
      ),
      minProperties: maybe(0.15, limit),
      maxProperties: maybe(0.15, limit),
    });
  if (kind === "array")
    Object.assign(parts, {
      items: maybe(0.7, () => (chance(0.2) ? several(inner) : inner())),
      prefixItems: maybe(0.2, () => several(inner)),
      additionalItems: maybe(0.2, () => pick([false, true, inner()])),
      minItems: maybe(0.3, limit),
      maxItems: maybe(0.3, limit),
      uniqueItems: maybe(0.2, () => pick([true, true, false])),
      contains: maybe(0.2, inner),
      minContains: maybe(0.2, limit),
      maxContains: maybe(0.2, limit),
    });
  if (depth === 0)
    Object.assign(parts, {
      $schema: maybe(0.2, () =>
        pick(["https://json-schema.org/draft/2020-12/schema", "http://json-schema.org/draft-07/schema#", "other"]),
      ),
      $defs: maybe(0.7, () => ({ a: inner(), b: inner() })),
      definitions: maybe(0.2, () => ({ a: inner() })),
    });
  return clean(parts);
}

/** Replaces some texts with ones that a format may take. */
function formatted(at) {
  if (typeof at === "string") return chance(0.5) ? pick(TEXTS) : at;
  if (Array.isArray(at)) return at.map(formatted);
  if (typeof at !== "object" || at === null) return at;
  return Object.fromEntries(Object.entries(at).map(([key, inner]) => [key, formatted(inner)]));
}

const lines = [];
const seen = { refused: 0, accepted: 0, values: 0 };
for (let left = option("count", 1000); left > 0; left--) {
  let schema = jsonSchema();
  // One of an object, as a step's output is.
  if (chance(0.5) && typeof schema === "object" && schema !== null) schema = { ...schema, type: "object" };
  const text = JSON.stringify(schema);
  let made;
  try {
    made = z.fromJSONSchema(JSON.parse(text));
  } catch (error) {
    seen.refused++;
    lines.push(JSON.stringify([schema, error.message]));
    continue;
  }
  const values = [];
  for (let i = 0; i < 6; i++) {
    let input;
    try {
      input = i === 5 ? value() : formatted(sample(made, rng));
    } catch {
      // A schema that holds itself.
      input = value();
    }
    if (i % 2 === 1) input = spoil(input ?? null, rng);
    const given = JSON.stringify(input ?? null);
    if (given.length > 2000) continue;
    try {
      const result = made.safeParse(JSON.parse(given));
      seen.values++;
      if (result.success) seen.accepted++;
      const out = result.success ? (JSON.stringify(result.data) ?? "null") : result.error.message;
      values.push(`[${given},${result.success},${JSON.stringify(digested(out))}]`);
    } catch (error) {
      if (/^Unmergable/.test(error.message)) continue;
      values.push(`[${given},null,${JSON.stringify(error.message)}]`);
    }
  }
  lines.push(`[${text},null,[${values.join(",")}]]`);
}
writeFileSync(process.argv[2], `${lines.join("\n")}\n`);
process.stdout.write(
  `${lines.length} schemas, ${seen.refused} refused; ${seen.values} values, ${seen.accepted} accepted\n`,
);
