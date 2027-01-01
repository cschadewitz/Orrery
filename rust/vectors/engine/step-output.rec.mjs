/** What stands in for a typed step's answer in a dry run (#1809), for output schemas made up at random. */
import { placeholderOutput } from "../../../packages/engine/src/step-output-placeholder.ts";

/** `MADE_UP_CASES` asks for more, to look further. */
const CASES = Number(process.env.MADE_UP_CASES ?? 400);
const FORMATS = [
  ...["date-time", "date", "time", "duration", "email", "hostname", "ipv4", "ipv6", "uri", "uri-reference", "uuid"],
  ...["guid", "regex", "none such", "constructor", "__proto__"],
];
const NAMES = ["a", "b", "c", "10", "2", "é/~", ""];
const REFERENCES = [
  "#",
  "#/$defs/one",
  "#/$defs/two",
  "#/definitions/one",
  "#/$defs/a~1b~0",
  "#/$defs/none",
  "#/$defs/",
];

/**
 * Mostly what a person would write, some of it with bounds that nothing fits, and rarely with a keyword of another
 * type. With `long`, some have a value of about the most characters or levels that a placeholder may have.
 */
export function schemas(random, { long }) {
  const below = (count) => Math.floor(random() * count);
  const pick = (list) => list[below(list.length)];
  const chance = (share) => random() < share;
  const some = (most, make) => Array.from({ length: below(most + 1) }, make);
  const maybe = (share, key, make) => (chance(share) ? { [key]: make() } : {});
  const bound = () => pick([0, 1, 2, 3, 5, 7, 10, -1, -3, -12, 0.5, 0.25, -2.5, 1e6, 1e21, 0.1]);
  const length = () => pick([0, 0, 1, 1, 2, 3, 4, 7, 8, 20, 2.5, -1, 40_000, 1e9]);
  const literal = (depth = 0) =>
    pick([
      () => null,
      () => chance(0.5),
      bound,
      () => pick(["", "x", "dry-run", "é, “ü” 😀", "z\n\u0001"]),
      () => (depth > 2 ? 1 : some(3, () => literal(depth + 1))),
      () => (depth > 2 ? 2 : Object.fromEntries(some(3, () => [pick(NAMES), literal(depth + 1)]))),
    ])();
  /** A value past a limit, or just within it. */
  const large = () =>
    pick([
      () => "a".repeat(65_530 + below(8)),
      () => "\u0001".repeat(10_900 + below(30)),
      () => Array.from({ length: 9_350 + below(20) }, () => 0),
      () => Array.from({ length: 60 + below(6) }).reduce((inner) => [inner], 0),
    ])();
  const numbers = () => ({
    type: pick(["integer", "number"]),
    ...maybe(0.35, "minimum", bound),
    ...maybe(0.35, "maximum", bound),
    ...maybe(0.2, "exclusiveMinimum", bound),
    ...maybe(0.2, "exclusiveMaximum", bound),
    ...maybe(0.2, "multipleOf", () => pick([2, 3, 5, 0.5, 0.1, 7])),
  });
  const strings = () => ({
    type: "string",
    ...maybe(0.25, "minLength", length),
    ...maybe(0.25, "maxLength", length),
    ...maybe(0.25, "format", () => pick(FORMATS)),
    ...maybe(0.1, "pattern", () => pick(["^d", "^[0-9]+$", "run"])),
  });
  const lists = (depth) => ({
    type: "array",
    ...maybe(0.8, "items", () => schema(depth + 1)),
    ...maybe(0.15, "prefixItems", () => some(3, () => schema(depth + 1))),
    ...maybe(0.25, "minItems", length),
    ...maybe(0.25, "maxItems", length),
  });
  const objects = (depth) => {
    const properties = Object.fromEntries(some(4, () => [pick(NAMES), schema(depth + 1)]));
    const names = Object.keys(properties);
    return {
      type: "object",
      ...(chance(0.95) && { properties }),
      ...maybe(0.7, "required", () => names.filter(() => chance(0.7)).concat(chance(0.08) ? pick(NAMES) : [])),
      ...maybe(0.4, "additionalProperties", () => (chance(0.8) ? false : schema(depth + 1))),
    };
  };
  const branches = (depth) => Array.from({ length: 1 + below(3) }, () => schema(depth + 1));
  const schema = (depth) => {
    if (depth > 4) return { type: pick(["boolean", "string", "null", "integer"]) };
    const made = pick([
      numbers,
      strings,
      strings,
      () => ({ type: "boolean" }),
      () => ({ type: "null" }),
      () => lists(depth),
      () => lists(depth),
      () => objects(depth),
      () => objects(depth),
      () => ({ enum: some(3, literal) }),
      () => ({ const: literal() }),
      () => ({ $ref: pick(REFERENCES) }),
      () => ({ $ref: pick(REFERENCES) }),
      () => ({ type: some(3, () => pick(["null", "string", "integer", "boolean", "array", "object"])) }),
      () => ({ anyOf: branches(depth) }),
      () => ({ ...(chance(0.4) && objects(depth)), oneOf: branches(depth) }),
      () => ({ ...(chance(0.4) && objects(depth)), allOf: branches(depth) }),
      () => ({}),
      () => ({ properties: { a: schema(depth + 1) } }),
      () => chance(0.7),
    ])();
    if (typeof made === "boolean") return made;
    return {
      ...made,
      ...(chance(0.06) && { default: long && chance(0.3) ? large() : literal() }),
      ...(long && chance(0.05) && pick([{ const: large() }, { enum: [large()] }])),
      ...(chance(0.02) && pick([{ type: "thing" }, { type: null }, { required: [5, null, "a"] }, { items: null }])),
    };
  };
  const defs = () => ({ one: schema(1), two: schema(1), "a/b~": schema(2) });
  return {
    ...objects(0),
    ...maybe(0.05, "allOf", () => branches(1)),
    ...maybe(0.05, "anyOf", () => branches(1)),
    ...maybe(0.7, chance(0.9) ? "$defs" : "definitions", defs),
  };
}

export default {
  placeholder: {
    *cases({ random }) {
      for (let i = 0; i < CASES; i++) yield { input: schemas(random, { long: i % 40 === 39 }) };
    },
    run: (schema) => placeholderOutput(schema),
  },
};
