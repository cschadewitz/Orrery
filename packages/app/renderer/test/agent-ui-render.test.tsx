// @vitest-environment happy-dom
/**
 * The spec renderer (#1970), held to the protocol's own fixtures
 * (`packages/protocol/fixtures/agent-ui-v1/`), which are the contract any renderer of a view
 * spec is tested against.
 *
 * What this holds, in the order of the issue's acceptance criteria:
 *
 * - every valid fixture draws, in both themes and both densities, with nothing logged;
 * - every invalid one draws one fixed state and nothing of its own: not a title, not a node;
 * - a spec from a newer minor draws what this app knows and a placeholder for what it does
 *   not, and reads none of the unknown block's props or children;
 * - the budget gate never throws, never recurses and is never stricter than the validator,
 *   and the walk holds the budget by its own count as well;
 * - a block that throws costs that block, and tries again on the next answer;
 * - each state a binding can be in is said, and last-known rows are never swapped for an
 *   empty state;
 * - a value is drawn by its field's type, a value that is not what its field says is "no
 *   value", an id opens only through the route table, and no string from a spec or from data
 *   is markup, a link, a style or a class;
 * - reading order is the spec's order, the output is labelled structure, and a refresh moves
 *   no focus and announces nothing.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { renderToStaticMarkup } from "react-dom/server";
import type { JSX, ReactNode } from "react";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { THEMES } from "@orrery/design";
import {
  UI_LIMITS,
  uiDrawnRows,
  uiNodeDrawnRows,
  uiNodes,
  validateUiSpec,
  type UiBindingResult,
  type UiNode,
  type UiResultField,
  type UiViewSpec,
} from "@orrery/protocol";
import { VIEW_BUDGET, measureSpec } from "../src/agent-ui/budget.js";
import { countOf, isNumeric, toCell, wordsOf, type CellContext } from "../src/agent-ui/cells.js";
import { objectUrl } from "../src/agent-ui/links.js";
import type { NodeInfo } from "../src/agent-ui/outline.js";
import { RenderView, ViewTree } from "../src/agent-ui/render-view.js";
import { StateView } from "../src/ui/index.js";
import { readSpec } from "../src/agent-ui/spec.js";
import { oldestRead, readAnswer, type BindingState, type ViewData } from "../src/agent-ui/view-data.js";
import { sampleAnswer, sampleAnswers } from "../src/preview/view-sample-data.js";
import { agentUrl, gateUrl, itemUrl, runUrl, workflowUrl } from "../src/route-table.js";
import { expectedToken, installDesignSystem, installSurfaceStyles, resolved, setTheme } from "./themes.js";

// `node:path`, not `new URL(relative, import.meta.url)`: the happy-dom trap `type-notes.ts` documents.
const fixtures = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "protocol", "fixtures", "agent-ui-v1");

interface Manifest {
  valid: { file: string }[];
  invalid: { file: string; codes: string[] }[];
  limits: { file: string; valid: boolean; codes?: string[] }[];
  newer: { file: string; placeholders?: { id: string; of: string }[]; placeholderCodes?: string[] }[];
  data: { file: string; spec: string; conforms: boolean }[];
}

const load = (file: string): unknown => JSON.parse(readFileSync(join(fixtures, file), "utf8")) as unknown;
const manifest = load("manifest.json") as Manifest;

/** The specs a renderer must draw: the valid fixtures and the ones exactly at a limit. */
const DRAWN = [
  ...manifest.valid.map((one) => one.file),
  ...manifest.limits.filter((one) => one.valid).map((one) => one.file),
];
/** The specs a renderer must refuse: the invalid fixtures and the ones just over a limit. */
const REFUSED = [
  ...manifest.invalid.map((one) => one.file),
  ...manifest.limits.filter((one) => !one.valid).map((one) => one.file),
];

/** A canned `ui.data.query` answer's bindings, read as the app reads the bridge's. */
function answered(bindings: Readonly<Record<string, unknown>>): Record<string, BindingState> {
  return Object.fromEntries(Object.entries(bindings).map(([id, wire]) => [id, readAnswer(wire).state]));
}

const bindingsOf = (file: string): Record<string, unknown> =>
  (load(file) as { bindings: Record<string, unknown> }).bindings;

/** A spec that is known to read, as the typed spec. */
function read(spec: unknown): UiViewSpec {
  const reading = readSpec(spec);
  if (!reading.ok) throw new Error(`the spec does not read: ${reading.reason}`);
  return reading.spec;
}

/** Sample data for every binding of a spec: its sources' declared fields, `count` rows each. */
const sampled = (spec: unknown, count = 5): ViewData => answered(sampleAnswers(read(spec).data, count));

const ACTIVE = load("valid/active-work.json");
const LIVE = answered(bindingsOf("data/active-work.json"));
const AUTHOR = "the coordinator";

const view = (spec: unknown, data: ViewData, props: { onOpen?: (url: string) => void } = {}): JSX.Element => (
  <RenderView spec={spec} data={data} author={AUTHOR} timeShow="absolute" {...props} />
);

const node = (container: ParentNode, id: string): HTMLElement => {
  const found = container.querySelector<HTMLElement>(`[data-view-node="${id}"]`);
  if (found === null) throw new Error(`no node ${id}`);
  return found;
};

/** What a state view says: its title and its body, without its glyph. */
const words = (state: Element | null | undefined): string | undefined =>
  state === null || state === undefined
    ? undefined
    : [...state.querySelectorAll(".orrery-state__title, .orrery-state__body")].map((part) => part.textContent).join("");

/** Everything that would make a string from a spec or from data more than text. */
const ACTIVE_CONTENT =
  "a, img, picture, video, audio, source, iframe, frame, object, embed, script, link, style, form, input, svg, [href], [src], [srcset], [action], [onclick], [onerror], [onload]";

/**
 * The same, for a view that may hold an embedded graph (#1976). A graph's drawing is the one
 * place a view holds SVG, and it is the app's own: inside the graph's figure, hidden from the
 * accessibility tree, and with nothing in it that carries text, a link or an image.
 */
function expectInert(container: ParentNode): void {
  expect(container.querySelector(ACTIVE_CONTENT.replace(" svg,", ""))).toBeNull();
  for (const drawing of container.querySelectorAll("svg")) {
    expect(drawing.closest(".orrery-viewgraph")).not.toBeNull();
    expect(drawing.getAttribute("aria-hidden")).toBe("true");
    expect(drawing.querySelector("text, a, image, use, foreignObject, script, style")).toBeNull();
  }
}

let errors: ReturnType<typeof vi.spyOn>;

beforeEach(() => {
  errors = vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  errors.mockRestore();
  setTheme(undefined);
});

describe("reading a spec", () => {
  it.each(DRAWN)("%s reads, and the budget gate lets it through", (file) => {
    const spec = load(file);
    expect(measureSpec(spec).ok).toBe(true);
    expect(readSpec(spec).ok).toBe(true);
  });

  it.each(REFUSED)("%s is refused", (file) => {
    expect(readSpec(load(file)).ok).toBe(false);
  });

  it("says why in one of three ways, and carries nothing of the spec", () => {
    expect(readSpec(load("invalid/spec-major-2.json"))).toEqual({ ok: false, reason: "unsupported-version" });
    expect(readSpec(load("invalid/unknown-kind-button.json"))).toEqual({ ok: false, reason: "invalid" });
    expect(readSpec(load("invalid/not-an-object.json"))).toEqual({ ok: false, reason: "invalid" });
    expect(readSpec(load("limits/nodes-over.json"))).toEqual({
      ok: false,
      reason: "over-budget",
      code: "too-many-nodes",
    });
    expect(readSpec(load("limits/depth-over.json"))).toEqual({ ok: false, reason: "over-budget", code: "too-deep" });
    expect(readSpec(load("limits/bytes-over.json"))).toEqual({ ok: false, reason: "over-budget", code: "too-large" });
    expect(readSpec(load("limits/bindings-over.json"))).toEqual({
      ok: false,
      reason: "over-budget",
      code: "too-many-bindings",
    });
    expect(readSpec(load("invalid/too-many-columns.json"))).toEqual({
      ok: false,
      reason: "over-budget",
      code: "too-many-columns",
    });
    expect(readSpec(load("invalid/note-too-long.json"))).toEqual({
      ok: false,
      reason: "over-budget",
      code: "text-too-long",
    });
  });

  it("does not take a broken version for a newer format", () => {
    const spec = load("valid/minimal.json") as Record<string, unknown>;
    for (const major of [-1, 1.5, "2", null, Number.MAX_SAFE_INTEGER + 2]) {
      expect(readSpec({ ...spec, spec: { major, minor: 0 } })).toEqual({ ok: false, reason: "invalid" });
    }
    expect(readSpec({ ...spec, spec: 2 })).toEqual({ ok: false, reason: "invalid" });
    expect(readSpec({ ...spec, spec: { major: 0, minor: 0 } })).toEqual({ ok: false, reason: "unsupported-version" });
  });

  it("reports the validator's own size codes when the gate passed a spec the validator did not", () => {
    /* Depth by the validator's count and not the gate's: a section whose `children` is not an array of nodes. */
    const deep = (levels: number): unknown =>
      levels === 0
        ? { id: "leaf", kind: "note", text: "Deep." }
        : { id: `s${levels}`, kind: "stack", children: [deep(levels - 1)] };
    const reading = readSpec({ spec: { major: 1, minor: 0 }, title: "Deep", data: {}, root: deep(UI_LIMITS.depth) });
    expect(reading).toEqual({ ok: false, reason: "over-budget", code: "too-deep" });
  });
});

