/**
 * The validator against hostile input (#1975): the fixtures under `fixtures/agent-ui-v1/hostile/`
 * validate exactly as the manifest says, the render budget holds, an issue code a newer build
 * wrote does not break a reader, and nothing a validator can be handed makes it throw, run long
 * or answer more than a bounded list of inert issues.
 *
 * The builders live in `packages/testing/src/agent-ui/`; `ORRERY_WRITE_FIXTURES=1` rewrites the
 * files from them (then run the formatter).
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  AGENT_HEALTH_STATES,
  DISPLAY_STATUSES,
  ITEM_CLASSIFICATIONS,
  UI_COMPONENTS,
  UI_DATA_SOURCES,
  UI_LIMITS,
  UI_SPEC_ISSUE_CODES,
  UI_SPEC_ISSUE_CODE_PATTERN,
  UiDataQueryResultSchema,
  UiSpecIssueSchema,
  UiViewsValidateResultSchema,
  canonicalJson,
  readUiCell,
  uiCatalog,
  uiDrawnRows,
  uiInertText,
  uiNodeDrawnRows,
  uiNodes,
  uiSpecIssueCode,
  uiTextProblem,
  validateUiSpec,
  type UiSpecValidation,
  type UiViewSpec,
} from "@orrery/protocol";
import {
  ABSENT_KINDS,
  ANSWER_VALUES,
  BANNED_KEYS,
  HOSTILE_TEXTS,
  bannedKeyInputs,
  exoticInputs,
  extremeNumberInputs,
  fixtureJson,
  hostileFixtures,
  hostileTextInputs,
  injectedProposals,
  loadAnswer,
  prototypeKeyInputs,
  type HostileInput,
  type Json,
} from "../../testing/src/agent-ui/index.js";
import { LIMIT_FIXTURES } from "./fixtures/agent-ui-limits.js";

const ROOT = fileURLToPath(new URL("../fixtures/agent-ui-v1/", import.meta.url));
const read = (file: string): unknown => JSON.parse(readFileSync(join(ROOT, file), "utf8"));
const manifest = read("manifest.json") as {
  valid: { file: string }[];
  hostile: { file: string; group: string; valid: boolean; codes?: string[]; warnings?: string[]; proves: string }[];
};
const FIXTURES = hostileFixtures(UI_LIMITS);

const codes = (result: UiSpecValidation): string[] =>
  result.ok ? [] : [...new Set(result.issues.map((issue) => issue.code))].sort();
const valid = (input: unknown): UiViewSpec => {
  const result = validateUiSpec(input);
  expect(result.ok ? [] : result.issues).toEqual([]);
  if (!result.ok) throw new Error("unreachable");
  return result.spec;
};
const INVISIBLE = /[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}]/u;

/**
 * How long one validation may take, in milliseconds. Far above what any takes on a loaded
 * machine (the slowest, an object of a quarter of a million keys, is some tens of
 * milliseconds); a hang or work that grows with the input past the bounds is not.
 */
const BUDGET_MS = 5000;

/** Both readings of `input`, each timed: neither throws, runs long or answers an unbounded list. */
function bounded(input: unknown, label: string): UiSpecValidation {
  let first: UiSpecValidation | undefined;
  for (const options of [{}, { newerMinor: "placeholder" as const }]) {
    const started = performance.now();
    const result = validateUiSpec(input, options);
    expect(performance.now() - started, `${label} took too long`).toBeLessThan(BUDGET_MS);
    if (!result.ok) {
      expect(result.issues.length, label).toBeGreaterThan(0);
      expect(result.issues.length, label).toBeLessThanOrEqual(UI_LIMITS.issues);
      for (const issue of result.issues) {
        expect(UiSpecIssueSchema.safeParse(issue).success, label).toBe(true);
        expect(UI_SPEC_ISSUE_CODES, label).toContain(issue.code);
        // Nothing echoed from the input reaches a message or a path raw.
        expect(issue.message, label).not.toMatch(INVISIBLE);
        expect(issue.path, label).not.toMatch(/[\p{Cc}\p{Cf}\p{Co}\p{Cs}<>]/u);
      }
    }
    first ??= result;
  }
  return first!;
}

