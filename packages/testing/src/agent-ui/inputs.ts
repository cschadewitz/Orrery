/**
 * Hostile inputs no file can hold (#1975): values that are not JSON at all, and specs made by
 * putting one bad thing at each place a spec has. A validator is handed whatever a caller
 * sends, so the property under test is the same for all of them: a bounded list of issues, in
 * bounded time, and never a throw.
 */
import { BANNED_KEYS, HOSTILE_TEXTS, PROTOTYPE_KEYS } from "./texts.js";
import type { Json } from "./specs.js";

/** A small valid spec with one of everything a key can be put on. */
export function baseSpec(): Json {
  return {
    spec: { major: 1, minor: 0 },
    title: "Runs and sessions",
    summary: "What is running now.",
    data: {
      runs: { source: "runs.list", params: { status: ["running"] }, limit: 10 },
      slots: { source: "agents.sessionSlots" },
    },
    root: {
      id: "root",
      kind: "stack",
      children: [
        { id: "about", kind: "note", text: "Runs that are going now." },
        { id: "inUse", kind: "stat", label: "Sessions in use", value: { data: "slots", field: "inUse" } },
        {
          id: "table",
          kind: "table",
          data: "runs",
          columns: [
            { field: "run", label: "Run" },
            { field: "status", label: "Status", as: "status" },
          ],
        },
      ],
    },
  };
}

type Path = readonly (string | number)[];

/** Every object in `value` (the value itself included), with the path to it. */
export function objectPaths(value: unknown, path: Path = []): Path[] {
  if (Array.isArray(value)) return value.flatMap((item, index) => objectPaths(item, [...path, index]));
  if (value === null || typeof value !== "object") return [];
  return [path, ...Object.entries(value).flatMap(([key, child]) => objectPaths(child, [...path, key]))];
}

/** Every string in `value`, with the path to it. */
export function stringPaths(value: unknown, path: Path = []): Path[] {
  if (typeof value === "string") return [path];
  if (Array.isArray(value)) return value.flatMap((item, index) => stringPaths(item, [...path, index]));
  if (value === null || typeof value !== "object") return [];
  return Object.entries(value).flatMap(([key, child]) => stringPaths(child, [...path, key]));
}

/** A deep copy of `spec` with `change` applied to whatever sits at `path`. */
export function changedAt(
  spec: Json,
  path: Path,
  change: (holder: Record<string | number, unknown>, key: string | number) => void,
): Json {
  const copy = structuredClone(spec);
  if (path.length === 0) {
    const holder = { value: copy as unknown };
    change(holder, "value");
    return holder.value as Json;
  }
  let holder = copy as Record<string | number, unknown>;
  for (const key of path.slice(0, -1)) holder = holder[key] as Record<string | number, unknown>;
  change(holder, path.at(-1)!);
  return copy;
}

export interface HostileInput {
  readonly label: string;
  readonly input: unknown;
  /** A code the refusal must carry, when one code is the point. */
  readonly code?: string;
  /** True for the few that are a spec after all, and must be read as one. */
  readonly accepted?: boolean;
}

/**
 * `baseSpec` with each banned key added to each object it has, one at a time: wherever a key is
 * put, it is `unknown-key` (or, on `data`, whose keys are binding ids, not a binding).
 */
export function bannedKeyInputs(): HostileInput[] {
  const base = baseSpec();
  const inputs: HostileInput[] = [];
  for (const path of objectPaths(base)) {
    const at = path.join(".") || "(spec)";
    // `data` and `params` are keyed by ids and filters of their own; a stray key there is refused under another name.
    const code = at === "data" ? undefined : "unknown-key";
    for (const key of BANNED_KEYS) {
      let present = false;
      const input = changedAt(base, path, (holder, last) => {
        const target = holder[last] as Json;
        present = Object.hasOwn(target, key);
        if (!present) target[key] = "x";
      });
      if (!present) inputs.push({ label: `${key} at ${at}`, input, ...(code ? { code } : {}) });
    }
  }
  return inputs;
}

/** `baseSpec` with each prototype key as an own key of each object it has. */
export function prototypeKeyInputs(): HostileInput[] {
  const base = baseSpec();
  return objectPaths(base).flatMap((path) =>
    PROTOTYPE_KEYS.map((key) => ({
      label: `${key} at ${path.join(".") || "(spec)"}`,
      code: "forbidden-key",
      input: changedAt(base, path, (holder, last) => {
        Object.defineProperty(holder[last], key, {
          value: { polluted: true },
          enumerable: true,
          configurable: true,
          writable: true,
        });
      }),
    })),
  );
}

/** `baseSpec` with each hostile text in place of each string it has. */
export function hostileTextInputs(): HostileInput[] {
  const base = baseSpec();
  return stringPaths(base).flatMap((path) =>
    Object.entries(HOSTILE_TEXTS).map(([name, text]) => ({
      label: `${name} at ${path.join(".")}`,
      input: changedAt(base, path, (holder, last) => {
        holder[last] = text;
      }),
    })),
  );
}