describe("the budget gate", () => {
  it("is the protocol's limits and no others", () => {
    expect(VIEW_BUDGET).toMatchObject({
      bytes: UI_LIMITS.specBytes,
      nodes: UI_LIMITS.nodes,
      depth: UI_LIMITS.depth,
      bindings: UI_LIMITS.bindings,
      columns: UI_LIMITS.columns,
      rows: UI_LIMITS.rows,
    });
  });

  it("measures what it lets through", () => {
    const verdict = measureSpec(load("limits/depth-at-limit.json"));
    expect(verdict).toMatchObject({ ok: true, nodes: UI_LIMITS.depth, depth: UI_LIMITS.depth });
    const nodes = measureSpec(load("limits/nodes-at-limit.json"));
    expect(nodes).toMatchObject({ ok: true, nodes: UI_LIMITS.nodes, depth: 2 });
    /* The byte count is a lower bound of the spec's JSON, so a saved spec is never refused for size. */
    for (const file of DRAWN) {
      const spec = load(file);
      const measured = measureSpec(spec);
      if (!measured.ok) throw new Error(file);
      expect(measured.bytes).toBeLessThanOrEqual(new TextEncoder().encode(JSON.stringify(spec)).length);
    }
  });

  it("refuses what is not plain JSON, and a value that throws when it is looked at", () => {
    const refuse = (): never => {
      throw new Error("not for reading");
    };
    const trap = new Proxy({}, { get: refuse, ownKeys: refuse, getOwnPropertyDescriptor: refuse });
    const getter = Object.defineProperty({}, "root", { enumerable: true, get: refuse });
    class Spec {
      root = { id: "root", kind: "note", text: "x" };
    }
    for (const value of [
      undefined,
      null,
      0,
      "<script>alert(1)</script>",
      [],
      [{}],
      () => ({}),
      Symbol("spec"),
      10n,
      new Date(0),
      new Map(),
      new Spec(),
      trap,
      getter,
      { root: trap },
      { root: { id: "root", kind: "stack", children: [getter] } },
    ]) {
      expect(measureSpec(value)).toEqual({ ok: false, code: "not-a-spec", limit: 0 });
    }
    for (const inner of [
      () => 1,
      Symbol("x"),
      10n,
      new Date(0),
      new Spec(),
      Number.NaN,
      Number.POSITIVE_INFINITY,
      undefined,
    ]) {
      expect(measureSpec({ title: "x", root: { id: "root", kind: "note", text: inner } })).toMatchObject({
        ok: false,
        code: "not-a-spec",
      });
    }
    expect(readSpec(trap)).toEqual({ ok: false, reason: "invalid" });
  });

  it("does not recurse: ten thousand levels cost no call stack and little time", () => {
    let nested: unknown = "bottom";
    for (let level = 0; level < 10_000; level++) nested = level % 2 === 0 ? [nested] : { children: [nested] };
    const started = performance.now();
    expect(measureSpec({ root: nested })).toMatchObject({ ok: false, code: "too-deep" });
    const loop: Record<string, unknown> = { id: "root", kind: "stack" };
    loop["children"] = [loop];
    expect(measureSpec({ root: loop })).toMatchObject({ ok: false });
    const cycle: Record<string, unknown> = {};
    cycle["self"] = cycle;
    expect(measureSpec({ root: cycle })).toMatchObject({ ok: false, code: "too-deep" });
    expect(performance.now() - started).toBeLessThan(500);
  });

  it("stops at the first limit instead of measuring a hostile value to its end", () => {
    const started = performance.now();
    const many = Array.from({ length: 2_000_000 }, () => 0);
    expect(measureSpec({ root: { id: "root", kind: "stack", children: many } })).toMatchObject({
      ok: false,
      code: "too-many-nodes",
    });
    expect(measureSpec({ root: { id: "root", kind: "table", columns: many } })).toMatchObject({
      ok: false,
      code: "too-many-columns",
    });
    expect(measureSpec({ padding: many })).toMatchObject({ ok: false, code: "too-large" });
    expect(measureSpec({ title: "x".repeat(5_000_000) })).toMatchObject({ ok: false, code: "text-too-long" });
    expect(measureSpec({ data: Object.fromEntries(many.slice(0, 17).map((_, at) => [`b${at}`, {}])) })).toMatchObject({
      ok: false,
      code: "too-many-bindings",
    });
    const wide = Array.from({ length: 300 }, (_, at) => ({ id: `n${at}`, kind: "note", text: "x" }));
    expect(measureSpec({ root: { id: "root", kind: "stack", children: wide.slice(0, 200) } })).toMatchObject({
      ok: false,
      code: "too-many-nodes",
    });
    expect(performance.now() - started).toBeLessThan(2_000);
  });

  it("counts a string's bytes as UTF-8, never as more", () => {
    for (const text of ["plain", "é", "→", "😀", "\ud83d", "a\ud83dz"]) {
      const measured = measureSpec({ t: text });
      if (!measured.ok) throw new Error(text);
      expect(measured.bytes).toBeLessThanOrEqual(new TextEncoder().encode(JSON.stringify({ t: text })).length);
    }
    const emoji = measureSpec({ t: "😀" });
    expect(emoji).toMatchObject({ ok: true, bytes: 1 + 3 + 4 + 2 });
  });
});

describe("a valid spec", () => {
  const densities = ["comfortable", "compact"] as const;

  it.each(DRAWN)("%s draws in both themes and both densities, with nothing logged", (file) => {
    const spec = load(file);
    const expected = [...uiNodes(read(spec))].map((one) => one.node.id);
    installDesignSystem();
    installSurfaceStyles();
    for (const theme of THEMES) {
      for (const density of densities) {
        setTheme(theme);
        const container = document.createElement("div");
        container.className = "orrery";
        if (density === "compact") container.setAttribute("data-density", "compact");
        document.body.append(container);
        const drawn = render(view(spec, sampled(spec)), { container });
        /* Every node, once, in the spec's order: reading and tab order are the spec's. */
        const ids = [...container.querySelectorAll("[data-view-node]")].map((one) =>
          one.getAttribute("data-view-node"),
        );
        expect(ids).toEqual(expected);
        expect(container.querySelector("[data-placeholder]")).toBeNull();
        expect(container.querySelector(".orrery-state--error")).toBeNull();
        expectInert(container);
        drawn.unmount();
        container.remove();
      }
    }
    expect(errors).not.toHaveBeenCalled();
  });

  it("draws the active-work fixture from its canned answer", () => {
    const { container } = render(view(ACTIVE, LIVE));
    expect(node(container, "waiting-stat").textContent).toBe("Waiting on you2\u00a0inputs");
    expect(node(container, "slots-stat").textContent).toBe("Agent sessions in use3\u00a0of\u00a04\u00a0sessions");
    expect(within(node(container, "week-status")).getByRole("group").getAttribute("aria-label")).toBe(
      "Runs started in the last 7 days: 3 running, 2 waiting, 41 succeeded, 4 failed, 1 cancelled, 1 blocked",
    );
    const table = within(node(container, "active-table"));
    expect(table.getAllByRole("columnheader").map((head) => head.textContent)).toEqual([
      "Run",
      "Status",
      "Workflow",
      "Waiting on",
      "Started",
      "Elapsed",
    ]);
    expect(table.getAllByRole("row")).toHaveLength(1 + 6);
    expect(within(node(container, "workflow-bars")).getAllByRole("listitem")[0]!.textContent).toBe(
      "ai-sdlc3\u00a0runs",
    );
    expect(within(node(container, "agent-list")).getAllByRole("listitem")).toHaveLength(3);
    expect(within(node(container, "failed-note")).getByRole("note").textContent).toBe(
      "Note from the coordinatorRoot runs only. Open one to see the step that failed.",
    );
    expect(errors).not.toHaveBeenCalled();
  });

  it("is labelled structure: regions, headings, a captioned table, lists, and no live region", () => {
    const { container } = render(view(ACTIVE, LIVE));
    const section = within(node(container, "in-flight")).getByRole("region", { name: "In flight" });
    expect(within(section).getByRole("heading", { name: "In flight" })).toBeTruthy();
    const table = within(node(container, "failed-table")).getByRole("table");
    expect(table.querySelector("caption")?.textContent).toBe("Run, Workflow, Error, Finished");
    expect([...table.querySelectorAll("th")].every((head) => head.getAttribute("scope") === "col")).toBe(true);
    expect(node(container, "agent-list").querySelector("ul > li")).not.toBeNull();
    /* A status is a glyph and a word, never a colour alone. */
    for (const chip of container.querySelectorAll(".orrery-chip")) {
      expect(chip.querySelector(".orrery-chip__label")?.textContent).not.toBe("");
    }
    expect(container.querySelector("[aria-live], [role=alert], [role=log]")).toBeNull();
    expect(container.querySelector("[tabindex]:not([tabindex='0'])")).toBeNull();
  });

  it("draws a record as a description list, each value the value of its name", () => {
    const spec = load("valid/plan-board.json");
    const { container } = render(view(spec, sampled(spec)));
    const list = container.querySelector("dl");
    expect(list).not.toBeNull();
    const names = [...list!.querySelectorAll("dt")].map((name) => name.textContent);
    expect(names.length).toBeGreaterThan(0);
    expect(list!.querySelectorAll("dd")).toHaveLength(names.length);
    expect(names).toEqual(
      [...uiNodes(read(spec))].flatMap((one) =>
        one.node.kind === "key-value" ? one.node.pairs.map((pair) => pair.label) : [],
      ),
    );
  });

  it("is bound to the theme's tokens in both themes", () => {
    const spec = load("newer/next-minor-unknown-kind-and-source.json");
    installDesignSystem();
    installSurfaceStyles();
    for (const theme of THEMES) {
      setTheme(theme);
      const container = document.createElement("div");
      container.className = "orrery";
      document.body.append(container);
      const stale: ViewData = {
        runs: { ...(sampled(spec)["runs"] as Extract<BindingState, { state: "ok" }>), stale: true },
      };
      const drawn = render(view(spec, stale), { container });
      expect(resolved(container.querySelector(".orrery-agentui__placeholder")!, "color")).toBe(
        expectedToken(theme, "ink-secondary"),
      );
      expect(resolved(container.querySelector(".orrery-agentui__known-label")!, "color")).toBe(
        expectedToken(theme, "status-stale"),
      );
      drawn.unmount();
      container.remove();
    }
  });
});