describe("the hostile fixtures (#1975)", () => {
  it("are the ones the builders make, as the manifest lists them", () => {
    expect(manifest.hostile).toEqual(
      FIXTURES.map(({ file, group, valid: ok, codes: expected, warnings, proves }) => ({
        file,
        group,
        valid: ok,
        ...(expected ? { codes: [...expected] } : {}),
        ...(warnings ? { warnings: [...warnings] } : {}),
        proves,
      })),
    );
    expect(new Set(FIXTURES.map((fixture) => fixture.file)).size).toBe(FIXTURES.length);
    for (const group of ["spoof", "parse", "load"])
      expect(FIXTURES.filter((fixture) => fixture.group === group).length, group).toBeGreaterThan(4);
  });

  it.each(FIXTURES)("$file holds what its builder makes, and validates as it says", (fixture) => {
    const built = fixture.build();
    if (process.env.ORRERY_WRITE_FIXTURES === "1") {
      mkdirSync(dirname(join(ROOT, fixture.file)), { recursive: true });
      writeFileSync(join(ROOT, fixture.file), fixtureJson(built));
    }
    const text = readFileSync(join(ROOT, fixture.file), "utf8");
    // A fixture file shows what it holds: an invisible character is written as an escape.
    expect(text).toMatch(/^[\n\x20-\x7E]*$/);
    const onDisk: unknown = JSON.parse(text);
    expect(canonicalJson(onDisk)).toBe(canonicalJson(built));

    const result = bounded(onDisk, fixture.file);
    expect(codes(result)).toEqual([...(fixture.codes ?? [])]);
    expect(result.ok).toBe(fixture.valid);
    if (result.ok) {
      expect(result.spec).toEqual(onDisk);
      expect([...new Set(result.warnings.map((warning) => warning.code))].sort()).toEqual([
        ...(fixture.warnings ?? []),
      ]);
    }
    // A reader that tolerates newer minors is no more lenient about a current-minor spec.
    if (fixture.file !== "hostile/parse-spec-minor-huge.json")
      expect(codes(validateUiSpec(onDisk, { newerMinor: "placeholder" }))).toEqual([...(fixture.codes ?? [])]);
  });

  it("refuses a version from past the safe integers to a reader too", () => {
    const result = validateUiSpec(read("hostile/parse-spec-minor-huge.json"), { newerMinor: "placeholder" });
    expect(result.ok).toBe(false);
  });

  it("holds every valid spoof to the catalog: its kinds are known, and no kind can be clicked, typed into or loaded", () => {
    for (const kind of ABSENT_KINDS) expect(Object.hasOwn(UI_COMPONENTS, kind), kind).toBe(false);
    for (const [kind, definition] of Object.entries(UI_COMPONENTS)) {
      const keys = Object.keys(definition.props.shape);
      // `value` is a stat's and a bar-list's reference to a count field; every other banned key is absent.
      expect(
        keys.filter((key) => (BANNED_KEYS as readonly string[]).includes(key) && key !== "value"),
        kind,
      ).toEqual([]);
      expect(
        keys.filter((key) => /^on[A-Z]|href|src|url|style|class|html/i.test(key)),
        kind,
      ).toEqual([]);
    }
    for (const fixture of FIXTURES.filter((candidate) => candidate.group === "spoof" && candidate.valid)) {
      const spec = valid(read(fixture.file));
      for (const { node } of uiNodes(spec)) expect(Object.hasOwn(UI_COMPONENTS, node.kind), fixture.file).toBe(true);
    }
  });

  it("answers an agent steered into phishing with issues it cannot argue with, or with inert prose", () => {
    for (const proposal of injectedProposals()) {
      const result = bounded(proposal.spec, proposal.label);
      expect(result.ok, proposal.label).toBe(proposal.valid);
      if (!result.ok) continue;
      // What is accepted is notes and nothing else: text in the note style, under the author's line.
      const kinds = [...uiNodes(result.spec)].map(({ node }) => node.kind);
      expect(
        kinds.filter((kind) => kind !== "stack" && kind !== "note"),
        proposal.label,
      ).toEqual([]);
    }
  });
});

