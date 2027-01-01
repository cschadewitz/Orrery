/**
 * View spec v1 and its validator (#1965): every fixture under `fixtures/agent-ui-v1/` parses or
 * fails exactly as the manifest says, nothing passes through, and the validator never throws.
 */
import { readFileSync, readdirSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  UI_COMPONENTS,
  UI_COUNT_FIELD,
  UI_DATA_SOURCES,
  UI_EXAMPLE_SPEC,
  UI_LIMITS,
  UI_PLACEHOLDER_KIND,
  UI_SPEC_VERSION,
  UiDataQueryResultSchema,
  UiSpecIssueSchema,
  UiViewSpecSchema,
  canonicalJson,
  readUiCell,
  uiDataSource,
  uiInertText,
  uiNodes,
  uiSpecSources,
  uiTextProblem,
  utf8Bytes,
  validateUiSpec,
  type UiSpecValidation,
  type UiViewSpec,
} from "@orrery/protocol";
import { LIMIT_FIXTURES } from "./fixtures/agent-ui-limits.js";

const ROOT = fileURLToPath(new URL("../fixtures/agent-ui-v1/", import.meta.url));
const read = (file: string): unknown => JSON.parse(readFileSync(join(ROOT, file), "utf8"));

interface Manifest {
  spec: { major: number; minor: number };
  valid: { file: string; warnings: string[] }[];
  invalid: { file: string; codes: string[]; why: string }[];
  limits: { file: string; valid: boolean; codes?: string[] }[];
  newer: {
    file: string;
    refuse: string[];
    placeholders?: { id: string; of: string }[];
    opaqueBindings?: string[];
    placeholderCodes?: string[];
  }[];
  data: { file: string; spec: string; conforms: boolean }[];
  /** Canned `ui.feedback.list` results (#1972); checked in agent-ui-feedback.test.ts. */
  feedback: { file: string }[];
  /** Hostile specs (#1975); checked in agent-ui-hostile-1975.test.ts. */
  hostile: { file: string }[];
  /** Recorded real-model runs (#1974); checked in the daemon's coordinator-views-recorded-1974.test.ts. */
  recorded: { file: string }[];
}
const manifest = read("manifest.json") as Manifest;

const codes = (result: UiSpecValidation): string[] =>
  result.ok ? [] : [...new Set(result.issues.map((issue) => issue.code))].sort();