describe("a spec that is refused", () => {
  /** The three things a refused view can be, whole: the app's own words and nothing else. */
  const FIXED = [
    ["This view cannot be shown", "Its description is not one Orrery can draw. Nothing from it is shown."],
    ["This view is too large to show", "It holds more than one view may. Nothing from it is shown."],
    [
      "This view needs a different version of Orrery",
      "It is written in a version of the view format this app does not read.",
    ],
  ].map(([title, body]) => renderToStaticMarkup(<StateView kind="error" title={title!} body={body!} />));

  it.each(REFUSED)("%s draws one fixed state and nothing of its own", (file) => {
    const { container } = render(view(load(file), LIVE));
    /* The whole of what is drawn is one of three fixed states: no title, no node, no word of the spec's. */
    expect(FIXED).toContain(container.innerHTML);
    expect(errors).not.toHaveBeenCalled();
  });

  it("is refused whatever the value is, without throwing", () => {
    for (const value of [undefined, null, 7, "<img src=x onerror=alert(1)>", [], [ACTIVE], () => ACTIVE, Symbol("s")]) {
      const { container, unmount } = render(view(value, {}));
      expect(container.querySelector(".orrery-state--error")).not.toBeNull();
      expect(container.querySelector("[data-view-node]")).toBeNull();
      unmount();
    }
    expect(errors).not.toHaveBeenCalled();
  });

  it("is read again when the spec changes, and not when only the data does", () => {
    const drawn = render(view(load("invalid/unknown-kind-image.json"), {}));
    expect(drawn.container.querySelector(".orrery-state--error")).not.toBeNull();
    drawn.rerender(view(ACTIVE, {}));
    expect(drawn.container.querySelector(".orrery-state--error")).toBeNull();
    expect(node(drawn.container, "active-table").textContent).toBe("Loading");
    drawn.rerender(view(ACTIVE, LIVE));
    expect(within(node(drawn.container, "active-table")).getAllByRole("row")).toHaveLength(7);
  });
});

describe("a spec from a newer minor", () => {
  it("draws what this app knows and a placeholder for the block it does not", () => {
    const file = "newer/next-minor-unknown-kind-and-source.json";
    const spec = load(file);
    const { container } = render(view(spec, sampled(spec)));
    expect(within(node(container, "runs-table")).getByRole("table")).toBeTruthy();
    for (const { id, of } of manifest.newer.find((one) => one.file === file)!.placeholders!) {
      const placeholder = node(container, id).querySelector("[data-placeholder]")!;
      expect(placeholder.getAttribute("data-placeholder")).toBe("unknown-kind");
      expect(placeholder.textContent).toBe(`This version of Orrery cannot draw this kind of block.${of}`);
    }
    /* None of the unknown block's props or children was read. */
    expect(container.querySelector('[data-view-node="inner"]')).toBeNull();
    expect(container.textContent).not.toContain("Never read.");
    expect(errors).not.toHaveBeenCalled();
  });

  it.each(manifest.newer.filter((one) => one.placeholderCodes !== undefined).map((one) => one.file))(
    "%s is refused: a newer minor loosens nothing about a kind this app knows",
    (file) => {
      const { container } = render(view(load(file), {}));
      expect(container.innerHTML).toBe(
        renderToStaticMarkup(
          <StateView
            kind="error"
            title="This view cannot be shown"
            body="Its description is not one Orrery can draw. Nothing from it is shown."
          />,
        ),
      );
    },
  );
});

describe("the walk's own budget", () => {
  const context = {
    data: {},
    /* The most a `runs.list` binding may ask for, so the block's own ceiling is what holds. */
    bindings: { runs: { source: "runs.list", limit: UI_LIMITS.rows } },
    author: AUTHOR,
    timeShow: "absolute",
  } as const;
  const note = (id: string): UiNode => ({ id, kind: "note", text: "A note." });

  it("stops drawing at the node budget, whatever the reading said", () => {
    const root: UiNode = {
      id: "root",
      kind: "stack",
      children: Array.from({ length: VIEW_BUDGET.nodes + 4 }, (_, at): UiNode => ({
        id: `s${at}`,
        kind: "stack",
        children: [],
      })),
    };
    const { container } = render(<ViewTree root={root} view={context} />);
    expect(container.querySelectorAll("[data-view-node]")).toHaveLength(VIEW_BUDGET.nodes + 5);
    expect(container.querySelectorAll(".orrery-viewstack")).toHaveLength(VIEW_BUDGET.nodes);
    const over = container.querySelectorAll('[data-placeholder="over-budget"]');
    expect(over).toHaveLength(5);
    expect(over[0]!.textContent).toBe("This block is past what one view may hold, and is not drawn.");
  });

  it("stops at the depth budget, and does not walk under the block it stopped at", () => {
    let root: UiNode = note("bottom");
    for (let level = VIEW_BUDGET.depth + 2; level >= 1; level--)
      root = { id: `d${level}`, kind: "stack", children: [root] };
    const { container } = render(<ViewTree root={root} view={context} />);
    expect(container.querySelectorAll(".orrery-viewstack")).toHaveLength(VIEW_BUDGET.depth);
    expect(container.querySelectorAll('[data-placeholder="over-budget"]')).toHaveLength(1);
    expect(container.querySelector('[data-view-node="bottom"]')).toBeNull();
  });

  it("draws six notes and no seventh", () => {
    const root: UiNode = {
      id: "root",
      kind: "stack",
      children: Array.from({ length: VIEW_BUDGET.notes + 2 }, (_, at) => note(`n${at}`)),
    };
    const { container } = render(<ViewTree root={root} view={context} />);
    expect(container.querySelectorAll('[role="note"]')).toHaveLength(VIEW_BUDGET.notes);
    expect(container.querySelectorAll('[data-placeholder="over-budget"]')).toHaveLength(2);
  });

  it("draws the placeholder for a kind the registry does not hold, and for an object's own words", () => {
    for (const kind of ["button", "constructor", "__proto__", "toString"]) {
      const root = { id: "root", kind, children: [note("inner")] } as unknown as UiNode;
      const { container, unmount } = render(<ViewTree root={root} view={context} />);
      expect(container.querySelector("[data-placeholder]")!.textContent).toBe(
        "This version of Orrery cannot draw this kind of block.",
      );
      expect(container.querySelector('[data-view-node="inner"]')).toBeNull();
      unmount();
    }
    expect(errors).not.toHaveBeenCalled();
  });

  it("draws at most the budget of rows, columns and pairs, and says when rows were left out", () => {
    const rows = (count: number): BindingState => {
      const answer = sampleAnswer("runs.list", 1) as Extract<UiBindingResult, { state: "ok" }>;
      const items = Array.from({ length: count }, () => answer.rows!.items[0]!);
      return {
        state: "ok",
        result: { ...answer, rows: { ...answer.rows!, items, total: count } },
        asOf: new Date(0),
        stale: false,
      };
    };
    const column = { field: "status", label: "Status" };
    const table = { id: "t", kind: "table", data: "runs", columns: Array.from({ length: 12 }, () => column) } as UiNode;
    const list = { id: "l", kind: "list", data: "runs", primary: { field: "run" } } as UiNode;
    const root: UiNode = { id: "root", kind: "stack", children: [table, list] };
    const { container } = render(<ViewTree root={root} view={{ ...context, data: { runs: rows(140) } }} />);
    expect(within(node(container, "t")).getAllByRole("columnheader")).toHaveLength(VIEW_BUDGET.columns);
    expect(within(node(container, "t")).getAllByRole("row")).toHaveLength(1 + VIEW_BUDGET.rows);
    expect(node(container, "t").querySelector(".orrery-agentui__shown")!.textContent).toBe(
      "Showing 100\u00a0of\u00a0140\u00a0rows.",
    );
    expect(within(node(container, "l")).getAllByRole("listitem")).toHaveLength(VIEW_BUDGET.rows);
    expect(node(container, "l").querySelector(".orrery-agentui__shown")!.textContent).toBe(
      "Showing 100\u00a0of\u00a0140\u00a0rows.",
    );
  });
});