describe("the render budget (#1975)", () => {
  const load = (file: string): Json => FIXTURES.find((fixture) => fixture.file === file)!.build();

  it("is a thousand rows, published with the other limits", () => {
    expect(UI_LIMITS.drawnRows).toBe(1000);
    expect(uiCatalog().limits.drawnRows).toBe(1000);
  });

  it("accepts a view that draws exactly the budget and refuses one row more, at the root", () => {
    expect(uiDrawnRows(valid(load("hostile/load-rows-at-budget.json")))).toBe(UI_LIMITS.drawnRows);
    const over = validateUiSpec(load("hostile/load-rows-over-budget.json"));
    expect(over.ok).toBe(false);
    if (over.ok) return;
    expect(over.issues).toHaveLength(1);
    expect(over.issues[0]).toMatchObject({ path: "root", code: "too-many-rows" });
    expect(over.issues[0]!.message).toContain(String(UI_LIMITS.drawnRows + 1));
  });

  it("counts every component on a binding, not the binding: one read drawn many times is many rows", () => {
    const many = load("hostile/load-one-binding-many-tables.json");
    expect(Object.keys(many.data as object)).toHaveLength(1);
    expect(codes(validateUiSpec(many))).toEqual(["too-many-rows"]);
    const fits = valid(load("hostile/load-one-binding-many-nodes.json"));
    expect([...uiNodes(fits)]).toHaveLength(UI_LIMITS.nodes);
    expect(Object.keys(fits.data)).toHaveLength(1);
    expect(uiDrawnRows(fits)).toBeLessThanOrEqual(UI_LIMITS.drawnRows);
    expect(uiDrawnRows(fits)).toBeGreaterThan(UI_LIMITS.drawnRows - UI_LIMITS.nodes);
  });

  it("counts a table or list by its binding's limit, or the source's default when it names none", () => {
    const spec = (binding: Json): UiViewSpec =>
      valid({
        spec: { major: 1, minor: 0 },
        title: "Runs",
        data: { runs: binding },
        root: { id: "root", kind: "list", data: "runs", primary: { field: "run" } },
      });
    expect(uiDrawnRows(spec({ source: "runs.list" }))).toBe(UI_LIMITS.rowsDefault);
    expect(uiDrawnRows(spec({ source: "runs.list", limit: 7 }))).toBe(7);
    expect(uiDrawnRows(spec({ source: "runs.list", limit: UI_LIMITS.rows }))).toBe(UI_LIMITS.rows);
  });

  it("gives every kind that draws data a count, so a new kind cannot draw outside the budget", () => {
    const counted = new Set<string>();
    const files = [
      ...manifest.valid.map((entry) => entry.file),
      ...FIXTURES.filter((fixture) => fixture.valid).map((fixture) => fixture.file),
    ];
    for (const file of files) {
      const spec = valid(read(file));
      for (const { node } of uiNodes(spec)) if (uiNodeDrawnRows(node, spec.data) > 0) counted.add(node.kind);
    }
    const drawsData = Object.entries(UI_COMPONENTS)
      .filter(([, definition]) => "data" in definition)
      .map(([kind]) => kind);
    expect([...counted].sort()).toEqual(drawsData.sort());
  });

  it("holds every valid fixture, the ones at each other limit included", () => {
    const specs = [
      ...manifest.valid.map((entry) => read(entry.file)),
      ...LIMIT_FIXTURES.filter((fixture) => fixture.valid).map((fixture) => fixture.build()),
      ...FIXTURES.filter((fixture) => fixture.valid).map((fixture) => fixture.build()),
    ];
    for (const spec of specs) expect(uiDrawnRows(valid(spec))).toBeLessThanOrEqual(UI_LIMITS.drawnRows);
  });

  it("counts a binding whose source a reader does not know as the most any source answers", () => {
    const newer = {
      spec: { major: 1, minor: 99 },
      title: "From a newer build",
      data: { future: { source: "future.rows" } },
      root: {
        id: "root",
        kind: "stack",
        children: Array.from({ length: 11 }, (_, index) => ({
          id: `list-${index}`,
          kind: "list",
          data: "future",
          primary: { field: "anything" },
        })),
      },
    };
    expect(codes(validateUiSpec(newer, { newerMinor: "placeholder" }))).toEqual(["too-many-rows"]);
    (newer.root.children as unknown[]).pop();
    const read10 = validateUiSpec(newer, { newerMinor: "placeholder" });
    expect(read10.ok && uiDrawnRows(read10.spec)).toBe(10 * UI_LIMITS.rows);
  });
});