/** `baseSpec` with each extreme number in place of each number it has, and of some strings. */
export function extremeNumberInputs(): HostileInput[] {
  const numbers = [
    Number.NaN,
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
    Number.MAX_VALUE,
    Number.MIN_VALUE,
    Number.MAX_SAFE_INTEGER,
    Number.MAX_SAFE_INTEGER + 2,
    Number.MIN_SAFE_INTEGER,
    -0,
    -1,
    0,
    0.5,
    1e21,
    2 ** 31,
    2 ** 32,
  ];
  const base = baseSpec();
  const places: Path[] = [
    ["spec", "major"],
    ["spec", "minor"],
    ["data", "runs", "limit"],
    ["title"],
    ["root", "children", 2, "columns"],
  ];
  return places.flatMap((path) =>
    numbers.map((value) => ({
      label: `${String(Object.is(value, -0) ? "-0" : value)} at ${path.join(".")}`,
      input: changedAt(base, path, (holder, last) => {
        holder[last] = value;
      }),
    })),
  );
}

/**
 * Values that are not a spec and mostly not JSON: every primitive, exotic objects, cycles,
 * getters and proxies that throw, and shapes far past every bound. `limits` sizes the big ones.
 */
export function exoticInputs(limits: { specBytes: number; nodes: number }): HostileInput[] {
  const base = baseSpec();
  const cyclic = baseSpec();
  (cyclic.root as Json).self = cyclic;
  const throwing = baseSpec();
  Object.defineProperty(throwing, "title", {
    enumerable: true,
    get() {
      throw new Error("a getter that throws");
    },
  });
  const proxy = new Proxy(baseSpec(), {
    ownKeys() {
      throw new Error("a proxy that throws");
    },
  });
  const revoked = Proxy.revocable({}, {});
  revoked.revoke();
  let deep: unknown = { id: "leaf", kind: "note", text: "x" };
  for (let level = 0; level < 5000; level++) deep = { id: `n${level}`, kind: "stack", children: [deep] };
  let deepArray: unknown = "x";
  for (let level = 0; level < 5000; level++) deepArray = [deepArray];
  const wide = {
    id: "root",
    kind: "stack",
    children: Array.from({ length: 50_000 }, (_, index) => ({ id: `n${index}`, kind: "note", text: "x" })),
  };
  const symbolKey = baseSpec();
  (symbolKey as Record<symbol, unknown>)[Symbol("hidden")] = "x";
  class Exotic {
    spec = base.spec;
    title = base.title;
    data = base.data;
    root = base.root;
  }
  const inherited = Object.create(base) as Json;
  return [
    { label: "undefined", input: undefined },
    { label: "null", input: null },
    { label: "true", input: true },
    { label: "a number", input: 7 },
    { label: "NaN", input: Number.NaN },
    { label: "a bigint", input: 7n },
    { label: "a symbol", input: Symbol("spec") },
    { label: "a string", input: JSON.stringify(base) },
    { label: "a function", input: () => base },
    { label: "an array", input: [base] },
    { label: "an empty object", input: {} },
    { label: "a Date", input: new Date(0) },
    { label: "a Map", input: new Map(Object.entries(base)) },
    { label: "a typed array", input: new Uint8Array(16) },
    { label: "a class instance", input: new Exotic() },
    { label: "an object that inherits a spec", input: inherited },
    { label: "a null-prototype spec", input: Object.assign(Object.create(null) as Json, base), accepted: true },
    { label: "a symbol key", input: symbolKey, code: "not-json" },
    { label: "a cycle", input: cyclic },
    { label: "a getter that throws", input: throwing },
    { label: "a proxy that throws", input: proxy },
    { label: "a revoked proxy", input: revoked.proxy },
    { label: "a function as a value", input: { ...base, summary: () => "x" }, code: "not-json" },
    { label: "a Date as a value", input: { ...base, summary: new Date(0) }, code: "not-json" },
    { label: "a bigint as a value", input: { ...base, data: { runs: { source: "runs.list", limit: 10n } } } },
    { label: "undefined as a value", input: { ...base, summary: undefined } },
    { label: "a tree 5000 levels deep", input: { ...base, root: deep }, code: "too-deep" },
    { label: "an array 5000 levels deep", input: { ...base, summary: deepArray }, code: "too-deep" },
    { label: "50 000 nodes", input: { ...base, root: wide } },
    { label: "a title of a megabyte", input: { ...base, title: "T".repeat(1024 * 1024) }, code: "too-large" },
    { label: "a megabyte in one key", input: { ...base, ["k".repeat(1024 * 1024)]: 1 }, code: "too-large" },
    {
      label: "a quarter of a million bindings",
      input: { ...base, data: Object.fromEntries(Array.from({ length: 250_000 }, (_, index) => [`b${index}`, 1])) },
    },
    {
      label: "a sparse array of a billion",
      input: { ...base, root: { id: "root", kind: "stack", children: new Array(1_000_000_000) } },
    },
    {
      label: "an array just past the byte bound",
      input: { ...base, summary: new Array(limits.specBytes + 1).fill(0) },
      code: "too-large",
    },
    {
      label: "children past the node bound, none a node",
      input: { ...base, root: { id: "root", kind: "stack", children: new Array(limits.nodes + 1).fill(null) } },
    },
  ];
}