describe("the rows a spec asked for", () => {
  type Ok = Extract<UiBindingResult, { state: "ok" }>;
  /** An answer of `source` with `count` rows or groups, however many were asked for: a daemon that sends too many. */
  function sent(source: string, count: number, total = count): BindingState {
    const answer = sampleAnswer(source, 1) as Ok;
    const more = <T,>(items: readonly T[]): T[] => Array.from({ length: count }, () => items[0]!);
    return readAnswer({
      ...answer,
      ...(answer.rows === undefined ? {} : { rows: { ...answer.rows, items: more(answer.rows.items), total } }),
      ...(answer.groups === undefined ? {} : { groups: { ...answer.groups, items: more(answer.groups.items) } }),
    }).state;
  }
  const SPEC = {
    spec: { major: 1, minor: 0 },
    title: "Asked for",
    data: {
      few: { source: "runs.list", limit: 3 },
      plain: { source: "runs.list" },
      statuses: { source: "runs.countByStatus" },
    },
    root: {
      id: "root",
      kind: "stack",
      children: [
        { id: "t", kind: "table", data: "few", columns: [{ field: "run", label: "Run" }] },
        { id: "l", kind: "list", data: "few", primary: { field: "run" } },
        { id: "d", kind: "list", data: "plain", primary: { field: "run" } },
        { id: "b", kind: "bar-list", data: "statuses", label: { field: "status" }, value: { field: "count" } },
        { id: "s", kind: "status-counts", data: "statuses" },
      ],
    },
  };
  const shown = (block: HTMLElement): string | undefined =>
    block.querySelector(".orrery-agentui__shown")?.textContent ?? undefined;

  it("is a spec the validator takes, and the budget counts what it asked for", () => {
    const spec = read(SPEC);
    const drawn = Object.fromEntries([...uiNodes(spec)].map(({ node }) => [node.id, uiNodeDrawnRows(node, spec.data)]));
    expect(drawn).toEqual({ root: 0, t: 3, l: 3, d: 50, b: 8, s: 8 });
  });

  it("draws no more rows than the binding asked for, whatever the daemon sent, and says it is not all of them", () => {
    /* The daemon says nothing was left out and counts no more than it should: only the rows give it away. */
    const data = {
      few: sent("runs.list", 40, 3),
      plain: sent("runs.list", 90, 0),
      statuses: sent("runs.countByStatus", 14),
    };
    const { container } = render(view(SPEC, data));
    /* Forty rows came for a binding that asked for three. */
    expect(within(node(container, "t")).getAllByRole("row")).toHaveLength(1 + 3);
    expect(shown(node(container, "t"))).toMatch(/^Showing the first 3.rows\.$/);
    expect(within(node(container, "l")).getAllByRole("listitem")).toHaveLength(3);
    expect(shown(node(container, "l"))).toMatch(/^Showing the first 3.rows\.$/);
    /* A binding that names no limit asked for the source's default, not for the most a block can hold. */
    expect(within(node(container, "d")).getAllByRole("listitem")).toHaveLength(50);
    expect(shown(node(container, "d"))).toMatch(/^Showing the first 50.rows\.$/);
    /* A source that answers eight groups at most draws eight. */
    expect(node(container, "b").querySelectorAll(".orrery-barlist__row")).toHaveLength(8);
    expect(shown(node(container, "b"))).toMatch(/^Showing the first 8.rows\.$/);
  });

  it("counts a status from no group past the source's most", () => {
    const one = sampleAnswer("runs.countByStatus", 1) as Ok;
    const first = one.groups!.items[0]!;
    const status = first["status"];
    if (typeof status !== "string") throw new Error("the sample's first group has no status");
    const groups = (count: number): BindingState =>
      readAnswer({
        ...one,
        groups: { ...one.groups!, items: Array.from({ length: count }, () => ({ ...first, count: 1 })) },
      }).state;
    const counted = (data: ViewData): string | null | undefined => {
      const { container, unmount } = render(view(SPEC, data));
      const item = [...node(container, "s").querySelectorAll(".orrery-statuscounts__item")].find(
        (one) => one.textContent?.includes(status) === true,
      );
      const count = item?.querySelector(".orrery-statuscounts__count")?.textContent;
      unmount();
      return count;
    };
    const rest = { few: sent("runs.list", 1), plain: sent("runs.list", 1) };
    expect(counted({ ...rest, statuses: groups(8) })).toBe("8");
    expect(counted({ ...rest, statuses: groups(UI_LIMITS.rows) })).toBe("8");
  });

  it("says how many of how many when the daemon counted them", () => {
    const data = {
      few: sent("runs.list", 40, 40),
      plain: sent("runs.list", 2, 2),
      statuses: sent("runs.countByStatus", 2),
    };
    const { container } = render(view(SPEC, data));
    expect(shown(node(container, "t"))).toBe("Showing 3\u00a0of\u00a040\u00a0rows.");
    /* An answer inside what was asked for is drawn whole, and nothing says otherwise. */
    expect(within(node(container, "d")).getAllByRole("listitem")).toHaveLength(2);
    expect(shown(node(container, "d"))).toBeUndefined();
    expect(shown(node(container, "b"))).toBeUndefined();
  });

  it("draws to the spec's count, and draws nothing for a block whose binding the spec does not name", () => {
    const list = { id: "l", kind: "list", data: "few", primary: { field: "run" } } as UiNode;
    const context = { data: { few: sent("runs.list", 40) }, author: AUTHOR, timeShow: "absolute" } as const;
    for (const limit of [1, 7, 40]) {
      const cut = render(
        <ViewTree root={list} view={{ ...context, bindings: { few: { source: "runs.list", limit } } }} />,
      );
      expect(within(cut.container).getAllByRole("listitem")).toHaveLength(limit);
      cut.unmount();
    }
    /* No binding in the spec, no count: the block draws none of what was sent, rather than its kind's limit. */
    const none = render(<ViewTree root={list} view={{ ...context, bindings: {} }} />);
    expect(within(none.container).queryAllByRole("listitem")).toHaveLength(0);
  });
});

describe("the rows a block draws, against what the validator counted", () => {
  /** A `runs.list` answer of `count` rows, whatever limit the spec named. */
  const surplus = (count: number): BindingState => {
    const answer = sampleAnswer("runs.list", 1) as Extract<UiBindingResult, { state: "ok" }>;
    const items = Array.from({ length: count }, () => answer.rows!.items[0]!);
    return {
      state: "ok",
      result: { ...answer, rows: { ...answer.rows!, items, total: count } },
      asOf: new Date(0),
      stale: false,
    };
  };
  const spec = (limit: number): UiViewSpec => ({
    spec: { major: 1, minor: 0 },
    title: "Capped",
    data: { runs: { source: "runs.list", limit } },
    root: {
      id: "root",
      kind: "stack",
      children: [
        { id: "t", kind: "table", data: "runs", columns: [{ field: "run", label: "Run" }] },
        { id: "l", kind: "list", data: "runs", primary: { field: "run" } },
      ],
    },
  });

  it("draws no more than the binding's validated limit when the daemon sends surplus rows", () => {
    for (const limit of [1, 5, 37]) {
      const capped = spec(limit);
      expect(validateUiSpec(capped)).toMatchObject({ ok: true });
      const counted = [...uiNodes(capped)].map(({ node: each }) => uiNodeDrawnRows(each, capped.data));
      const { container, unmount } = render(view(capped, { runs: surplus(140) }));
      expect(within(node(container, "t")).getAllByRole("row")).toHaveLength(1 + limit);
      expect(within(node(container, "l")).getAllByRole("listitem")).toHaveLength(limit);
      /* What was drawn is what the validator counted for the view, not the per-block ceiling. */
      const drawn =
        within(node(container, "t")).getAllByRole("row").length -
        1 +
        within(node(container, "l")).getAllByRole("listitem").length;
      expect(drawn).toBe(counted.reduce((sum, rows) => sum + rows, 0));
      expect(node(container, "t").querySelector(".orrery-agentui__shown")!.textContent).toBe(
        `Showing ${limit}\u00a0of\u00a0140\u00a0rows.`,
      );
      unmount();
    }
  });

  it("draws no more groups than the validator counted for a bar-list", () => {
    const capped: UiViewSpec = {
      ...spec(5),
      data: { byWorkflow: { source: "runs.countByWorkflow" } },
      root: {
        id: "root",
        kind: "stack",
        children: [
          { id: "b", kind: "bar-list", data: "byWorkflow", label: { field: "workflowId" }, value: { field: "count" } },
        ],
      },
    };
    const answer = sampleAnswer("runs.countByWorkflow", 1) as Extract<UiBindingResult, { state: "ok" }>;
    const items = Array.from({ length: 60 }, (_, at) => ({ ...answer.groups!.items[0]!, workflowId: `w${at}` }));
    const data: ViewData = {
      byWorkflow: {
        state: "ok",
        result: { ...answer, groups: { ...answer.groups!, items } },
        asOf: new Date(0),
        stale: false,
      },
    };
    expect(validateUiSpec(capped)).toMatchObject({ ok: true });
    const { container } = render(view(capped, data));
    const cap = uiNodeDrawnRows([...uiNodes(capped)].find(({ node: each }) => each.id === "b")!.node, capped.data);
    expect(cap).toBeLessThan(items.length);
    expect(node(container, "b").querySelectorAll(".orrery-barlist__row")).toHaveLength(cap);
  });
});

describe("a block that throws", () => {
  /** Data whose `week` binding throws when a component reads it. */
  function broken(): ViewData {
    const data: Record<string, BindingState> = { ...LIVE };
    Object.defineProperty(data, "week", {
      enumerable: true,
      get: () => {
        throw new Error("a block that cannot be drawn");
      },
    });
    return data;
  }

  it("costs that block: its siblings, its parent and the rest of the view are drawn", () => {
    const { container } = render(view(ACTIVE, broken()));
    const failed = node(container, "week-status");
    expect(failed.querySelector("[data-placeholder]")!.getAttribute("data-placeholder")).toBe("failed");
    expect(failed.textContent).toBe("This block could not be drawn.");
    expect(failed.textContent).not.toContain("a block that cannot be drawn");
    expect(container.querySelectorAll("[data-placeholder]")).toHaveLength(1);
    expect(node(container, "waiting-stat").textContent).toContain("2\u00a0inputs");
    expect(node(container, "slots-stat").textContent).toContain("sessions");
    expect(within(node(container, "active-table")).getAllByRole("row")).toHaveLength(7);
    expect(container.querySelectorAll("[data-view-node]")).toHaveLength([...uiNodes(read(ACTIVE))].length);
  });

  it("is tried again on the next answer, and stays failed on the same one", () => {
    const data = broken();
    const drawn = render(view(ACTIVE, data));
    expect(node(drawn.container, "week-status").querySelector("[data-placeholder]")).not.toBeNull();
    drawn.rerender(view(ACTIVE, data));
    expect(node(drawn.container, "week-status").querySelector("[data-placeholder]")).not.toBeNull();
    drawn.rerender(view(ACTIVE, { ...LIVE }));
    expect(node(drawn.container, "week-status").querySelector("[data-placeholder]")).toBeNull();
    expect(within(node(drawn.container, "week-status")).getByRole("group")).toBeTruthy();
  });
});

