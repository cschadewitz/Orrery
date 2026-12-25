/** Makes values for a schema: ones that fit, and ones with something wrong in them. */

/** The same numbers for the same seed. */
export function random(seed) {
  let state = seed >>> 0;
  const next = () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const below = (n) => Math.floor(next() * n);
  return { next, below, chance: (p) => next() < p, pick: (list) => list[below(list.length)] };
}

const TEXTS = [
  "a",
  "b-1",
  "main",
  "run_1",
  "0",
  "1.2.3",
  "deploy the app",
  "https://example.com/dashboard/",
  "http://127.0.0.1:8080/dashboard/",
  "https://example.com",
  "/srv/app",
  "src/index.ts",
  "2026-01-02T03:04:05.678Z",
  "2026-01-02T03:04:05+02:00",
  "2026-01-02",
  "6f1c1f0e-5a43-4b0e-9a53-0c8f3d3b7a11",
  "0123456789abcdef".repeat(4),
  "0123456789abcdef0123456789abcdef01234567",
  `sha256:${"ab".repeat(32)}`,
  "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
  "refs/heads/main",
  "owner/repo",
  "*",
  "",
  " padded ",
  "é",
  "𝒳y",
  "one\ntwo",
  "TOKEN",
];
const JUNK = () => [
  null,
  true,
  false,
  0,
  -1,
  1.5,
  3,
  1e21,
  2 ** 60,
  -(2 ** 60),
  "",
  "x",
  "x".repeat(300),
  "𝒳".repeat(9),
  [],
  ["x"],
  [1, null],
  {},
  { length: 0 },
  { length: "7" },
  { a: 1, 5: 2 },
];

/** A text that a pattern matches: enough of the syntax for the patterns in the sources. */
function matching(source, rng) {
  let at = 0;
  const CLASSES = { d: "0123456789", w: "abcXYZ019_", s: " \t", S: "a-Z/9", D: "ab-", W: "- ." };
  const escaped = () => {
    const c = source[at++];
    if (c === "u" || c === "x") {
      const braced = source[at] === "{";
      const size = braced ? source.indexOf("}", at) - at - 1 : c === "u" ? 4 : 2;
      if (braced) at++;
      const code = parseInt(source.slice(at, at + size), 16);
      at += size + (braced ? 1 : 0);
      return String.fromCodePoint(code);
    }
    if (c === "p" || c === "P") {
      at = source.indexOf("}", at) + 1;
      return c === "p" ? "\u0001" : "ab1";
    }
    return CLASSES[c] ?? { n: "\n", r: "\r", t: "\t", 0: "\0", b: "" }[c] ?? c;
  };
  const set = () => {
    const not = source[at] === "^";
    if (not) at++;
    let chars = "";
    while (source[at] !== "]") {
      let from = source[at++];
      if (from === "\\") from = escaped();
      if (source[at] === "-" && source[at + 1] !== "]" && from.length === 1) {
        at++;
        let to = source[at++];
        if (to === "\\") to = escaped();
        for (let code = from.charCodeAt(0); code <= to.charCodeAt(0) && chars.length < 400; code++)
          chars += String.fromCharCode(code);
      } else chars += from;
    }
    at++;
    if (!not) return chars;
    return [..."abcXYZ0189-_./: @"].filter((c) => !chars.includes(c)).join("") || "é";
  };
  const alternatives = () => {
    const options = [[]];
    while (at < source.length && source[at] !== ")") {
      const c = source[at++];
      if (c === "|") {
        options.push([]);
        continue;
      }
      if (c === "^" || c === "$") continue;
      let make;
      if (c === "(") {
        let skip = false;
        if (source[at] === "?") {
          const end = source[at + 1] === ":" ? 2 : source[at + 1] === "<" && !"=!".includes(source[at + 2]) ? -1 : 0;
          if (end === 0) skip = true;
          at = end === -1 ? source.indexOf(">", at) + 1 : at + (end || 2);
        }
        const inner = alternatives();
        at++;
        make = skip ? () => "" : inner;
      } else {
        const chars = c === "\\" ? escaped() : c === "[" ? set() : c === "." ? "abc 1-" : c;
        const list = [...chars];
        make = () => (list.length === 0 ? "" : rng.pick(list));
      }
      let [low, high] = [1, 1];
      const quantifier = /^(?:([*+?])|\{(\d+)(,?)(\d*)\})\??/.exec(source.slice(at));
      if (quantifier) {
        at += quantifier[0].length;
        if (quantifier[1]) [low, high] = { "*": [0, 3], "+": [1, 4], "?": [0, 1] }[quantifier[1]];
        else {
          low = Number(quantifier[2]);
          high = quantifier[4] ? Math.min(Number(quantifier[4]), low + 5) : quantifier[3] ? low + 3 : low;
        }
      }
      options.at(-1).push(() => {
        let out = "";
        for (let count = low + rng.below(high - low + 1); count > 0; count--) out += make();
        return out;
      });
    }
    return () =>
      rng
        .pick(options)
        .map((part) => part())
        .join("");
  };
  return alternatives()();
}

const accepts = (schema, value) => schema.safeParse(value).success;