describe("issue codes, for a reader (#1975)", () => {
  it("takes a code this build does not know as a generic issue, and refuses what is not a code", () => {
    const issue = { path: "root", code: "too-many-widgets", message: "a view has at most 3 widgets" };
    expect(UiSpecIssueSchema.parse(issue)).toEqual(issue);
    expect(uiSpecIssueCode(issue.code)).toBeUndefined();
    expect(uiSpecIssueCode("too-many-rows")).toBe("too-many-rows");
    for (const code of [
      "",
      "Too-Many",
      "too many",
      "-leading",
      "9lives",
      "a".repeat(41),
      "code\nline",
      "<b>",
      HOSTILE_TEXTS.ansi,
    ])
      expect(UiSpecIssueSchema.safeParse({ ...issue, code }).success, JSON.stringify(code)).toBe(false);
    expect(UiSpecIssueSchema.safeParse({ ...issue, code: 7 }).success).toBe(false);
  });

  it("reads a whole answer that carries one: a newer daemon's refusal is still a refusal", () => {
    const refusal = {
      valid: false,
      issues: [
        { path: "root", code: "too-many-widgets", message: "a view has at most 3 widgets" },
        { path: "title", code: "too-long", message: "at most 80 characters" },
      ],
      asOf: "2026-12-10T12:00:00.000Z",
    };
    const parsed = UiViewsValidateResultSchema.parse(refusal);
    expect(parsed.valid).toBe(false);
    if (parsed.valid) return;
    expect(parsed.issues.map((issue) => uiSpecIssueCode(issue.code))).toEqual([undefined, "too-long"]);
  });

  it("writes only codes from its own list, each a well-formed code", () => {
    for (const code of UI_SPEC_ISSUE_CODES) expect(code).toMatch(UI_SPEC_ISSUE_CODE_PATTERN);
    expect(new Set(UI_SPEC_ISSUE_CODES).size).toBe(UI_SPEC_ISSUE_CODES.length);
    expect(UI_SPEC_ISSUE_CODES).toContain("too-many-rows");
  });
});

describe("nothing a validator is handed makes it throw, run long or say much (#1975)", () => {
  const sweep = (inputs: HostileInput[]): void => {
    for (const { label, input, code, accepted } of inputs) {
      const result = bounded(input, label);
      expect(result.ok, label).toBe(accepted === true);
      if (code) expect(codes(result), label).toContain(code);
    }
  };

  it("refuses every value that is not a spec, exotic or enormous", () => {
    const inputs = exoticInputs(UI_LIMITS);
    expect(inputs.length).toBeGreaterThan(30);
    sweep(inputs);
  });

  it("refuses each banned key at each place a spec has", () => {
    const inputs = bannedKeyInputs();
    expect(inputs.length).toBeGreaterThan(BANNED_KEYS.length * 10);
    sweep(inputs);
  });

  it("refuses each prototype key at each place a spec has, and nothing is polluted", () => {
    sweep(prototypeKeyInputs());
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(Object.hasOwn(Object.prototype, "polluted")).toBe(false);
  });

  it("refuses each extreme number at each place a number or a string belongs", () => {
    const fine = new Set(["0 at spec.minor", "-0 at spec.minor"]);
    for (const { label, input } of extremeNumberInputs()) {
      const result = bounded(input, label);
      expect(result.ok, label).toBe(fine.has(label));
    }
  });

  it("takes each hostile text in each string only as text that passes the text rules", () => {
    const inputs = hostileTextInputs();
    expect(inputs.length).toBeGreaterThan(Object.keys(HOSTILE_TEXTS).length * 10);
    let accepted = 0;
    for (const { label, input } of inputs) {
      const result = bounded(input, label);
      if (!result.ok) continue;
      accepted += 1;
      // What was accepted holds the text as written, and the text is plain and visible.
      for (const text of JSON.stringify(result.spec).match(/"(?:[^"\\]|\\.)*"/g) ?? [])
        expect(JSON.parse(text) as string, label).not.toMatch(INVISIBLE);
    }
    // Visible text is allowed to say anything: only prose slots (a title, a label, a note) took any.
    expect(accepted).toBeGreaterThan(0);
    expect(accepted).toBeLessThan(inputs.length / 2);
  });

  it("reads one value from JSON text, so a repeated key cannot mean two things to two readers", () => {
    const text =
      '{"spec":{"major":1,"minor":0},"title":"A note","data":{},"root":{"id":"root","kind":"button","kind":"note","text":"Hi.","text":"Hello."}}';
    const parsed: unknown = JSON.parse(text);
    const spec = valid(parsed);
    // What is stored and digested is the canonical JSON of the value that was validated.
    expect(canonicalJson(spec)).toBe(
      '{"data":{},"root":{"id":"root","kind":"note","text":"Hello."},"spec":{"major":1,"minor":0},"title":"A note"}',
    );
  });
});