describe("a screen's frame around each node", () => {
  /** What a frame was told about each node, in the order the walk drew them. */
  const told: { id: string; word: string; label: string | undefined; depth: number }[] = [];
  function Frame({ node: info, children }: { node: NodeInfo; children: ReactNode }): JSX.Element {
    told.push({ id: info.id, word: info.word, label: info.label, depth: info.depth });
    return (
      <div data-frame={info.id}>
        <span data-frame-name="">{`${info.word} ${info.label ?? info.id}`}</span>
        {children}
      </div>
    );
  }
  beforeEach(() => {
    told.length = 0;
  });

  it("draws every node inside the screen's frame, told its id, its kind's word and its label only", () => {
    const { container } = render(<RenderView spec={ACTIVE} data={LIVE} author={AUTHOR} frame={Frame} />);
    const nodes = [...uiNodes(read(ACTIVE))];
    expect(told.map((entry) => entry.id)).toEqual(nodes.map(({ node: drawn }) => drawn.id));
    expect(told.find((entry) => entry.id === "in-flight")).toEqual({
      id: "in-flight",
      word: "section",
      label: "In flight",
      depth: 2,
    });
    expect(told.find((entry) => entry.id === "active-table")).toMatchObject({ word: "table", label: undefined });
    /* The frame is inside the node's own box, and the node is inside the frame. */
    const framed = node(container, "active-table").querySelector('[data-frame="active-table"]')!;
    expect(framed.parentElement).toBe(node(container, "active-table"));
    expect(within(framed as HTMLElement).getAllByRole("row")).toHaveLength(7);
    expect(container.querySelectorAll("[data-frame]")).toHaveLength(nodes.length);
  });

  it("contains a block that throws inside the frame: the frame and its name stay", () => {
    const data: Record<string, BindingState> = { ...LIVE };
    Object.defineProperty(data, "week", {
      enumerable: true,
      get: () => {
        throw new Error("a block that cannot be drawn");
      },
    });
    const { container } = render(<RenderView spec={ACTIVE} data={data} author={AUTHOR} frame={Frame} />);
    const framed = container.querySelector('[data-frame="week-status"]')!;
    expect(framed.querySelector("[data-frame-name]")!.textContent).toBe(
      "status counts Runs started in the last 7 days",
    );
    expect(framed.querySelector("[data-placeholder]")!.getAttribute("data-placeholder")).toBe("failed");
  });

  it("frames a block of a kind this app does not draw as a block, and a view with no frame as before", () => {
    const newer = load("newer/next-minor-unknown-kind-and-source.json");
    render(<RenderView spec={newer} data={sampled(newer)} author={AUTHOR} frame={Frame} />);
    expect(told.some((entry) => entry.word === "block")).toBe(true);
    cleanup();
    const { container } = render(view(ACTIVE, LIVE));
    expect(container.querySelector("[data-frame]")).toBeNull();
  });
});

describe("a binding's state", () => {
  const BOUND = [
    "waiting-stat",
    "slots-stat",
    "week-status",
    "active-table",
    "workflow-bars",
    "agent-list",
    "failed-table",
  ];

  it("is loading until the daemon answers", () => {
    const { container } = render(view(ACTIVE, { waiting: { state: "loading" } }));
    for (const id of BOUND) {
      const state = node(container, id).querySelector(".orrery-state--loading");
      expect(state?.textContent, id).toBe("Loading");
    }
    /* A block that reads no data is drawn at once. */
    expect(within(node(container, "failed-note")).getByRole("note")).toBeTruthy();
  });

  it.each([
    [
      "forbidden",
      "no-access",
      "No access to this dataYour access to this daemon does not include what this block reads.",
    ],
    ["not-found", "not-found", "Nothing foundWhat this block reads does not exist, or is not yours to see."],
    [
      "unavailable",
      "unavailable",
      "Not available from this daemonThis daemon cannot answer what this block asks. It may be older than the view.",
    ],
    ["failed", "error", "Could not load this dataThe daemon did not answer. The view asks again when it can."],
  ] as const)("says %s once per block, as a sentence", (state, kind, sentence) => {
    const data: ViewData = Object.fromEntries(Object.keys(read(ACTIVE).data).map((id) => [id, { state }]));
    const { container } = render(view(ACTIVE, data));
    for (const id of BOUND) {
      const said = node(container, id).querySelector(`.orrery-state--${kind}`);
      expect(words(said), id).toBe(sentence);
      expect(said?.getAttribute("role"), id).toBe("status");
    }
    expect(container.querySelector("table, ol, ul")).toBeNull();
  });

  it("draws the fixture's mixed answer: one block refused, the rest drawn, and nothing it did not ask for", () => {
    const states = answered(bindingsOf("data/active-work-states.json"));
    const { container } = render(view(ACTIVE, states));
    expect(node(container, "slots-stat").textContent).toContain("No access to this data");
    expect(node(container, "waiting-stat").textContent).toBe("Waiting on you0\u00a0inputs");
    expect(within(node(container, "active-table")).getByRole("table")).toBeTruthy();
    /* A field the spec does not name is not drawn, whatever the daemon sent under it. */
    expect(container.textContent).not.toMatch(/cost|money/i);
    expect(errors).not.toHaveBeenCalled();
  });

  it("says a block has no rows in the spec's own line, or the app's when the spec has none", () => {
    const { container } = render(view(ACTIVE, sampled(ACTIVE, 0)));
    expect(words(node(container, "active-table"))).toBe("Nothing is running.This block has no rows for you right now.");
    expect(node(container, "failed-table").textContent).toContain("No run failed in the last day.");
    expect(words(node(container, "agent-list"))).toBe("Nothing to showThis block has no rows for you right now.");
    expect(node(container, "workflow-bars").textContent).toContain("Nothing to show");
    expect(node(container, "waiting-stat").textContent).toBe("Waiting on you0\u00a0inputs");
    /* No status in the window is a count of none, not an absence of the block. */
    expect(within(node(container, "week-status")).getByRole("group")).toBeTruthy();
  });

  it("keeps the last known rows on screen, dimmed and dated, and never an empty state", () => {
    const stale: ViewData = Object.fromEntries(
      Object.entries(LIVE).map(([id, binding]) => [id, binding.state === "ok" ? { ...binding, stale: true } : binding]),
    );
    const { container } = render(view(ACTIVE, stale));
    for (const id of BOUND) {
      const known = node(container, id).querySelector(".orrery-agentui__known");
      expect(known, id).not.toBeNull();
      const label = known!.querySelector(".orrery-agentui__known-label")!;
      /* The time alone on the day it was read and the date before it on any later day: the
         fixture's instant is fixed and the suite's clock is not, so the date is optional
         here and the instant itself is held by `datetime` below. */
      expect(label.textContent, id).toMatch(/^.Last known, read(?:.*\s)?\d\d:\d\d:\d\d$/);
      expect(label.querySelector("time")?.getAttribute("datetime"), id).toBe("2026-12-10T14:02:00.000Z");
    }
    expect(container.querySelector(".orrery-state")).toBeNull();
    expect(within(node(container, "active-table")).getAllByRole("row")).toHaveLength(7);
    expect(node(container, "waiting-stat").textContent).toContain("2\u00a0inputs");
  });

  it("draws a count out of a total it could not read as out of nothing known", () => {
    const { container } = render(view(ACTIVE, { ...LIVE, slots: LIVE["slots"]! }));
    expect(node(container, "slots-stat").querySelector(".orrery-stat--unknown")).toBeNull();
    const split = structuredClone(ACTIVE) as {
      data: Record<string, unknown>;
      root: { children: { children: Record<string, unknown>[] }[] };
    };
    split.data["limit"] = { source: "agents.sessionSlots" };
    split.root.children[0]!.children[1]!["of"] = { data: "limit", field: "max" };
    for (const limit of [{ state: "forbidden" }, { state: "loading" }, undefined] as const) {
      const drawn = render(view(split, limit === undefined ? LIVE : { ...LIVE, limit }));
      expect(node(drawn.container, "slots-stat").textContent).toContain("3");
      expect(node(drawn.container, "slots-stat").textContent).not.toContain("of\u00a04");
      drawn.unmount();
    }
  });
});