const expectValid = (result: UiSpecValidation): UiViewSpec => {
  expect(result.ok ? [] : result.issues).toEqual([]);
  if (!result.ok) throw new Error("unreachable");
  return result.spec;
};
const filesUnder = (dir: string): string[] =>
  readdirSync(join(ROOT, dir), { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? filesUnder(join(dir, entry.name)) : [join(dir, entry.name).replaceAll("\\", "/")],
  );

describe("the agent-ui-v1 fixtures", () => {
  it("are all listed in the manifest, and the manifest lists nothing that is missing", () => {
    const listed = [
      ...manifest.valid,
      ...manifest.invalid,
      ...manifest.limits,
      ...manifest.newer,
      ...manifest.data,
      ...manifest.feedback,
      ...manifest.hostile,
      ...manifest.recorded,
    ].map((entry) => entry.file);
    const onDisk = filesUnder("").filter((file) => file.endsWith(".json") && file !== "manifest.json");
    expect([...listed].sort()).toEqual(onDisk.sort());
    expect(new Set(listed).size).toBe(listed.length);
    expect(manifest.spec).toEqual(UI_SPEC_VERSION);
  });

  it.each(manifest.valid)("accepts $file as written", ({ file, warnings }) => {
    const input = read(file);
    const result = validateUiSpec(input);
    const spec = expectValid(result);
    // No defaults, no coercion: what is stored and digested is what was written.
    expect(spec).toEqual(input);
    expect(result.ok && [...new Set(result.warnings.map((warning) => warning.code))].sort()).toEqual(warnings);
    expect(UiViewSpecSchema.safeParse(input).success).toBe(true);
    // A reader that tolerates newer minors reads a current spec exactly as a writer does.
    expect(validateUiSpec(input, { newerMinor: "placeholder" })).toEqual(result);
  });

  it.each(manifest.invalid)("refuses $file: $why", ({ file, codes: expected }) => {
    const result = validateUiSpec(read(file));
    expect(result.ok).toBe(false);
    expect(codes(result)).toEqual(expected);
    if (result.ok) return;
    expect(result.issues.length).toBeGreaterThan(0);
    for (const issue of result.issues) {
      expect(UiSpecIssueSchema.safeParse(issue).success).toBe(true);
      // Nothing echoed from a spec reaches a message raw.
      expect(issue.message).not.toMatch(/[\p{Cc}\p{Cf}\p{Co}]/u);
      expect(issue.path).not.toMatch(/[\p{Cc}\p{Cf}\p{Co}<>]/u);
    }
    // A reader is no more lenient about a current-minor spec than a writer.
    expect(codes(validateUiSpec(read(file), { newerMinor: "placeholder" }))).toEqual(expected);
  });

  it("covers every component kind and every data source with a valid fixture", () => {
    const kinds = new Set<string>();
    const sources = new Set<string>();
    for (const { file } of manifest.valid) {
      const spec = expectValid(validateUiSpec(read(file)));
      for (const { node } of uiNodes(spec)) kinds.add(node.kind);
      for (const binding of Object.values(spec.data)) sources.add(binding.source);
    }
    expect([...kinds].sort()).toEqual(Object.keys(UI_COMPONENTS).sort());
    expect([...sources].sort()).toEqual(Object.keys(UI_DATA_SOURCES).sort());
  });

  it("holds the worked example equal to the Active work fixture", () => {
    expect(UI_EXAMPLE_SPEC).toEqual(read("valid/active-work.json"));
    expect(uiSpecSources(UI_EXAMPLE_SPEC)).toContainEqual({
      binding: "agents",
      source: "agents.list",
      permission: "agents.read",
    });
  });
});

describe("the limits", () => {
  it("are the ones the design names", () => {
    expect(UI_LIMITS).toMatchObject({
      specBytes: 65536,
      nodes: 200,
      depth: 8,
      bindings: 16,
      columns: 8,
      rows: 100,
      drawnRows: 1000,
      titleChars: 80,
      summaryChars: 200,
      labelChars: 80,
      noteChars: 600,
      notes: 6,
      groups: 20,
      pairs: 12,
      gridColumns: 4,
    });
  });

  it("lists the same limit fixtures as the builders", () => {
    expect(manifest.limits).toEqual(
      LIMIT_FIXTURES.map(({ file, valid, codes: expected }) => ({
        file,
        valid,
        ...(expected ? { codes: expected } : {}),
      })),
    );
  });

  it.each(LIMIT_FIXTURES)(
    "$file holds what its builder makes, and is valid: $valid",
    ({ file, valid, codes: expected, build }) => {
      const built = build();
      // The file is the builder's value; `ORRERY_WRITE_FIXTURES=1` rewrites it (then run the formatter).
      if (process.env.ORRERY_WRITE_FIXTURES === "1") {
        mkdirSync(dirname(join(ROOT, file)), { recursive: true });
        writeFileSync(join(ROOT, file), `${JSON.stringify(built, null, 2)}\n`);
      }
      expect(JSON.parse(readFileSync(join(ROOT, file), "utf8"))).toEqual(built);
      const result = validateUiSpec(built);
      expect(codes(result)).toEqual(expected ?? []);
      expect(result.ok).toBe(valid);
    },
  );

  it("measures a spec's size on its canonical JSON, in bytes", () => {
    const at = LIMIT_FIXTURES.find((fixture) => fixture.file === "limits/bytes-at-limit.json")!.build();
    const over = LIMIT_FIXTURES.find((fixture) => fixture.file === "limits/bytes-over.json")!.build();
    expect(utf8Bytes(canonicalJson(at))).toBeLessThanOrEqual(UI_LIMITS.specBytes);
    expect(utf8Bytes(canonicalJson(at))).toBeGreaterThan(UI_LIMITS.specBytes - 1000);
    expect(utf8Bytes(canonicalJson(over))).toBeGreaterThan(UI_LIMITS.specBytes);
    // Key order and white space are not part of a spec.
    expect(canonicalJson({ b: [1, { d: null, c: "x" }], a: true })).toBe('{"a":true,"b":[1,{"c":"x","d":null}]}');
    // Multi-byte text counts in bytes, not characters.
    expect(utf8Bytes("né")).toBe(3);
  });

  it("answers a bounded list of issues, and says how many it left out", () => {
    const spec = read("valid/minimal.json") as Record<string, unknown>;
    const noisy = {
      ...spec,
      root: {
        id: "root",
        kind: "stack",
        children: Array.from({ length: 120 }, (_, index) => ({ id: `n${index}`, kind: "note", text: "x", style: 1 })),
      },
    };
    const result = validateUiSpec(noisy);
    expect(result.ok).toBe(false);
    if (result.ok) return;
    expect(result.issues).toHaveLength(UI_LIMITS.issues);
    expect(result.issues.at(-1)).toMatchObject({
      code: "too-many-issues",
      message: expect.stringMatching(/^\d+ more/),
    });
  });
});

describe("a spec from a newer minor", () => {
  it.each(manifest.newer)("$file: a writer refuses it, a reader keeps what it knows", (entry) => {
    const input = read(entry.file);
    expect(codes(validateUiSpec(input))).toEqual(entry.refuse);
    const result = validateUiSpec(input, { newerMinor: "placeholder" });
    if (entry.placeholderCodes) {
      expect(codes(result)).toEqual(entry.placeholderCodes);
      return;
    }
    const spec = expectValid(result);
    const placeholders = [...uiNodes(spec)].flatMap(({ node }) =>
      node.kind === UI_PLACEHOLDER_KIND ? [{ id: node.id, of: node.of }] : [],
    );
    expect(placeholders).toEqual(entry.placeholders);
    // A placeholder keeps its id and the kind it named: none of its props, none of its children.
    for (const { node } of uiNodes(spec))
      if (node.kind === UI_PLACEHOLDER_KIND) expect(Object.keys(node).sort()).toEqual(["id", "kind", "of"]);
    expect(Object.keys(spec.data).filter((id) => !uiDataSource(spec.data[id]!.source))).toEqual(entry.opaqueBindings);
  });

  it("never accepts a $placeholder a spec wrote itself, in either mode", () => {
    const spec = read("valid/minimal.json") as Record<string, unknown>;
    for (const minor of [0, 1, 2]) {
      const forged = {
        ...spec,
        spec: { major: 1, minor },
        root: { id: "root", kind: UI_PLACEHOLDER_KIND, of: "table" },
      };
      expect(codes(validateUiSpec(forged, { newerMinor: "placeholder" }))).toEqual(["unknown-kind"]);
    }
    expect(
      UiViewSpecSchema.safeParse({ ...spec, root: { id: "root", kind: UI_PLACEHOLDER_KIND, of: "table" } }).success,
    ).toBe(false);
  });
});

/** Every plain object inside `value`, with a way to get a copy of the whole holding one more key. */
function* objectsIn(value: unknown, path: (string | number)[] = []): Generator<(string | number)[]> {
  if (Array.isArray(value)) for (const [index, item] of value.entries()) yield* objectsIn(item, [...path, index]);
  else if (value !== null && typeof value === "object") {
    yield path;
    for (const [key, item] of Object.entries(value)) yield* objectsIn(item, [...path, key]);
  }
}
function withKeyAt(root: unknown, path: (string | number)[], key: string, value: unknown): unknown {
  const copy = structuredClone(root);
  let at = copy as Record<string | number, unknown>;
  for (const segment of path) at = at[segment] as Record<string | number, unknown>;
  at[key] = value;
  return copy;
}

describe("no pass-through", () => {
  const PASS_THROUGH = [
    "style",
    "class",
    "className",
    "html",
    "innerHTML",
    "dangerouslySetInnerHTML",
    "href",
    "src",
    "url",
    "onClick",
    "onclick",
    "onload",
    "expr",
    "if",
    "template",
    "script",
    "tone",
    "color",
  ];

  it("refuses any key no schema names, at every object of every valid fixture", () => {
    let checked = 0;
    for (const { file } of manifest.valid) {
      const input = read(file);
      for (const path of objectsIn(input)) {
        // `data` is the one open record: a new key there is a new binding, refused for its shape.
        const isBindingRecord = path.length === 1 && path[0] === "data";
        for (const key of PASS_THROUGH) {
          const result = validateUiSpec(withKeyAt(input, path, key, "javascript:alert(1)"));
          expect(result.ok, `${file} ${path.join(".")} ${key}`).toBe(false);
          if (!isBindingRecord) expect(codes(result), `${file} ${path.join(".")} ${key}`).toContain("unknown-key");
          checked += 1;
        }
      }
    }
    expect(checked).toBeGreaterThan(2000);
  });

  it("answers the spec it was given, never a different one", () => {
    const input = read("valid/active-work.json");
    const before = JSON.stringify(input);
    const result = validateUiSpec(input);
    expect(JSON.stringify(input)).toBe(before);
    expect(result.ok && result.spec).not.toBe(input);
  });
});

/** A small seeded generator, so a failure names a seed that reproduces it. */
function prng(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const HOSTILE_STRINGS = [
  "",
  " ",
  "__proto__",
  "constructor",
  "prototype",
  "$placeholder",
  "$count",
  "toString",
  "hasOwnProperty",
  "<script>alert(1)</script>",
  "javascript:alert(1)",
  "{{ 7 * 7 }}",
  "${process.env.HOME}",
  "\u202e\u2066reversed",
  "a\u200bb",
  "\ud800",
  "e\u0301",
  "x".repeat(700),
  "runs.list",
  "table",
  "stack",
  "status",
  "\n\n\n\n\n\n\n\n\n\n",
  "\u0000",
];

function hostileValue(random: () => number, depth: number): unknown {
  const pick = Math.floor(random() * 24);
  const text = () => HOSTILE_STRINGS[Math.floor(random() * HOSTILE_STRINGS.length)]!;
  switch (pick) {
    case 0:
      return null;
    case 1:
      return undefined;
    case 2:
      return random() < 0.5;
    case 3:
      return [0, -1, 1.5, 1e308, Number.MAX_SAFE_INTEGER, NaN, Infinity, -Infinity, -0][Math.floor(random() * 9)];
    case 4:
      return text();
    case 5:
      return () => "function";
    case 6:
      return Symbol("symbol");
    case 7:
      return 10n;
    case 8:
      return new Date(0);
    case 9:
      return new Map([["a", 1]]);
    case 10: {
      const cycle: Record<string, unknown> = { id: "a", kind: "stack" };
      cycle.children = [cycle];
      return cycle;
    }
    case 11:
      return new Proxy(
        {},
        {
          get() {
            throw new Error("trap");
          },
          ownKeys() {
            throw new Error("trap");
          },
        },
      );
    case 12:
      return Object.defineProperty({}, "kind", {
        enumerable: true,
        get() {
          throw new Error("getter");
        },
      });
    case 13:
      return Object.create({ kind: "note", id: "inherited", text: "inherited" }) as unknown;
    case 14:
      return JSON.parse(`{"__proto__": {"polluted": true}, "id": "a", "kind": "note", "text": "x"}`) as unknown;
    case 15: {
      const sparse: unknown[] = [];
      sparse[5] = "x";
      return sparse;
    }
    case 16:
      return new (class Node {
        id = "a";
        kind = "note";
        text = "x";
      })();
    default: {
      if (depth > 5) return text();
      if (random() < 0.4)
        return Array.from({ length: Math.floor(random() * 5) }, () => hostileValue(random, depth + 1));
      const keys = [
        "id",
        "kind",
        "children",
        "data",
        "field",
        "as",
        "columns",
        "label",
        "value",
        "spec",
        "title",
        "root",
        "source",
        "params",
        "limit",
        "text",
        "major",
        "minor",
        text(),
      ];
      const object: Record<string, unknown> = {};
      for (let count = Math.floor(random() * 6); count > 0; count--)
        object[keys[Math.floor(random() * keys.length)]!] = hostileValue(random, depth + 1);
      return object;
    }
  }
}

/** One random edit somewhere inside a copy of `spec`: a value replaced, a key removed or added. */
function mutate(spec: unknown, random: () => number): unknown {
  const copy = structuredClone(spec);
  const paths = [...objectsIn(copy)];
  const path = paths[Math.floor(random() * paths.length)]!;
  let at = copy as Record<string | number, unknown>;
  for (const segment of path) at = at[segment] as Record<string | number, unknown>;
  const keys = Object.keys(at);
  const roll = random();
  if (roll < 0.25 && keys.length > 0) delete at[keys[Math.floor(random() * keys.length)]!];
  else if (roll < 0.75 && keys.length > 0) at[keys[Math.floor(random() * keys.length)]!] = hostileValue(random, 3);
  else at[HOSTILE_STRINGS[Math.floor(random() * HOSTILE_STRINGS.length)]! || "k"] = hostileValue(random, 3);
  return copy;
}

describe("the validator on arbitrary input", () => {
  const settle = (input: unknown, label: string): void => {
    for (const newerMinor of ["refuse", "placeholder"] as const) {
      let result: UiSpecValidation;
      try {
        result = validateUiSpec(input, { newerMinor });
      } catch (error) {
        throw new Error(`validateUiSpec threw for ${label}: ${String(error)}`, { cause: error });
      }
      if (result.ok) {
        // What it accepts is stable: validating its own answer accepts it again, unchanged.
        const again = validateUiSpec(result.spec, { newerMinor: "placeholder" });
        expect(again.ok, label).toBe(
          newerMinor === "refuse" || ![...uiNodes(result.spec)].some(({ node }) => node.kind === UI_PLACEHOLDER_KIND),
        );
        expect(utf8Bytes(canonicalJson(result.spec))).toBeLessThanOrEqual(UI_LIMITS.specBytes);
        expect([...uiNodes(result.spec)].length).toBeLessThanOrEqual(UI_LIMITS.nodes);
      } else {
        expect(result.issues.length, label).toBeGreaterThan(0);
        expect(result.issues.length, label).toBeLessThanOrEqual(UI_LIMITS.issues);
        for (const issue of result.issues) expect(UiSpecIssueSchema.safeParse(issue).success, label).toBe(true);
      }
    }
  };

  it("never throws on random and adversarial values", () => {
    const random = prng(1965);
    for (let round = 0; round < 3000; round++) settle(hostileValue(random, 0), `random value ${round}`);
  });

  it("never throws on a valid spec with one hostile edit, and never accepts a forbidden key", () => {
    const random = prng(2140);
    const specs = manifest.valid.map(({ file }) => read(file));
    for (let round = 0; round < 3000; round++) {
      const edited = mutate(specs[round % specs.length], random);
      settle(edited, `edit ${round}`);
      const result = validateUiSpec(edited);
      if (result.ok) expect(JSON.stringify(result.spec)).not.toMatch(/"(?:__proto__|constructor|prototype)":/);
    }
    expect(({} as { polluted?: boolean }).polluted).toBeUndefined();
  });

  it.each<[string, () => unknown, string]>([
    [
      "a cycle",
      (): unknown => {
        const node: Record<string, unknown> = { id: "root", kind: "stack" };
        node.children = [node];
        return { spec: { major: 1, minor: 0 }, title: "Loop", data: {}, root: node };
      },
      "too-deep",
    ],
    [
      "a very deep array",
      (): unknown => {
        let value: unknown = "x";
        for (let level = 0; level < 5000; level++) value = [value];
        return value;
      },
      "too-deep",
    ],
    [
      "one enormous string",
      () => ({ spec: { major: 1, minor: 0 }, title: "x".repeat(5_000_000), data: {}, root: {} }),
      "too-large",
    ],
    ["a non-finite number", () => ({ spec: { major: 1, minor: NaN }, title: "x", data: {}, root: {} }), "not-json"],
    ["a class instance", () => new Date(), "not-json"],
    ["undefined", () => undefined, "not-json"],
    ["a string", () => "{}", "invalid"],
    [
      "a throwing proxy",
      () =>
        new Proxy(
          {},
          {
            ownKeys: () => {
              throw new Error("trap");
            },
          },
        ),
      "not-json",
    ],
  ])("answers %s with one fatal issue", (_, make, code) => {
    const result = validateUiSpec(make());
    expect(result.ok).toBe(false);
    expect(codes(result)).toEqual([code]);
  });
});

describe("text rules", () => {
  it("names what is wrong with a string", () => {
    expect(uiTextProblem("Active work")).toBeUndefined();
    expect(uiTextProblem("Aktive Läufe, 進行中, نشط")).toBeUndefined();
    expect(uiTextProblem("two\nlines")).toBe("forbidden-character");
    expect(uiTextProblem("two\nlines", { multiline: true })).toBeUndefined();
    expect(uiTextProblem("tab\there", { multiline: true })).toBe("forbidden-character");
    expect(uiTextProblem("cr\r\nlf", { multiline: true })).toBe("forbidden-character");
    for (const hidden of [
      "\u200b",
      "\u200d",
      "\u2060",
      "\ufeff",
      "\u00ad",
      "\u202e",
      "\u2066",
      "\u200f",
      "\u2028",
      "\ufe0f",
      "\u{e0001}",
      "\u3164",
      "\ue000",
      "\ud83d",
    ])
      expect(uiTextProblem(`a${hidden}b`), JSON.stringify(hidden)).toBe("forbidden-character");
    expect(uiTextProblem("e\u0301")).toBe("not-nfc");
    expect(uiTextProblem(" padded")).toBe("untrimmed");
    expect(uiTextProblem(Array.from({ length: 9 }, () => "l").join("\n"), { multiline: true })).toBe("too-many-lines");
  });

  it("makes outside text inert: one line, visible characters, cut on a code point", () => {
    expect(uiInertText("Approve \u202egnp.exe\u2069 now")).toBe("Approve gnp.exe now");
    expect(uiInertText("line one\r\n\tline two")).toBe("line one line two");
    expect(uiInertText("e\u0301")).toBe("\u00e9");
    expect(uiInertText("x".repeat(300))).toBe(`${"x".repeat(199)}…`);
    const cut = uiInertText(`${"x".repeat(198)}😀😀`, 200);
    expect(cut.length).toBeLessThanOrEqual(200);
    expect(uiTextProblem(cut.replace("…", ""))).toBeUndefined();
    expect(uiInertText("")).toBe("");
  });
});

describe("canned binding answers", () => {
  it.each(manifest.data)("$file parses as a ui.data.query result for $spec", ({ file, spec: specFile, conforms }) => {
    const spec = expectValid(validateUiSpec(read(specFile)));
    const result = UiDataQueryResultSchema.parse(read(file));
    expect(Object.keys(result.bindings).sort()).toEqual(Object.keys(spec.data).sort());
    expect(utf8Bytes(JSON.stringify(result))).toBeLessThan(256 * 1024);
    if (!conforms) return;
    for (const [id, answer] of Object.entries(result.bindings)) {
      const source = uiDataSource(spec.data[id]!.source)!;
      if (answer.state !== "ok") throw new Error(`${id} is not ok`);
      expect(answer.refreshOn).toEqual([...source.refreshOn]);
      for (const shape of ["rows", "record", "groups"] as const) {
        const definition = source.shapes[shape];
        const data = answer[shape];
        expect(data !== undefined, `${id} ${shape}`).toBe(definition !== undefined);
        if (!definition || !data) continue;
        // An answer describes exactly the source's allowlist, with the catalog's types.
        expect(data.fields).toEqual(
          Object.fromEntries(
            Object.entries(definition.fields).map(([name, field]) => [
              name,
              { type: field.type, ...(field.idKind ? { idKind: field.idKind } : {}) },
            ]),
          ),
        );
        const rows = "values" in data ? [data.values] : data.items;
        for (const row of rows)
          for (const [name, value] of Object.entries(row)) {
            expect(Object.keys(definition.fields), `${id}.${name}`).toContain(name);
            if (value !== null) expect(readUiCell(data.fields[name], value), `${id}.${name}`).toBeDefined();
          }
      }
    }
  });

  it("reads a value only as the type its field declares", () => {
    const states = UiDataQueryResultSchema.parse(read("data/active-work-states.json"));
    expect(
      Object.values(states.bindings)
        .map((answer) => answer.state)
        .sort(),
    ).toEqual(["forbidden", "forbidden", "not-found", "ok", "ok", "ok", "unavailable"].sort());
    const active = states.bindings.active!;
    if (active.state !== "ok" || !active.rows) throw new Error("active is not rows");
    const [good, bad] = active.rows.items;
    const fields = active.rows.fields;
    expect(readUiCell(fields.run, good!.run)).toEqual({
      type: "id",
      idKind: "run",
      id: "run_01JF2Q8ZK4M7N9P3R5T7V9X001",
      name: "Checkout flow",
    });
    expect(readUiCell(fields.status, good!.status)).toEqual({ type: "status", value: "running" });
    expect(readUiCell(fields.durationMs, good!.durationMs)).toEqual({ type: "duration", ms: 3118000 });
    // A type this reader does not know, and values that do not fit their type, draw nothing.
    expect(readUiCell(fields.cost, good!.cost)).toBeUndefined();
    expect(readUiCell(fields.status, bad!.status)).toBeUndefined();
    expect(readUiCell(fields.workflowId, bad!.workflowId)).toBeUndefined();
    expect(readUiCell(fields.startedAt, bad!.startedAt)).toBeUndefined();
    expect(readUiCell(fields.durationMs, bad!.durationMs)).toBeUndefined();
    expect(readUiCell(fields.run, { id: "x", name: "n" })).toBeDefined();
    expect(readUiCell({ type: "id", idKind: "secret" }, { id: "x" })).toBeUndefined();
    expect(readUiCell({ type: "id", idKind: "run" }, "run_1")).toBeUndefined();
    expect(readUiCell(undefined, "x")).toBeUndefined();
    expect(readUiCell({ type: "count" }, null)).toBeUndefined();
    expect(readUiCell({ type: "count" }, 1.5)).toBeUndefined();
    expect(UI_COUNT_FIELD).toBe("$count");
  });
});

describe("the contract's own modules", () => {
  it("import nothing from Node, so the renderer bundles them", () => {
    const src = fileURLToPath(new URL("../src/", import.meta.url));
    const files = readdirSync(src).filter((name) => name.startsWith("agent-ui"));
    expect(files.sort()).toEqual(
      [
        "agent-ui-catalog.ts",
        "agent-ui-data.ts",
        "agent-ui-example.ts",
        "agent-ui-limits.ts",
        "agent-ui-spec.ts",
        "agent-ui.ts",
      ].sort(),
    );
    for (const file of files) {
      const text = readFileSync(join(src, file), "utf8");
      const imports = [...text.matchAll(/from\s+"([^"]+)"/g)].map((match) => match[1]!);
      for (const from of imports)
        expect(
          from === "zod" || from === "@orrery/core/schemas" || from.startsWith("./"),
          `${file} imports ${from}`,
        ).toBe(true);
      expect(text, relative(src, file)).not.toMatch(/\b(?:process|Buffer|require)\b[.(]/);
    }
  });
});