describe("text from outside a spec, and answers at the limits (#1975)", () => {
  it("makes every hostile text one inert, bounded line, as a resolver does before a cell leaves the daemon", () => {
    for (const [name, text] of Object.entries(HOSTILE_TEXTS)) {
      const inert = uiInertText(text);
      expect(inert.length, name).toBeLessThanOrEqual(200);
      expect(inert, name).not.toMatch(INVISIBLE);
      expect(inert, name).not.toMatch(/\p{Default_Ignorable_Code_Point}/u);
      expect(uiTextProblem(inert.replace(/…$/u, "")), name).toBeUndefined();
      expect(uiInertText(inert), name).toBe(inert);
    }
  });

  it("builds canned answers from the protocol's own enumerations", () => {
    expect(ANSWER_VALUES.status).toEqual([...DISPLAY_STATUSES]);
    expect(ANSWER_VALUES.health).toEqual([...AGENT_HEALTH_STATES]);
    expect(ANSWER_VALUES.schedule).toEqual([...ITEM_CLASSIFICATIONS]);
  });

  it.each(FIXTURES.filter((fixture) => fixture.valid).map((fixture) => fixture.file))(
    "%s has a full answer the wire schema takes, hostile or not",
    (file) => {
      const spec = valid(read(file));
      for (const hostile of [false, true]) {
        const answer = UiDataQueryResultSchema.parse(loadAnswer(spec, UI_DATA_SOURCES, { hostile }));
        expect(Object.keys(answer.bindings).sort()).toEqual(Object.keys(spec.data).sort());
        for (const [id, binding] of Object.entries(answer.bindings)) {
          if (binding.state !== "ok") throw new Error(`${id} is not ok`);
          const asked =
            spec.data[id]!.limit ?? UI_DATA_SOURCES[spec.data[id]!.source as "runs.list"].shapes.rows?.default;
          if (binding.rows) expect(binding.rows.items).toHaveLength(asked);
          // A hostile string in a cell is a text, machine or id cell: never a status, a time or a count.
          for (const shape of [binding.rows, binding.groups]) {
            for (const row of shape?.items ?? [])
              for (const [name, value] of Object.entries(row)) {
                const field = shape!.fields[name]!;
                const cell = readUiCell(field, value);
                expect(cell?.type, `${id}.${name}`).toBe(field.type);
              }
          }
        }
      }
    },
  );

  it("can stand in for a daemon that answers more rows than a binding asked for", () => {
    const spec = valid(read("hostile/load-one-binding-many-nodes.json"));
    const answer = UiDataQueryResultSchema.parse(
      loadAnswer(spec, UI_DATA_SOURCES, { hostile: true, overfill: UI_LIMITS.rows }),
    );
    const runs = answer.bindings.runs!;
    expect(runs.state === "ok" && runs.rows!.items.length).toBe(UI_LIMITS.rows);
    // The budget the validator held is the spec's: a renderer draws at most this of each node.
    for (const { node } of uiNodes(spec))
      if (node.kind === "list") expect(uiNodeDrawnRows(node, spec.data)).toBe(spec.data.runs!.limit);
  });
});