describe("answers that are not what they claim", () => {
  const ok = (extra: Partial<Extract<UiBindingResult, { state: "ok" }>>): BindingState =>
    readAnswer({ state: "ok", asOf: "2026-12-10T14:02:00.000Z", refreshOn: [], ...extra }).state;

  it("draws a block from an answer of the wrong shape as empty or unknown, never as data", () => {
    const record = ok({ record: { fields: {}, values: {} } });
    const rows = ok({ rows: { fields: {}, items: [], total: 0, truncated: false } });
    const { container } = render(
      view(ACTIVE, {
        ...LIVE,
        active: record,
        agents: record,
        byWorkflow: record,
        week: record,
        slots: rows,
        waiting: record,
      }),
    );
    expect(node(container, "active-table").textContent).toContain("Nothing is running.");
    expect(node(container, "agent-list").textContent).toContain("Nothing to show");
    expect(node(container, "workflow-bars").textContent).toContain("Nothing to show");
    expect(node(container, "week-status").querySelector(".orrery-statuscounts__bar--empty")).not.toBeNull();
    expect(node(container, "slots-stat").querySelector(".orrery-stat--unknown")).not.toBeNull();
    expect(node(container, "waiting-stat").querySelector(".orrery-stat--unknown")).not.toBeNull();
    expect(errors).not.toHaveBeenCalled();
  });

  it("draws a value that does not fit its field's type as no value", () => {
    const fields: Record<string, UiResultField> = {
      run: { type: "id", idKind: "run" },
      status: { type: "status" },
      workflowId: { type: "machine" },
      waitingOn: { type: "money" },
      startedAt: { type: "time" },
      durationMs: { type: "duration" },
    };
    const items = [
      { run: "run_1", status: "exploded", workflowId: 7, waitingOn: "12.00", startedAt: "yesterday", durationMs: -4 },
      { run: { id: "run_01JF2Q8ZK4M7N9P3R5T7V9X001" }, status: null },
    ];
    const active = ok({ rows: { fields, items, total: 2, truncated: false } });
    const { container } = render(view(ACTIVE, { ...LIVE, active }));
    const rows = within(node(container, "active-table")).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(2);
    expect(rows[0]!.querySelectorAll(".orrery-datacell__none")).toHaveLength(6);
    expect(rows[0]!.textContent).not.toMatch(/exploded|12\.00|yesterday|run_1/);
    expect(rows[1]!.querySelectorAll(".orrery-datacell__none")).toHaveLength(5);
    expect(container.querySelector(".orrery-chip--exploded")).toBeNull();
  });

  it("counts only the eight statuses, and only whole counts", () => {
    const week = ok({
      groups: {
        fields: { status: { type: "status" }, count: { type: "count" } },
        key: "status",
        items: [
          { status: "running", count: 2 },
          { status: "running", count: 1 },
          { status: "exploded", count: 9 },
          { status: "failed", count: 1.5 },
          { status: "failed", count: -1 },
          { status: null, count: 4 },
          { count: 4 },
        ],
        truncated: false,
      },
    });
    const { container } = render(view(ACTIVE, { ...LIVE, week }));
    expect(within(node(container, "week-status")).getByRole("group").getAttribute("aria-label")).toBe(
      "Runs started in the last 7 days: 3 running",
    );
  });

  it("draws a bar only for a whole count, and a label only from a value that has words", () => {
    const byWorkflow = ok({
      groups: {
        fields: { workflowId: { type: "machine" }, count: { type: "count" } },
        key: "workflowId",
        items: [
          { workflowId: "feature", count: 4 },
          { workflowId: "", count: 2 },
          { workflowId: "bugfix", count: "many" },
        ],
        truncated: true,
      },
    });
    const { container } = render(view(ACTIVE, { ...LIVE, byWorkflow }));
    const rows = within(node(container, "workflow-bars")).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual(["feature4\u00a0runs", "–2\u00a0runs", "bugfix–"]);
    /* No count, no bar: the track is there and nothing fills it. */
    expect(rows[2]!.querySelector(".orrery-barlist__fill")!.getAttribute("style")).toContain("0%");
    expect(node(container, "workflow-bars").querySelector(".orrery-agentui__shown")!.textContent).toBe(
      "Showing the first 3\u00a0rows.",
    );
  });
});

describe("strings from a spec and from data", () => {
  const HOSTILE = [
    '<img src=x onerror="alert(1)">',
    "<script>alert(1)</script>",
    '<a href="javascript:alert(1)">open</a>',
    "javascript:alert(1)",
    "https://example.com/steal?q=1",
    "[click](https://example.com)",
    '" onmouseover="alert(1)',
    "</p><iframe src=//example.com>",
    "{{constructor.constructor('alert(1)')()}}",
    "${alert(1)}",
    "orrery://runs/run_01JF2Q8ZK4M7N9P3R5T7V9X001",
  ];

  it("are text: a note holding markup or a URL draws its characters and no element", () => {
    for (const text of HOSTILE) {
      const spec = { spec: { major: 1, minor: 0 }, title: "Notes", data: {}, root: { id: "root", kind: "note", text } };
      expect(validateUiSpec(spec).ok, text).toBe(true);
      const { container, unmount } = render(view(spec, {}));
      const note = within(container).getByRole("note");
      expect(note.querySelector("p")!.textContent).toBe(text);
      expect(note.querySelector("p")!.children).toHaveLength(0);
      expect(container.querySelector(ACTIVE_CONTENT)).toBeNull();
      expect(container.querySelector("button")).toBeNull();
      unmount();
    }
  });

  it("are text in every prop that takes one: labels, titles, headings, empty lines and nouns", () => {
    const hostile = HOSTILE[0]!;
    const spec = {
      spec: { major: 1, minor: 0 },
      title: hostile,
      summary: hostile,
      data: {
        runs: { source: "runs.list" },
        slots: { source: "agents.sessionSlots" },
        byWorkflow: { source: "runs.countByWorkflow" },
      },
      root: {
        id: "root",
        kind: "section",
        title: hostile,
        children: [
          { id: "stat", kind: "stat", label: hostile, value: { data: "slots", field: "inUse" }, noun: "<b>" },
          { id: "table", kind: "table", data: "runs", empty: hostile, columns: [{ field: "run", label: hostile }] },
          { id: "list", kind: "list", data: "runs", primary: { field: "run" }, empty: hostile },
          {
            id: "bars",
            kind: "bar-list",
            data: "byWorkflow",
            label: { field: "workflowId" },
            value: { field: "count" },
            noun: "<i>",
          },
        ],
      },
    };
    expect(validateUiSpec(spec).ok).toBe(true);
    for (const count of [0, 3]) {
      const { container, unmount } = render(view(spec, sampled(spec, count)));
      expect(container.querySelector(ACTIVE_CONTENT)).toBeNull();
      expect(container.querySelector("b, i")).toBeNull();
      expect(within(container).getByRole("heading").textContent).toBe(hostile);
      expect(container.textContent).toContain(hostile);
      unmount();
    }
    expect(errors).not.toHaveBeenCalled();
  });

  it("are text when the daemon sends them as values, and are never a class, a style or a link", () => {
    const answer = sampleAnswer("runs.list", HOSTILE.length) as Extract<UiBindingResult, { state: "ok" }>;
    answer.rows!.items.forEach((row, at) => {
      row["workflowId"] = HOSTILE[at]!;
      row["waitingOn"] = HOSTILE[at]!;
      row["run"] = { id: HOSTILE[at]!, name: HOSTILE[at]! };
      row["status"] = HOSTILE[at]!;
    });
    const onOpen = vi.fn();
    const { container } = render(view(ACTIVE, { ...LIVE, active: readAnswer(answer).state }, { onOpen }));
    const table = node(container, "active-table");
    expect(within(table).getAllByRole("row")).toHaveLength(1 + HOSTILE.length);
    expect(container.querySelector(ACTIVE_CONTENT)).toBeNull();
    /* A run id that is not an id the route table resolves is not a control. */
    expect(table.querySelector("button")).toBeNull();
    for (const element of table.querySelectorAll("*")) {
      for (const text of HOSTILE) {
        expect(element.getAttribute("class") ?? "").not.toContain(text);
        expect(element.getAttribute("style") ?? "").not.toContain(text);
      }
    }
    expect(onOpen).not.toHaveBeenCalled();
    expect(errors).not.toHaveBeenCalled();
  });
});

describe("an id", () => {
  it("opens through the route table when the view is given somewhere to open it", () => {
    const onOpen = vi.fn();
    const { container } = render(view(ACTIVE, LIVE, { onOpen }));
    const run = within(node(container, "active-table")).getAllByRole("button")[0]!;
    fireEvent.click(run);
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(runUrl("run_01JF2Q8ZK4M7N9P3R5T7V9X001"));
    onOpen.mockClear();
    fireEvent.click(within(node(container, "agent-list")).getAllByRole("button")[0]!);
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(agentUrl("claude"));
    /* Every control in a view is an id that opens: a spec holds no handler to give anything else. */
    for (const button of container.querySelectorAll("button")) {
      expect(button.closest(".orrery-objid-named, .orrery-objid, [data-view-node]")).not.toBeNull();
      expect(button.getAttribute("type")).toBe("button");
    }
  });

  it("is not a control when the view is given nowhere to open it", () => {
    const { container } = render(view(ACTIVE, LIVE));
    expect(container.querySelector("button, [role=button], [role=link]")).toBeNull();
  });

  it("is drawn as a name and a token, never as the raw id", () => {
    const { container } = render(view(ACTIVE, LIVE));
    expect(container.textContent).not.toContain("run_01JF2Q8ZK4M7N9P3R5T7V9X001");
    expect(node(container, "active-table").textContent).toContain("Checkout flow");
    expect(node(container, "active-table").querySelector('[title="run_01JF2Q8ZK4M7N9P3R5T7V9X001"]')).not.toBeNull();
  });

  it("has a URL only for a kind with a route, built from the id and never from a spec", () => {
    expect(objectUrl("run_01JF2Q8ZK4M7N9P3R5T7V9X001", "run")).toBe(runUrl("run_01JF2Q8ZK4M7N9P3R5T7V9X001"));
    expect(objectUrl("hi_01JF2Q8ZK4M7N9P3R5T7V9X101", "gate")).toBe(gateUrl("hi_01JF2Q8ZK4M7N9P3R5T7V9X101"));
    expect(objectUrl("wi_01JF2Q8ZK4M7N9P3R5T7V9X201", "workItem")).toBe(itemUrl("wi_01JF2Q8ZK4M7N9P3R5T7V9X201"));
    expect(objectUrl("claude", "agent")).toBe(agentUrl("claude"));
    expect(objectUrl("ai-sdlc", "workflow")).toBe(workflowUrl("ai-sdlc"));
    /* With no declared kind, the id's own prefix decides. */
    expect(objectUrl("run_01JF2Q8ZK4M7N9P3R5T7V9X001")).toBe(runUrl("run_01JF2Q8ZK4M7N9P3R5T7V9X001"));
    expect(objectUrl("claude")).toBeUndefined();
    for (const kind of ["step", "plan", "view", "constructor", "__proto__", "javascript", ""]) {
      expect(objectUrl("step_01JF2Q8ZK4M7N9P3R5T7V9X001", kind), kind).toBeUndefined();
    }
    expect(objectUrl("", "run")).toBeUndefined();
    expect(objectUrl(`run_${"X".repeat(300)}`, "run")).toBeUndefined();
    expect(objectUrl(`run_${"X".repeat(196)}`, "run")).toBeDefined();
    /* A string that does not have the shape of an id is not linked. */
    for (const id of [
      "javascript:alert(1)//",
      "https://example.com",
      "../../settings",
      "a b",
      "run_1?x=1#y",
      "<b>",
      "run/1",
    ]) {
      expect(objectUrl(id, "run"), id).toBeUndefined();
    }
  });
});