function text(schema, rng) {
  const at = schema._zod.def;
  const checks = [...(schema._zod.traits.has("$ZodCheck") ? [schema] : []), ...(at.checks ?? [])].map(
    (check) => check._zod.def,
  );
  let last = "a";
  for (let tries = 0; tries < 24; tries++) {
    const pattern = rng.pick(checks.filter((check) => check.pattern).concat([undefined]))?.pattern;
    last = pattern && tries < 16 ? matching(pattern.source, rng) : rng.pick(TEXTS);
    const min = Math.max(0, ...checks.map((check) => check.minimum ?? check.length ?? 0));
    if (last.length < min && min < 2000) last = last.padEnd(min, "a");
    if (accepts(schema, last)) return last;
  }
  return last;
}

function count(schema, rng) {
  let last = 1;
  const limits = (schema._zod.def.checks ?? []).map((check) => check._zod.def.value).filter((v) => v !== undefined);
  for (let tries = 0; tries < 12; tries++) {
    last = rng.pick([0, 1, 2, 5, 60, 0.5, 1000, 1767323045678, ...limits, ...limits.map((v) => v + 1)]);
    if (accepts(schema, last)) return last;
  }
  return last;
}

/** A value that fits, if its refinements let one through. */
export function sample(schema, rng, depth = 0) {
  if (depth > 30) return null;
  const at = schema._zod.def;
  const inner = (of) => sample(of, rng, depth + 1);
  const several = () => (depth > 6 ? 0 : rng.pick([0, 1, 1, 2, 3]));
  switch (at.type) {
    case "string":
      return text(schema, rng);
    case "number":
      return count(schema, rng);
    case "boolean":
      return rng.chance(0.5);
    case "null":
      return null;
    case "unknown":
    case "any":
    case "custom":
      return rng.pick([...JUNK(), { b: [1, { c: "d" }], a: null }]);
    case "literal":
      return rng.pick(at.values);
    case "enum":
      return rng.pick(Object.values(at.entries));
    case "array": {
      const checks = (at.checks ?? []).map((check) => check._zod.def);
      const min = Math.max(0, ...checks.map((check) => check.minimum ?? check.length ?? 0));
      const max = Math.min(50, ...checks.map((check) => check.maximum ?? check.length ?? 50));
      const size = Math.min(max, Math.max(min, several()));
      return Array.from({ length: Math.min(size, 50) }, () => inner(at.element));
    }
    case "object": {
      const out = {};
      for (const [key, of] of Object.entries(at.shape)) {
        if (of._zod.optin !== undefined && rng.chance(depth > 5 ? 0.95 : 0.5)) continue;
        const value = inner(of);
        if (value !== undefined) out[key] = value;
      }
      if (at.catchall && at.catchall._zod.def.type !== "never" && rng.chance(0.5)) out.extra1 = inner(at.catchall);
      return out;
    }
    case "record": {
      const keys = at.keyType._zod.values;
      const out = {};
      if (keys && !at.partial) for (const key of keys) out[key] = inner(at.valueType);
      else for (let i = several(); i > 0; i--) out[inner(at.keyType)] = inner(at.valueType);
      return out;
    }
    case "union": {
      const flat = at.options.filter(
        (of) => !["array", "object", "record", "lazy", "union"].includes(of._zod.def.type),
      );
      return inner(rng.pick(depth > 5 && flat.length > 0 ? flat : at.options));
    }
    case "intersection":
      return Object.assign({}, inner(at.left), inner(at.right));
    case "tuple":
      return at.items.map(inner);
    case "optional":
    case "default":
      return rng.chance(0.3) ? undefined : inner(at.innerType);
    case "nullable":
      return rng.chance(0.3) ? null : inner(at.innerType);
    case "pipe":
      return inner(at.in._zod.def.type === "transform" ? at.out : at.in);
    case "lazy":
      return inner(schema._zod.innerType);
    default:
      return undefined;
  }
}

/** Changes a few things in a value. */
export function spoil(value, rng) {
  const box = { value: structuredClone(value) };
  for (let times = 1 + rng.below(3); times > 0; times--) {
    let [parent, key] = [box, "value"];
    while (typeof parent[key] === "object" && parent[key] !== null && rng.chance(0.75)) {
      const keys = Object.keys(parent[key]);
      if (keys.length === 0) break;
      [parent, key] = [parent[key], rng.pick(keys)];
    }
    const at = parent[key];
    if (typeof at === "object" && at !== null && !Array.isArray(at) && rng.chance(0.5)) {
      const name = rng.pick(["other", "7", "__proto__", "zz top", ...Object.keys(at)]);
      if (rng.chance(0.3)) delete at[name];
      else
        Object.defineProperty(at, name, {
          value: rng.pick(JUNK()),
          enumerable: true,
          writable: true,
          configurable: true,
        });
    } else if (Array.isArray(at) && rng.chance(0.5)) {
      if (rng.chance(0.5)) at.push(rng.pick(JUNK()));
      else while (at.length > 0 && at.length < 40) at.push(at[0]);
    } else if (Array.isArray(parent) || parent === box || rng.chance(0.7)) parent[key] = rng.pick(JUNK());
    else delete parent[key];
  }
  return box.value;
}