describe("a cell", () => {
  const context: CellContext = { timeShow: "absolute" };
  const cell = (type: string, value: unknown, extra: Partial<UiResultField> = {}, noun?: string) =>
    toCell({ type, ...extra }, value, context, noun);

  it("is drawn by its field's type", () => {
    expect(cell("status", "running")).toEqual({ as: "status", status: "running" });
    expect(cell("health", "degraded")).toEqual({ as: "health", health: "degraded" });
    expect(cell("schedule", "ready")).toEqual({ as: "schedule", classification: "ready" });
    /* The two classifications that are outcomes are the statuses they are. */
    expect(cell("schedule", "done")).toEqual({ as: "status", status: "succeeded" });
    expect(cell("schedule", "failed")).toEqual({ as: "status", status: "failed" });
    expect(cell("time", "2026-12-10T14:02:00.000Z")).toEqual({
      as: "time",
      at: new Date("2026-12-10T14:02:00.000Z"),
      show: "absolute",
    });
    expect(cell("duration", 4200)).toEqual({ as: "duration", ms: 4200 });
    expect(cell("count", 3)).toEqual({ as: "machine", text: "3" });
    expect(cell("count", 3, {}, "step")).toEqual({ as: "count", value: 3, noun: "step" });
    expect(cell("machine", "ai-sdlc")).toEqual({ as: "machine", text: "ai-sdlc" });
    expect(cell("text", "Approve the plan?")).toEqual({ as: "text", text: "Approve the plan?" });
  });

  it("is no value when there is none, or when the value is not its type's", () => {
    const none = { as: "none" };
    expect(toCell(undefined, "x", context)).toEqual(none);
    for (const [type, value] of [
      ["status", "exploded"],
      ["health", "fine"],
      ["schedule", "soon"],
      ["time", "yesterday"],
      ["duration", -1],
      ["duration", "4200"],
      ["count", 1.5],
      ["count", -3],
      ["machine", 7],
      ["machine", ""],
      ["text", ""],
      ["text", { id: "x" }],
      ["money", "12.00"],
      ["id", "run_1"],
      ["id", ["run_1"]],
      ["id", { id: "" }],
      ["status", null],
      ["status", undefined],
    ] as const) {
      expect(cell(type, value, type === "id" ? { idKind: "run" } : {}), `${type} ${JSON.stringify(value)}`).toEqual(
        none,
      );
    }
    /* An id of a kind this app does not know is not an id. */
    expect(cell("id", { id: "x_1" }, { idKind: "spaceship" })).toEqual(none);
    expect(cell("id", { id: "x_1" })).toEqual(none);
  });

  it("is an id that opens only with a route and somewhere to open it", () => {
    const onOpen = vi.fn();
    const id = "run_01JF2Q8ZK4M7N9P3R5T7V9X001";
    const open = toCell({ type: "id", idKind: "run" }, { id, name: "Database schema" }, { ...context, onOpen });
    expect(open).toMatchObject({ as: "object", id, name: "Database schema", kind: "run" });
    (open as { onOpen: () => void }).onOpen();
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(runUrl(id));
    expect(cell("id", { id }, { idKind: "run" })).toEqual({ as: "object", id, kind: "run" });
    /* A step has no route, and a plan and an agent have no glyph of their own. */
    expect(toCell({ type: "id", idKind: "step" }, { id: "step_1" }, { ...context, onOpen })).toEqual({
      as: "object",
      id: "step_1",
      kind: "step",
    });
    expect(toCell({ type: "id", idKind: "plan" }, { id: "plan_1" }, { ...context, onOpen })).toEqual({
      as: "object",
      id: "plan_1",
    });
    expect(toCell({ type: "id", idKind: "agent" }, { id: "claude" }, context)).toEqual({ as: "object", id: "claude" });
  });

  it("gives a bar its count and its words", () => {
    expect(countOf({ type: "count" }, 4)).toBe(4);
    expect(countOf({ type: "count" }, "4")).toBeUndefined();
    expect(countOf({ type: "duration" }, 4)).toBeUndefined();
    expect(countOf(undefined, 4)).toBeUndefined();
    expect(wordsOf({ type: "text" }, "Database schema")).toEqual({ text: "Database schema", machine: false });
    expect(wordsOf({ type: "text" }, "")).toBeUndefined();
    expect(wordsOf({ type: "machine" }, "ai-sdlc")).toEqual({ text: "ai-sdlc", machine: true });
    expect(wordsOf({ type: "machine" }, "")).toBeUndefined();
    expect(wordsOf({ type: "status" }, "running")).toEqual({ text: "running", machine: true });
    expect(wordsOf({ type: "health" }, "ok")).toEqual({ text: "ok", machine: true });
    expect(wordsOf({ type: "schedule" }, "held")).toEqual({ text: "held", machine: true });
    expect(wordsOf({ type: "count" }, 3)).toEqual({ text: "3", machine: true });
    expect(wordsOf({ type: "id", idKind: "run" }, { id: "run_1", name: "Auth API" })).toEqual({
      text: "Auth API",
      machine: false,
    });
    expect(wordsOf({ type: "id", idKind: "run" }, { id: "run_1" })).toBeUndefined();
    expect(wordsOf({ type: "time" }, "2026-12-10T14:02:00.000Z")).toBeUndefined();
    expect(wordsOf(undefined, "x")).toBeUndefined();
    expect(isNumeric({ type: "count" })).toBe(true);
    expect(isNumeric({ type: "duration" })).toBe(true);
    expect(isNumeric({ type: "machine" })).toBe(false);
    expect(isNumeric(undefined)).toBe(false);
  });
});

describe("reading an answer", () => {
  it("reads the four states the wire has", () => {
    const wire = bindingsOf("data/active-work.json")["slots"];
    const read = readAnswer(wire);
    expect(read.state).toMatchObject({ state: "ok", stale: false, asOf: new Date("2026-12-10T14:02:00.000Z") });
    expect(read.refreshOn).toEqual(["agent.changed"]);
    expect(readAnswer({ state: "forbidden", permission: "agents.read" })).toEqual({
      state: { state: "forbidden" },
      refreshOn: [],
    });
    expect(readAnswer({ state: "not-found" })).toEqual({ state: { state: "not-found" }, refreshOn: [] });
    expect(readAnswer({ state: "unavailable" })).toEqual({ state: { state: "unavailable" }, refreshOn: [] });
  });

  it("reads anything else as unavailable, without throwing", () => {
    const unavailable = { state: { state: "unavailable" }, refreshOn: [] };
    for (const wire of [
      undefined,
      null,
      "ok",
      [],
      { state: "loading" },
      { state: "ok" },
      { state: "ok", asOf: "not a time", refreshOn: [] },
      { state: "ok", asOf: "2026-12-10T14:02:00.000Z", refreshOn: [], rows: { fields: {}, items: "none" } },
      {
        state: "ok",
        asOf: "2026-12-10T14:02:00.000Z",
        refreshOn: [],
        rows: { fields: {}, items: [{ a: { html: "<b>" } }], total: 1, truncated: false },
      },
    ]) {
      expect(readAnswer(wire)).toEqual(unavailable);
    }
  });

  it("gives the frame the oldest read among the bindings that have data", () => {
    const at = (iso: string): BindingState => readAnswer({ state: "ok", asOf: iso, refreshOn: [] }).state;
    expect(oldestRead({})).toBeUndefined();
    expect(oldestRead({ a: { state: "loading" }, b: { state: "forbidden" } })).toBeUndefined();
    expect(
      oldestRead({
        a: at("2026-12-10T14:02:00.000Z"),
        b: at("2026-12-10T13:58:00.000Z"),
        c: { state: "failed" },
        d: at("2026-12-10T14:01:00.000Z"),
      }),
    ).toEqual(new Date("2026-12-10T13:58:00.000Z"));
  });
});

describe("a refresh", () => {
  it("moves no focus, announces nothing and keeps each block's element", () => {
    const drawn = render(view(ACTIVE, LIVE));
    const region = within(node(drawn.container, "active-table")).getByRole("region");
    region.focus();
    expect(document.activeElement).toBe(region);
    const kept = node(drawn.container, "active-table");
    const next = structuredClone(bindingsOf("data/active-work.json")) as Record<
      string,
      { rows?: { items: unknown[]; total: number } }
    >;
    next["active"]!.rows!.items.pop();
    drawn.rerender(view(ACTIVE, answered(next)));
    expect(within(node(drawn.container, "active-table")).getAllByRole("row")).toHaveLength(6);
    expect(node(drawn.container, "active-table")).toBe(kept);
    expect(document.activeElement).toBe(region);
    expect(drawn.container.querySelector("[aria-live], [role=alert]")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("render load", () => {
  /** A small deterministic generator: the same specs on every run, so a failure can be found again. */
  function random(seed: number): () => number {
    let state = seed >>> 0;
    return () => {
      state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
      return state / 0x1_0000_0000;
    };
  }

  const DATA = {
    runs: { source: "runs.list" },
    slots: { source: "agents.sessionSlots" },
    week: { source: "runs.countByStatus" },
    byWorkflow: { source: "runs.countByWorkflow" },
    agents: { source: "agents.list" },
  };
  const RUN_FIELDS = ["run", "status", "workflowId", "waitingOn", "startedAt", "durationMs", "agentId", "errorCode"];

  /** One of each bound kind, as the generator ends every spec with them. */
  const closing = (id: string): Record<string, unknown>[] => [
    { id, kind: "stat", label: "A", value: { data: "slots", field: "inUse" } },
    { id, kind: "status-counts", data: "week" },
    { id, kind: "bar-list", data: "byWorkflow", label: { field: "workflowId" }, value: { field: "count" } },
    { id, kind: "table", data: "runs", columns: [{ field: "run", label: "Run" }] },
    { id, kind: "list", data: "agents", primary: { field: "agent" } },
  ];
  /** The rows the render budget (#1975) counts for one generated node. */
  const draws = (made: Record<string, unknown>): number => uiNodeDrawnRows(made as unknown as UiNode, DATA);

  /**
   * A random valid spec at the limits: `nodes` nodes, as deep as the limit, strings as long as allowed, and as many
   * drawn rows as the render budget allows. The dice spend `UI_LIMITS.drawnRows`; a leaf that would take the view past
   * what the nodes still to come need (one row each, as stats, and the closing five) is a stat instead.
   */
  function generate(next: () => number, nodes: number): unknown {
    let made = 0;
    let notes = 0;
    let rows = closing("closing").reduce((sum, one) => sum + draws(one), 0);
    const label = (): string => "L".repeat(1 + Math.floor(next() * UI_LIMITS.labelChars));
    const leaf = (): Record<string, unknown> => {
      const rolled = roll();
      const cost = draws(rolled);
      /* The generator finishes the containers it is in, so a few more leaves than `nodes` can follow. */
      const kept = Math.max(nodes - made, 0) + UI_LIMITS.depth + 1;
      if (rows + cost + kept <= UI_LIMITS.drawnRows) {
        rows += cost;
        return rolled;
      }
      rows += 1;
      return { id: rolled["id"], kind: "stat", label: label(), value: { data: "runs", field: "$count" } };
    };
    const roll = (): Record<string, unknown> => {
      const id = `n${(made += 1)}`;
      switch (Math.floor(next() * 6)) {
        case 0:
          return {
            id,
            kind: "stat",
            label: label(),
            value: { data: "slots", field: "inUse" },
            of: { data: "slots", field: "max" },
            noun: "session",
          };
        case 1:
          return { id, kind: "status-counts", label: label(), data: "week" };
        case 2:
          return {
            id,
            kind: "bar-list",
            data: "byWorkflow",
            label: { field: "workflowId" },
            value: { field: "count" },
            noun: "run",
          };
        case 3:
          return {
            id,
            kind: "table",
            data: "runs",
            columns: RUN_FIELDS.slice(0, 1 + Math.floor(next() * UI_LIMITS.columns)).map((field) => ({
              field,
              label: label(),
            })),
          };
        case 4:
          return {
            id,
            kind: "list",
            data: "agents",
            primary: { field: "agent" },
            status: { field: "health" },
            meta: { field: "host" },
          };
        default:
          if (notes >= UI_LIMITS.notes)
            return { id, kind: "stat", label: label(), value: { data: "runs", field: "$count" } };
          notes += 1;
          return { id, kind: "note", text: "N".repeat(UI_LIMITS.noteChars) };
      }
    };
    const container = (depth: number): Record<string, unknown> => {
      const id = `n${(made += 1)}`;
      const children: unknown[] = [];
      const want = 1 + Math.floor(next() * 12);
      while (children.length < want && made < nodes) {
        children.push(depth < UI_LIMITS.depth - 1 && next() < 0.35 ? container(depth + 1) : leaf());
      }
      if (children.length === 0) children.push(leaf());
      return next() < 0.5 ? { id, kind: "stack", children } : { id, kind: "section", title: label(), children };
    };
    const root: Record<string, unknown> = { id: "root", kind: "stack", children: [] };
    made = 1;
    const children = root["children"] as unknown[];
    while (made < nodes) children.push(container(2));
    /* One of each bound kind at the root, so every binding is used whatever the dice said. */
    for (const kind of [0, 1, 2, 3, 4]) children.push(closing(`n${(made += 1)}`)[kind]);
    return { spec: { major: 1, minor: 0 }, title: "Generated", data: DATA, root };
  }

  it("draws random valid specs at the limits, each inside a time budget", () => {
    const next = random(1970);
    let largest = 0;
    let fullest = 0;
    for (let round = 0; round < 12; round++) {
      /* The generator finishes the container it is in, so it is asked for a few fewer than the limit. */
      const spec = generate(next, 40 + Math.floor(next() * (UI_LIMITS.nodes - 60)));
      const validation = validateUiSpec(spec);
      if (!validation.ok)
        throw new Error(`the generator made an invalid spec: ${JSON.stringify(validation.issues.slice(0, 3))}`);
      const count = [...uiNodes(validation.spec)].length;
      largest = Math.max(largest, count);
      fullest = Math.max(fullest, uiDrawnRows(validation.spec));
      const data = sampled(spec, 20);
      const started = performance.now();
      const markup = renderToStaticMarkup(view(spec, data));
      expect(performance.now() - started, `round ${round}, ${count} nodes`).toBeLessThan(4_000);
      expect(markup.match(/data-view-node=/g)).toHaveLength(count);
      expect(markup).not.toContain("data-placeholder");
    }
    expect(largest).toBeGreaterThan(UI_LIMITS.nodes / 2);
    /* The render budget is one of the limits these specs sit at. */
    expect(fullest).toBeGreaterThan(UI_LIMITS.drawnRows * 0.9);
    expect(fullest).toBeLessThanOrEqual(UI_LIMITS.drawnRows);
    expect(errors).not.toHaveBeenCalled();
  });

  it("draws the largest fixtures with every binding full, inside a time budget", () => {
    for (const file of ["limits/nodes-at-limit.json", "limits/bytes-at-limit.json", "limits/strings-at-limit.json"]) {
      const spec = load(file);
      const data = sampled(spec, UI_LIMITS.rows);
      const started = performance.now();
      const markup = renderToStaticMarkup(view(spec, data));
      expect(performance.now() - started, file).toBeLessThan(10_000);
      expect(markup).not.toContain("orrery-state--error");
    }
  });

  it("never throws on a valid spec with a part replaced by something hostile", () => {
    const next = random(1975);
    const hostile: unknown[] = [
      null,
      -1,
      1e308,
      "",
      "<img src=x onerror=alert(1)>",
      "constructor",
      "__proto__",
      [],
      {},
      { __html: "<b>x</b>" },
      { $$typeof: "react.element", type: "script", props: { dangerouslySetInnerHTML: { __html: "x" } } },
      ["<script>"],
      true,
      "x".repeat(700),
    ];
    const bases = manifest.valid.map((one) => load(one.file));
    /** Every place in a JSON value, as the path to it. */
    const paths = (value: unknown, at: (string | number)[] = [], found: (string | number)[][] = []) => {
      if (typeof value === "object" && value !== null) {
        for (const [key, inner] of Object.entries(value)) {
          const path = [...at, Array.isArray(value) ? Number(key) : key];
          found.push(path);
          paths(inner, path, found);
        }
      }
      return found;
    };
    let refused = 0;
    for (let round = 0; round < 400; round++) {
      const spec = structuredClone(bases[round % bases.length]) as Record<string | number, unknown>;
      const all = paths(spec);
      const path = all[Math.floor(next() * all.length)]!;
      let holder = spec;
      for (const step of path.slice(0, -1)) holder = holder[step] as Record<string | number, unknown>;
      const last = path[path.length - 1]!;
      const replacement = hostile[Math.floor(next() * hostile.length)];
      if (next() < 0.2) holder[`extra${round}`] = replacement;
      else if (next() < 0.1) delete holder[last];
      else holder[last] = replacement;
      const { container, unmount } = render(view(spec, LIVE));
      if (
        container.querySelector(".orrery-state--error") !== null &&
        container.querySelector("[data-view-node]") === null
      ) {
        refused += 1;
      } else {
        expect(validateUiSpec(spec, { newerMinor: "placeholder" }).ok, JSON.stringify(path)).toBe(true);
      }
      expect(container.querySelector(ACTIVE_CONTENT), JSON.stringify(path)).toBeNull();
      expect(container.querySelector("b")).toBeNull();
      unmount();
    }
    expect(refused).toBeGreaterThan(200);
    expect(errors).not.toHaveBeenCalled();
  });
});
