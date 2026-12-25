// @vitest-environment happy-dom
/**
 * The three kinds of spec 1.1 (#1976), drawn: `timeline`, `workflow-graph` and
 * `dependency-graph`, held to the protocol's own fixture (`valid/trends-and-graphs.json` and
 * its canned answer) and to the issue's acceptance criteria:
 *
 * - a timeline has a text and a table equivalent, never relies on colour alone, and shows no
 *   bucket the daemon did not count;
 * - an embedded graph is read-only, keyboard navigable like its original, and a dependency
 *   node opens its work item through the route table;
 * - each says its bindings' states, and data that is not what its field says draws nothing;
 * - both themes bind to the design system's tokens, and no string from a spec or from data is
 *   markup, a link, a style or a class.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, within } from "@testing-library/react";
import type { JSX } from "react";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { THEMES } from "@orrery/design";
import {
  UI_LIMITS,
  uiNodeDrawnRows,
  uiNodes,
  validateUiSpec,
  type UiBindingResult,
  type UiNode,
  type UiViewSpec,
} from "@orrery/protocol";
import { describeNode } from "../src/agent-ui/outline.js";
import { RenderView, ViewTree } from "../src/agent-ui/render-view.js";
import { readAnswer, type BindingState, type ViewData } from "../src/agent-ui/view-data.js";
import { GraphFigure, TimeBars, runTone, type TimeBucket } from "../src/ui/index.js";
import { itemUrl, stepUrl, workflowNodeUrl } from "../src/route-table.js";
import { expectedToken, installDesignSystem, installSurfaceStyles, resolved, setTheme } from "./themes.js";

const fixtures = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "protocol", "fixtures", "agent-ui-v1");
const load = (file: string): unknown => JSON.parse(readFileSync(join(fixtures, file), "utf8")) as unknown;

type Ok = Extract<UiBindingResult, { state: "ok" }>;
const SPEC = load("valid/trends-and-graphs.json");
const WIRE = (load("data/trends-and-graphs.json") as { bindings: Record<string, Ok> }).bindings;

const answered = (bindings: Readonly<Record<string, unknown>>): Record<string, BindingState> =>
  Object.fromEntries(Object.entries(bindings).map(([id, wire]) => [id, readAnswer(wire).state]));
const LIVE = answered(WIRE);
/** The run whose steps the fixture overlays, as its answer names it. */
const RUN = "run_01JF2Q8ZK4M7N9P3R5T7V9X001";

/** The canned answer with one binding's rows changed. */
function withRows(id: string, change: (rows: NonNullable<Ok["rows"]>) => void): ViewData {
  const wire = structuredClone(WIRE);
  change(wire[id]!.rows!);
  return answered(wire);
}

const view = (data: ViewData, props: { onOpen?: (url: string) => void } = {}): JSX.Element => (
  <RenderView spec={SPEC} data={data} author="the coordinator" timeShow="absolute" {...props} />
);

const node = (container: ParentNode, id: string): HTMLElement => {
  const found = container.querySelector<HTMLElement>(`[data-view-node="${id}"]`);
  if (found === null) throw new Error(`no node ${id}`);
  return found;
};

const names = (options: readonly HTMLElement[]): string[] => options.map((one) => one.getAttribute("aria-label") ?? "");

let errors: ReturnType<typeof vi.spyOn>;
beforeEach(() => {
  errors = vi.spyOn(console, "error").mockImplementation(() => {});
});
afterEach(() => {
  cleanup();
  expect(errors).not.toHaveBeenCalled();
  errors.mockRestore();
  setTheme(undefined);
});

describe("a timeline", () => {
  it("draws one bar for each bucket the daemon counted, in its order, and no other", () => {
    const { container } = render(view(LIVE));
    const week = within(node(container, "week-bars"));
    const plot = week.getByRole("listbox");
    expect(plot.getAttribute("aria-label")).toMatch(/^Created each day, 7.buckets, oldest first$/);
    const buckets = within(plot).getAllByRole("option");
    expect(buckets).toHaveLength(WIRE["week"]!.rows!.items.length);
    /* A bucket counted as zero is still a slot, with its zero and no bar. */
    expect(buckets[1]!.querySelector(".orrery-timebars__total")!.textContent).toBe("0");
    expect(buckets[1]!.querySelector(".orrery-timebars__bar--some")).toBeNull();
    expect(buckets[1]!.querySelectorAll(".orrery-timebars__segment")).toHaveLength(0);
    /* The fullest bucket is the whole plot and the others are measured against it. */
    const share = (bucket: HTMLElement): string =>
      bucket.querySelector<HTMLElement>(".orrery-timebars__bar")!.style.getPropertyValue("--share");
    expect(share(buckets[6]!)).toBe("1");
    expect(Number(share(buckets[0]!))).toBeCloseTo(1 / 9);
    /* A day by the hour is twenty-four slots: too narrow for figures, which the readout and the table print. */
    const today = node(container, "today-bars");
    expect(within(today).getAllByRole("option")).toHaveLength(24);
    expect(today.querySelector(".orrery-timebars--dense")).not.toBeNull();
    expect(node(container, "week-bars").querySelector(".orrery-timebars--dense")).toBeNull();
  });

  it("says every bucket in words, status by word, and never by colour alone", () => {
    const { container } = render(view(LIVE));
    const week = within(node(container, "week-bars"));
    const said = names(week.getAllByRole("option"));
    expect(said[0]).toMatch(/: 1.run, 1 succeeded$/);
    expect(said[1]).toMatch(/: 0.runs$/);
    /* The bucket still in progress when the answer was read says so. */
    expect(said[6]).toMatch(/: 9.runs so far, 1 running, 1 waiting, 4 succeeded, 1 failed, 1 cancelled, 1 blocked$/);
    /* The bars and the printed totals are decoration to a screen reader: the option's name is the text. */
    for (const mark of container.querySelectorAll(".orrery-timebars__bar, .orrery-timebars__total")) {
      expect(mark.getAttribute("aria-hidden")).toBe("true");
    }
    /* The readout prints the latest bucket to begin with: its total and a chip, glyph and word, per status. */
    const readout = node(container, "week-bars").querySelector(".orrery-timebars__readout")!;
    expect(readout.querySelector(".orrery-timebars__count")!.textContent).toMatch(/^9.runs so far$/);
    const chips = [...readout.querySelectorAll(".orrery-timebars__status")].map((one) => one.textContent);
    expect(chips).toHaveLength(6);
    expect(chips.some((chip) => chip?.includes("succeeded") === true && chip.endsWith("4"))).toBe(true);
  });

  it("is one tab stop: the arrows, Home and End move the bucket the readout prints", () => {
    const { container } = render(view(LIVE));
    const block = node(container, "week-bars");
    const plot = within(block).getByRole("listbox");
    const buckets = within(plot).getAllByRole("option");
    expect(block.querySelectorAll("[tabindex]")).toHaveLength(1);
    const active = (): number => buckets.findIndex((one) => one.id === plot.getAttribute("aria-activedescendant"));
    const count = (): string => block.querySelector(".orrery-timebars__count")!.textContent ?? "";
    expect(active()).toBe(6);
    fireEvent.keyDown(plot, { key: "ArrowLeft" });
    expect(active()).toBe(5);
    expect(buckets[5]!.getAttribute("aria-selected")).toBe("true");
    expect(count()).toMatch(/^2.runs$/);
    fireEvent.keyDown(plot, { key: "Home" });
    expect(active()).toBe(0);
    fireEvent.keyDown(plot, { key: "ArrowLeft" });
    expect(active()).toBe(0);
    fireEvent.keyDown(plot, { key: "ArrowRight" });
    expect(active()).toBe(1);
    expect(count()).toMatch(/^0.runs$/);
    expect(block.querySelector(".orrery-timebars__statuses")).toBeNull();
    fireEvent.keyDown(plot, { key: "End" });
    expect(active()).toBe(6);
    /* A key that is not the plot's is left alone, and so is one with a modifier. */
    fireEvent.keyDown(plot, { key: "ArrowLeft", shiftKey: true });
    fireEvent.keyDown(plot, { key: "a" });
    expect(active()).toBe(6);
    /* The pointer reads a bucket the same way. */
    fireEvent.pointerEnter(buckets[2]!);
    expect(active()).toBe(2);
    fireEvent.click(buckets[3]!);
    expect(active()).toBe(3);
    expect(block.querySelector(".orrery-timebars__status")!.textContent).toContain("held");
  });

  it("has a table equivalent: every bucket a row, with the same counts", () => {
    const { container } = render(view(LIVE));
    const week = within(node(container, "week-bars"));
    expect(week.queryByRole("table")).toBeNull();
    const toggle = week.getByRole("button", { name: "Show as a table" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    expect(week.getByRole("button", { name: "Hide the table" }).getAttribute("aria-expanded")).toBe("true");
    const table = week.getByRole("table");
    const heads = within(table)
      .getAllByRole("columnheader")
      .map((one) => one.textContent);
    /* Only the statuses some bucket holds are columns, in the design system's order. */
    expect(heads).toEqual([
      "From",
      "To",
      "Runs",
      "Running",
      "Waiting",
      "Succeeded",
      "Failed",
      "Cancelled",
      "Blocked",
      "Held",
      "Stale",
    ]);
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(7);
    const cells = (row: HTMLElement): (string | null)[] =>
      within(row)
        .getAllByRole("cell")
        .slice(2)
        .map((one) => one.textContent);
    expect(cells(rows[6]!)).toEqual(["9", "1", "1", "4", "1", "1", "1", "0", "0"]);
    expect(cells(rows[1]!)).toEqual(["0", "0", "0", "0", "0", "0", "0", "0", "0"]);
    fireEvent.click(week.getByRole("button", { name: "Hide the table" }));
    expect(week.queryByRole("table")).toBeNull();
  });

  it("draws no bucket the answer does not hold: a row that is not a bucket is left out, and said", () => {
    const data = withRows("week", (rows) => {
      rows.items[2]!["start"] = "not a time";
      rows.items[4]!["end"] = 12;
    });
    const { container } = render(view(data));
    const block = node(container, "week-bars");
    expect(within(block).getAllByRole("option")).toHaveLength(5);
    expect(block.querySelector(".orrery-agentui__shown")!.textContent).toMatch(/^Showing the first 5.rows\.$/);
  });

  it("draws at most thirty buckets, whatever the daemon sent", () => {
    const data = withRows("week", (rows) => {
      rows.items = Array.from({ length: UI_LIMITS.timeBuckets + 5 }, () => rows.items[0]!);
    });
    const { container } = render(view(data));
    const block = node(container, "week-bars");
    expect(within(block).getAllByRole("option")).toHaveLength(UI_LIMITS.timeBuckets);
    expect(block.querySelector(".orrery-agentui__shown")).not.toBeNull();
  });

  it("reads a count only where the field is a count, and shares nothing out", () => {
    const data = withRows("week", (rows) => {
      const last = rows.items[6]!;
      /* More runs than the statuses account for: the rest is a neutral segment. */
      last["total"] = 12;
      /* A status that is not a whole count is not drawn; a total that is not one is a dash. */
      rows.items[5]!["failed"] = 0.5;
      rows.items[0]!["total"] = -1;
      /* A field that is not a count is not a status, whatever it is called. */
      rows.fields["held"] = { type: "machine" };
    });
    const { container } = render(view(data));
    const block = node(container, "week-bars");
    const buckets = within(block).getAllByRole("option");
    expect(buckets[6]!.querySelectorAll(".orrery-timebars__segment")).toHaveLength(7);
    expect(buckets[6]!.querySelectorAll(".orrery-timebars__segment--rest")).toHaveLength(1);
    expect(names(buckets)[5]).toMatch(/: 2.runs, 1 succeeded$/);
    expect(names(buckets)[0]).toMatch(/: –, 1 succeeded$/);
    expect(buckets[0]!.querySelector(".orrery-timebars__total")!.textContent).toBe("–");
    expect(names(buckets)[3]).toMatch(/: 1.run$/);
    fireEvent.click(within(block).getByRole("button", { name: "Show as a table" }));
    const heads = within(within(block).getByRole("table")).getAllByRole("columnheader");
    expect(heads.map((one) => one.textContent)).not.toContain("Held");
  });

  it("says the spec's own line when nothing was counted, and each state its binding is in", () => {
    const empty = withRows("week", (rows) => {
      rows.items = [];
    });
    const { container, rerender } = render(view(empty));
    expect(node(container, "week-bars").textContent).toContain("No runs in the last week.");
    rerender(view({ ...LIVE, week: { state: "loading" }, finishedToday: { state: "forbidden" } }));
    expect(node(container, "week-bars").textContent).toBe("Loading");
    expect(node(container, "today-bars").textContent).toContain("No access to this data");
    /* The last known buckets are drawn, under the line that says so. */
    rerender(view({ ...LIVE, week: { ...(LIVE["week"] as Extract<BindingState, { state: "ok" }>), stale: true } }));
    expect(node(container, "week-bars").querySelector(".orrery-agentui__known-label")).not.toBeNull();
    expect(within(node(container, "week-bars")).getAllByRole("option")).toHaveLength(7);
  });

  it("with no label and no noun says what it is and prints bare numbers", () => {
    const { container } = render(view(LIVE));
    const today = within(node(container, "today-bars"));
    expect(today.getByRole("group").getAttribute("aria-label")).toBe("Runs over time");
    expect(today.getByRole("listbox").getAttribute("aria-label")).toMatch(/^Runs over time, 24.buckets/);
    expect(node(container, "today-bars").querySelector(".orrery-timebars__label")).toBeNull();
    expect(node(container, "today-bars").querySelector(".orrery-timebars__count")!.textContent).toBe("0 so far");
    fireEvent.click(today.getByRole("button", { name: "Show as a table" }));
    expect(within(today.getByRole("table")).getAllByRole("columnheader")[2]!.textContent).toBe("Count");
  });

  it("as a primitive: no buckets is one line, and without a read time no bucket is in progress", () => {
    const { container, rerender } = render(<TimeBars buckets={[]} />);
    expect(container.textContent).toBe("Nothing was counted.");
    const bucket: TimeBucket = {
      key: "a",
      start: new Date("2026-12-09T15:00:00.000Z"),
      end: new Date("2026-12-10T15:00:00.000Z"),
      total: 0,
      counts: {},
    };
    rerender(<TimeBars buckets={[bucket]} noun="run" label="Runs" className="extra" />);
    expect(within(container).getByRole("option").getAttribute("aria-label")).toMatch(/: 0.runs$/);
    expect(container.querySelector(".orrery-timebars.extra")).not.toBeNull();
    /* Every bucket empty: no bar is the tallest, and none is drawn. */
    expect(container.querySelector<HTMLElement>(".orrery-timebars__bar")!.style.getPropertyValue("--share")).toBe("0");
  });

  it("is bound to the theme's tokens in both themes", () => {
    installDesignSystem();
    installSurfaceStyles();
    for (const theme of THEMES) {
      setTheme(theme);
      const container = document.createElement("div");
      container.className = "orrery";
      document.body.append(container);
      const drawn = render(view(LIVE), { container });
      const block = node(container, "week-bars");
      const active = block.querySelector(".orrery-timebars__bucket--active")!;
      expect(resolved(active, "background-color")).toBe(expectedToken(theme, "surface-selected"));
      expect(resolved(block.querySelector(".orrery-timebars__axis")!, "color")).toBe(
        expectedToken(theme, "ink-secondary"),
      );
      drawn.unmount();
      container.remove();
    }
  });
});

describe("a workflow graph", () => {
  const flow = (container: ParentNode): HTMLElement => node(container, "release-flow");

  it("draws each node the rows hold, with the status of its latest step first in its name", () => {
    const { container } = render(view(LIVE));
    const figure = within(flow(container));
    expect(figure.getByRole("group", { name: "Release workflow" })).toBeTruthy();
    const canvas = figure.getByRole("listbox");
    expect(canvas.getAttribute("aria-label")).toMatch(/^Release workflow, 6.nodes · 6.edges$/);
    expect(names(within(canvas).getAllByRole("option"))).toEqual([
      "succeeded, start, start",
      "succeeded, agent, Plan the change",
      /* Two steps at one node: the later attempt is the node's status, and says which it is. */
      "running, agent, Build it, attempt 2",
      /* Every step was sent and none is here: the run did not take these. */
      "gate, Review the change, not taken",
      "end, abandoned, not taken",
      "end, done, not taken",
    ]);
    /* Six edges between six nodes, one of them back up the graph, and none drawn as taken. */
    const edges = flow(container).querySelectorAll("path.orrery-edge");
    expect(edges).toHaveLength(6);
    expect(flow(container).querySelectorAll(".orrery-edge--back")).toHaveLength(1);
    expect(flow(container).querySelector(".orrery-edge--active, .orrery-edge--untaken")).toBeNull();
  });

  it("is one tab stop, navigated like the workflow viewer, and changes nothing", () => {
    const onOpen = vi.fn();
    const { container } = render(view(LIVE, { onOpen }));
    const block = flow(container);
    const canvas = within(block).getByRole("listbox");
    expect(block.querySelectorAll("[tabindex='0']")).toHaveLength(1);
    const selected = (): string | null => {
      const id = canvas.getAttribute("aria-activedescendant");
      return id === null ? null : canvas.querySelector(`[id="${id}"]`)!.getAttribute("aria-label");
    };
    expect(selected()).toBeNull();
    /* The first arrow selects the entry node; the next moves along the layers. */
    fireEvent.keyDown(canvas, { key: "ArrowRight" });
    expect(selected()).toBe("succeeded, start, start");
    fireEvent.keyDown(canvas, { key: "ArrowRight" });
    expect(selected()).toBe("succeeded, agent, Plan the change");
    fireEvent.keyDown(canvas, { key: "ArrowRight" });
    expect(selected()).toBe("running, agent, Build it, attempt 2");
    expect(block.querySelectorAll(".orrery-node--selected")).toHaveLength(1);
    /* The selected node is printed in full under the window. */
    const readout = block.querySelector(".orrery-viewgraph__readout")!;
    expect(readout.textContent).toContain("build");
    expect(readout.textContent).toContain("Build it");
    expect(readout.textContent).toContain("running");
    expect(readout.textContent).toContain("attempt 2");
    /* Looking opened nothing; Enter opens the step the run made there (#2253). */
    expect(onOpen).not.toHaveBeenCalled();
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(onOpen).toHaveBeenCalledExactlyOnceWith(stepUrl(RUN, "build", 2));
    /* Zoom and pan are the canvas's, from its own keys and from the corner's controls. */
    const scene = block.querySelector<HTMLElement>(".orrery-wfcanvas__scene")!;
    const level = (): string => within(block).getByRole("button", { name: /^Reset the zoom/ }).textContent ?? "";
    expect(level()).toBe("100%");
    fireEvent.keyDown(canvas, { key: "+" });
    expect(level()).toBe("150%");
    fireEvent.keyDown(canvas, { key: "-" });
    fireEvent.keyDown(canvas, { key: "-" });
    expect(level()).toBe("75%");
    fireEvent.keyDown(canvas, { key: "0" });
    expect(level()).toBe("100%");
    fireEvent.keyDown(canvas, { key: "=" });
    expect(level()).toBe("150%");
    fireEvent.click(within(block).getByRole("button", { name: /^Reset the zoom/ }));
    const before = scene.style.transform;
    fireEvent.keyDown(canvas, { key: "ArrowRight", shiftKey: true });
    expect(scene.style.transform).not.toBe(before);
    expect(selected()).toBe("running, agent, Build it, attempt 2");
    /* A key with a command modifier, and a key that is not the figure's, are left alone. */
    fireEvent.keyDown(canvas, { key: "ArrowLeft", metaKey: true });
    fireEvent.keyDown(canvas, { key: "x" });
    expect(selected()).toBe("running, agent, Build it, attempt 2");
    /* A press on a node selects it. Nothing here is dragged, and there is nothing to edit. */
    fireEvent.click(within(canvas).getByRole("option", { name: "end, done, not taken" }));
    expect(selected()).toBe("end, done, not taken");
    expect(readout.textContent).toContain("not taken");
    expect(block.querySelector("input, textarea, select, [draggable='true'], [contenteditable]")).toBeNull();
  });

  it("opens a node's step, or the node in its workflow, from the run and workflow the daemon named", () => {
    const onOpen = vi.fn();
    const { container, rerender } = render(view(LIVE, { onOpen }));
    const canvas = (): HTMLElement => within(flow(container)).getByRole("listbox");
    const readout = (): HTMLElement => flow(container).querySelector<HTMLElement>(".orrery-viewgraph__readout")!;
    const pick = (name: RegExp): void => {
      fireEvent.click(within(canvas()).getByRole("option", { name }));
    };
    pick(/Plan the change/);
    fireEvent.click(within(readout()).getByRole("button", { name: "Open step" }));
    expect(onOpen).toHaveBeenLastCalledWith(stepUrl(RUN, "plan", 1));
    /* The run made no step here: what is left to open is the definition. */
    pick(/^end, done/);
    fireEvent.click(within(readout()).getByRole("button", { name: "Open in workflow" }));
    expect(onOpen).toHaveBeenLastCalledWith(workflowNodeUrl("ai-sdlc", "done"));
    expect(onOpen).toHaveBeenCalledTimes(2);

    /* The spec names both ids too. Without the daemon's word for them, or with a word that is not
       what the slot needs, nothing is a control: the spec's params are never an address. */
    const wire = structuredClone(WIRE);
    delete wire["nodes"]!.rows!.subject;
    wire["steps"]!.rows!.subject = { idKind: "workflow", id: "ai-sdlc" };
    rerender(view(answered(wire), { onOpen }));
    pick(/Plan the change/);
    fireEvent.keyDown(canvas(), { key: "Enter" });
    expect(within(readout()).queryByRole("button")).toBeNull();
    wire["nodes"]!.rows!.subject = { idKind: "workflow", id: "javascript:alert(1)//" };
    rerender(view(answered(wire), { onOpen }));
    fireEvent.keyDown(canvas(), { key: "Enter" });
    expect(onOpen).toHaveBeenCalledTimes(2);

    /* Given nothing to open with, there is no control either. */
    rerender(view(LIVE));
    expect(within(readout()).queryByRole("button")).toBeNull();
  });

  it("takes no step from a run of another workflow that has nodes of the same names (#2253)", () => {
    const onOpen = vi.fn();
    const wire = structuredClone(WIRE);
    const run = wire["steps"]!.rows!.subject!;
    const { container, rerender } = render(view(answered(wire), { onOpen }));
    const canvas = (): HTMLElement => within(flow(container)).getByRole("listbox");
    const readout = (): HTMLElement => flow(container).querySelector<HTMLElement>(".orrery-viewgraph__readout")!;
    const opensDefinition = (): void => {
      onOpen.mockClear();
      fireEvent.click(within(canvas()).getByRole("option", { name: /Plan the change/ }));
      expect(within(readout()).queryByRole("button", { name: "Open step" })).toBeNull();
      fireEvent.click(within(readout()).getByRole("button", { name: "Open in workflow" }));
      fireEvent.keyDown(canvas(), { key: "Enter" });
      expect(onOpen.mock.calls).toEqual([[workflowNodeUrl("ai-sdlc", "plan")], [workflowNodeUrl("ai-sdlc", "plan")]]);
    };
    const said = /of another workflow/;

    /* Known to be another's: its statuses are not this graph's either, and the block says why. */
    wire["steps"]!.rows!.subject = { ...run, workflowId: "nightly" };
    rerender(view(answered(wire), { onOpen }));
    opensDefinition();
    expect(within(canvas()).queryByRole("option", { name: /succeeded|running|not taken/ })).toBeNull();
    expect(flow(container).textContent).toMatch(said);

    /* Not said whose: the overlay stays as the view asked for it, and nothing opens a step. */
    wire["steps"]!.rows!.subject = { idKind: "run", id: run.id };
    rerender(view(answered(wire), { onOpen }));
    opensDefinition();
    expect(flow(container).textContent).not.toMatch(said);
  });

  it("pans by a drag on the empty canvas, and shows its minimap and turns only when asked", () => {
    const { container } = render(view(LIVE));
    const block = flow(container);
    const canvas = within(block).getByRole("listbox");
    const scene = block.querySelector<HTMLElement>(".orrery-wfcanvas__scene")!;
    const at = scene.style.transform;
    /* A press that lands on a node is not a pan. */
    fireEvent.pointerDown(within(canvas).getAllByRole("option")[0]!, { clientX: 10, clientY: 10, pointerId: 1 });
    fireEvent.pointerMove(canvas, { clientX: 60, clientY: 40, pointerId: 1 });
    expect(scene.style.transform).toBe(at);
    fireEvent.pointerDown(canvas, { clientX: 10, clientY: 10, pointerId: 1 });
    fireEvent.pointerMove(canvas, { clientX: 60, clientY: 40, pointerId: 1 });
    fireEvent.pointerUp(canvas, { pointerId: 1 });
    expect(scene.style.transform).not.toBe(at);
    const moved = scene.style.transform;
    fireEvent.pointerMove(canvas, { clientX: 90, clientY: 90, pointerId: 1 });
    expect(scene.style.transform).toBe(moved);

    expect(block.querySelector(".orrery-graphmap")).toBeNull();
    fireEvent.click(within(block).getByRole("button", { name: "Show the minimap" }));
    expect(block.querySelector(".orrery-graphmap")).not.toBeNull();
    fireEvent.click(within(block).getByRole("button", { name: "Hide the minimap" }));
    expect(block.querySelector(".orrery-graphmap")).toBeNull();
    expect(block.querySelector(".orrery-wfcanvas")!.getAttribute("data-direction")).toBe("horizontal");
    fireEvent.click(within(block).getByRole("button", { name: "Lay out top to bottom" }));
    expect(block.querySelector(".orrery-wfcanvas")!.getAttribute("data-direction")).toBe("vertical");
    fireEvent.click(within(block).getByRole("button", { name: "Lay out left to right" }));
    expect(block.querySelector(".orrery-wfcanvas")!.getAttribute("data-direction")).toBe("horizontal");
    /* The other graph in the view kept its own direction: nothing is shared or remembered. */
    expect(within(node(container, "plan-graph")).getByRole("button", { name: "Lay out top to bottom" })).toBeTruthy();
  });

  it("has a table equivalent: every node a row, with its status and what it leads to", () => {
    const { container } = render(view(LIVE));
    const figure = within(flow(container));
    fireEvent.click(figure.getByRole("button", { name: "Show as a table" }));
    const table = figure.getByRole("table");
    expect(
      within(table)
        .getAllByRole("columnheader")
        .map((one) => one.textContent),
    ).toEqual(["Node", "Type", "Name", "Status", "Leads to"]);
    const rows = within(table)
      .getAllByRole("row")
      .slice(1)
      .map((row) =>
        within(row)
          .getAllByRole("cell")
          .map((cell) => cell.textContent),
      );
    expect(rows).toHaveLength(6);
    expect(rows[2]!.slice(0, 3)).toEqual(["build", "agent", "Build it"]);
    expect(rows[2]![3]).toContain("running");
    expect(rows[2]![4]).toBe("review");
    expect(rows[3]![4]).toBe("done, build, abandoned");
    expect(rows[0]![2]).toContain("none");
    expect(rows[4]![3]).toContain("none");
    expect(rows[4]![4]).toContain("none");
  });

  it("without a run overlaid draws the definition: no status, and nothing is 'not taken'", () => {
    const spec = structuredClone(SPEC) as {
      data: Record<string, unknown>;
      root: { children: { children: Record<string, unknown>[] }[] };
    };
    delete spec.root.children[1]!.children[0]!["steps"];
    delete spec.data["steps"];
    const { container } = render(<RenderView spec={spec} data={LIVE} author="the coordinator" />);
    const figure = within(flow(container));
    expect(names(figure.getAllByRole("option"))).toEqual([
      "start, start",
      "agent, Plan the change",
      "agent, Build it",
      "gate, Review the change",
      "end, abandoned",
      "end, done",
    ]);
    fireEvent.click(figure.getByRole("button", { name: "Show as a table" }));
    expect(
      within(figure.getByRole("table"))
        .getAllByRole("columnheader")
        .map((one) => one.textContent),
    ).toEqual(["Node", "Type", "Name", "Leads to"]);
  });

  it("does not call a node untaken when the daemon did not send every step", () => {
    const data = withRows("steps", (rows) => {
      rows.truncated = true;
    });
    const { container } = render(view(data));
    expect(names(within(flow(container)).getAllByRole("option")).slice(3)).toEqual([
      "gate, Review the change",
      "end, abandoned",
      "end, done",
    ]);
  });

  it("draws what the rows say: a repeated node once, no edge to a node that is not there", () => {
    const wire = structuredClone(WIRE);
    wire["nodes"]!.rows!.items.push(
      { node: "plan", type: "agent", name: "A second plan" },
      { node: 7, type: "agent" },
      { node: "", type: "agent" },
      { node: "loose" },
    );
    wire["edges"]!.rows!.items.push(
      { from: "plan", to: "nowhere" },
      { from: "build", to: "build" },
      { from: "loose" },
      { from: 3, to: "plan" },
    );
    /* An earlier attempt sent after a later one does not replace it; a status that is not one is no step. */
    wire["steps"]!.rows!.items.push(
      { nodeId: "build", status: "failed", attempt: 1 },
      { nodeId: "review", status: "exploded", attempt: 1 },
      { nodeId: 9, status: "running" },
    );
    const { container } = render(view(answered(wire)));
    const said = names(within(flow(container)).getAllByRole("option"));
    expect(said).toHaveLength(7);
    expect(said.filter((name) => name.includes("plan") || name.includes("Plan"))).toEqual([
      "succeeded, agent, Plan the change",
    ]);
    expect(said[2]).toBe("running, agent, Build it, attempt 2");
    expect(said[3]).toBe("gate, Review the change, not taken");
    /* A node with no type is drawn with none, not with a guess. */
    expect(said[6]).toBe(", loose, not taken");
    expect(flow(container).querySelectorAll("path.orrery-edge")).toHaveLength(6);
  });

  it("says the first state among its bindings that has no data, and one last-known line", () => {
    const ok = (id: string): Extract<BindingState, { state: "ok" }> =>
      LIVE[id] as Extract<BindingState, { state: "ok" }>;
    const { container, rerender } = render(view({ ...LIVE, edges: { state: "loading" } }));
    expect(flow(container).textContent).toBe("Loading");
    rerender(view({ ...LIVE, steps: { state: "not-found" } }));
    expect(flow(container).textContent).toContain("Nothing found");
    const { nodes: _nodes, ...unheard } = LIVE;
    rerender(view(unheard));
    expect(flow(container).textContent).toBe("Loading");
    rerender(view({ ...LIVE, nodes: { ...ok("nodes"), stale: true }, edges: { ...ok("edges"), stale: true } }));
    expect(flow(container).querySelectorAll(".orrery-agentui__known-label")).toHaveLength(1);
    expect(within(flow(container)).getAllByRole("option")).toHaveLength(6);
    /* No nodes is the spec's own line; no edges is a graph of nodes. */
    rerender(
      view(
        withRows("nodes", (rows) => {
          rows.items = [];
        }),
      ),
    );
    expect(flow(container).textContent).toContain("This workflow has no nodes.");
    const bare = structuredClone(WIRE);
    delete bare["edges"]!.rows;
    delete bare["steps"]!.rows;
    rerender(view(answered(bare)));
    expect(within(flow(container)).getAllByRole("option")).toHaveLength(6);
    expect(flow(container).querySelectorAll("path.orrery-edge")).toHaveLength(0);
    const none = structuredClone(WIRE);
    delete none["nodes"]!.rows;
    rerender(view(answered(none)));
    expect(flow(container).textContent).toContain("This workflow has no nodes.");
  });

  it("says how many of the nodes it shows when the daemon's answer was cut short", () => {
    const data = withRows("nodes", (rows) => {
      rows.truncated = true;
      rows.total = 40;
    });
    const { container } = render(view(data));
    expect(flow(container).querySelector(".orrery-agentui__shown")!.textContent).toMatch(/^Showing 6.of.40.rows\.$/);
  });
});

describe("a dependency graph", () => {
  const plan = (container: ParentNode): HTMLElement => node(container, "plan-graph");
  const AUTH_UI = "wi_01JF2Q8ZK4M7N9P3R5T7V9X202";

  it("draws each item with the state folded from what it waits on, and says when it has none", () => {
    const { container } = render(view(LIVE));
    const figure = within(plan(container));
    expect(figure.getByRole("listbox").getAttribute("aria-label")).toMatch(/^What blocks what, 4.nodes · 3.edges$/);
    expect(names(figure.getAllByRole("option"))).toEqual([
      /* Nothing among the rows says what auth-api waits for: no state, and not "satisfied". */
      "no dependency shown, work item auth-api, Add the SSO callback",
      /* Its one dependency is on a decision: it counts, though it is no box. */
      "open, work item auth-store, Choose the session store",
      "open, work item auth-ui, Wire the login button",
      "failed, work item auth-docs, Document the SSO setup",
    ]);
    expect(plan(container).querySelector(".orrery-dep--satisfied")).toBeNull();
    /* An edge's kind is its stroke and its state its colour: two classes, from two closed lists. */
    const edges = [...plan(container).querySelectorAll("path.orrery-edge")].map((one) => one.getAttribute("class"));
    expect(edges.sort()).toEqual([
      "orrery-edge orrery-dep-edge--blocks orrery-dep-edge--failed",
      "orrery-edge orrery-dep-edge--blocks orrery-dep-edge--open",
      "orrery-edge orrery-dep-edge--blocks orrery-dep-edge--open",
    ]);
    expect(plan(container).querySelector(".orrery-viewgraph__note")!.textContent).toMatch(
      /^1.dependency on a decision or on something outside the plan: in the table, not in the drawing\.$/,
    );
  });

  it("opens the selected node's work item, by Enter and from the readout, through the route table", () => {
    const onOpen = vi.fn();
    const { container } = render(view(LIVE, { onOpen }));
    const block = plan(container);
    const canvas = within(block).getByRole("listbox");
    /* Nothing is selected: Enter has nothing to open. */
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(onOpen).not.toHaveBeenCalled();
    fireEvent.click(within(canvas).getByRole("option", { name: /item auth-ui/ }));
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(onOpen).toHaveBeenLastCalledWith(itemUrl(AUTH_UI));
    const readout = block.querySelector<HTMLElement>(".orrery-viewgraph__readout")!;
    expect(readout.textContent).toContain("Wire the login button");
    expect(readout.textContent).toContain("open");
    fireEvent.click(within(readout).getByRole("button"));
    expect(onOpen).toHaveBeenCalledTimes(2);
    /* The arrows walk the layers: what is waited for is upstream of what waits. */
    fireEvent.keyDown(canvas, { key: "ArrowLeft" });
    expect(canvas.querySelector(`[id="${canvas.getAttribute("aria-activedescendant")}"]`)!.textContent).toContain(
      "auth-api",
    );
    expect(readout.textContent).toContain("no dependency shown");
  });

  it("is not a control where the view was given nothing to open with, or the id is not one", () => {
    const { container, rerender } = render(view(LIVE));
    const canvas = within(plan(container)).getByRole("listbox");
    fireEvent.click(within(canvas).getByRole("option", { name: /item auth-ui/ }));
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(plan(container).querySelector(".orrery-viewgraph__readout button")).toBeNull();
    const onOpen = vi.fn();
    const hostile = withRows("items", (rows) => {
      rows.items = [{ item: { id: "javascript:alert(1)", name: "<img src=x onerror=alert(1)>" } }];
    });
    rerender(
      view({ ...hostile, deps: answered({ deps: { ...WIRE["deps"]!, rows: undefined } })["deps"]! }, { onOpen }),
    );
    const lone = within(plan(container)).getByRole("option");
    expect(lone.getAttribute("aria-label")).toBe("no dependency shown, work item <img src=x onerror=alert(1)>");
    fireEvent.click(lone);
    fireEvent.keyDown(within(plan(container)).getByRole("listbox"), { key: "Enter" });
    expect(onOpen).not.toHaveBeenCalled();
    expect(plan(container).querySelector("img, a, [href], [src], .orrery-viewgraph__readout button")).toBeNull();
  });

  it("has a table equivalent: every item a row, with its state and what it depends on in words", () => {
    const onOpen = vi.fn();
    const { container } = render(view(LIVE, { onOpen }));
    const figure = within(plan(container));
    fireEvent.click(figure.getByRole("button", { name: "Show as a table" }));
    const table = figure.getByRole("table");
    const rows = within(table)
      .getAllByRole("row")
      .slice(1)
      .map((row) => within(row).getAllByRole("cell"));
    expect(rows).toHaveLength(4);
    expect(rows[0]![1]!.textContent).toContain("none");
    expect(rows[0]![2]!.textContent).toContain("none");
    expect(rows[1]!.slice(1).map((cell) => cell.textContent)).toEqual(["open", "auth-api (blocks, waiting)"]);
    expect(rows[2]![2]!.textContent).toBe("a decision (blocks, waiting)");
    expect(rows[3]!.slice(1).map((cell) => cell.textContent)).toEqual([
      "failed",
      "auth-ui (blocks, waiting); auth-store (blocks, failed)",
    ]);
    fireEvent.click(within(rows[1]![0]!).getByRole("button"));
    expect(onOpen).toHaveBeenCalledWith(itemUrl(AUTH_UI));
  });

  it("charges every node drawn, far ends included, and every dependency to the one count the spec was validated by", () => {
    const tight = structuredClone(SPEC) as UiViewSpec;
    (tight.data["items"] as { limit?: number }).limit = 3;
    (tight.data["deps"] as { limit?: number }).limit = 3;
    expect(validateUiSpec(tight)).toMatchObject({ ok: true });
    const graph = [...uiNodes(tight)].find(({ node: one }) => one.id === "plan-graph")!.node;
    const counted = uiNodeDrawnRows(graph, tight.data);
    expect(counted).toBe(6);
    const item = (tail: string): { id: string; name: string } => ({
      id: `wi_01JF2Q8ZK4M7N9P3R5T7V9X${tail}`,
      name: tail,
    });
    const wire = structuredClone(WIRE);
    wire["items"]!.rows!.items = wire["items"]!.rows!.items.slice(0, 3);
    /* Every dependency is between two items the rows left out: each would add two boxes and an edge. */
    wire["deps"]!.rows!.items = [
      { from: item("401"), to: item("402"), type: "blocks", state: "waiting" },
      { from: item("403"), to: item("404"), type: "blocks", state: "waiting" },
      { from: item("405"), to: item("406"), type: "blocks", state: "waiting" },
      { from: item("407"), to: item("408"), type: "blocks", state: "waiting" },
    ];
    const { container } = render(
      <RenderView spec={tight} data={answered(wire)} author="the coordinator" timeShow="absolute" />,
    );
    const boxes = within(plan(container)).getAllByRole("option").length;
    const edges = plan(container).querySelectorAll("path.orrery-edge").length;
    expect(boxes + edges).toBeLessThanOrEqual(counted);
    /* The three item rows, then the one dependency that fits with both its far ends. */
    expect(boxes).toBe(5);
    expect(edges).toBe(1);
    expect(plan(container).querySelector(".orrery-agentui__shown")).not.toBeNull();
  });

  it("draws the far end of a dependency whose item the rows left out, and folds every state", () => {
    const wire = structuredClone(WIRE);
    wire["items"]!.rows!.items = wire["items"]!.rows!.items.slice(0, 2);
    /* No slug among the fields: the item's own name is its name. */
    delete wire["items"]!.rows!.fields["slug"];
    const item = (tail: string, name?: string): { id: string; name?: string } => ({
      id: `wi_01JF2Q8ZK4M7N9P3R5T7V9X${tail}`,
      ...(name === undefined ? {} : { name }),
    });
    wire["deps"]!.rows!.items = [
      { from: item("202"), to: item("201"), type: "soft", state: "satisfied" },
      { from: item("202"), to: item("301", "elsewhere"), type: "informs", state: "waived" },
      { from: item("301", "elsewhere"), to: item("302"), type: "blocks", state: "waived" },
      { from: item("302"), targetKind: "external", type: "curious", state: "unheard-of" },
      /* Not a dependency of an item: no `from`, and a `from` that is not an id. */
      { to: item("201"), type: "blocks", state: "waiting" },
      { from: "wi_01JF2Q8ZK4M7N9P3R5T7V9X201", to: item("202") },
    ];
    const { container } = render(view(answered(wire)));
    const figure = within(plan(container));
    expect(names(figure.getAllByRole("option")).sort()).toEqual([
      "no dependency shown, work item Add the SSO callback",
      "no dependency shown, work item unnamed",
      "satisfied, work item Wire the login button",
      "waived, work item elsewhere",
    ]);
    const edges = [...plan(container).querySelectorAll("path.orrery-edge")].map((one) => one.getAttribute("class"));
    expect(edges.sort()).toEqual([
      "orrery-edge orrery-dep-edge--blocks orrery-dep-edge--waived",
      "orrery-edge orrery-dep-edge--informs orrery-dep-edge--waived",
      "orrery-edge orrery-dep-edge--soft orrery-dep-edge--satisfied",
    ]);
    fireEvent.click(figure.getByRole("button", { name: "Show as a table" }));
    const waits = within(figure.getByRole("table"))
      .getAllByRole("row")
      .slice(1)
      .map((row) => within(row).getAllByRole("cell")[2]!.textContent);
    expect(waits[1]).toBe("Add the SSO callback (soft, satisfied); elsewhere (informs, waived)");
    expect(waits[2]).toBe("an item (blocks, waived)");
    expect(waits[3]).toBe("something outside the plan");
    /* A dependency whose kind is not one of the three is a plain edge: it is never given a stroke. */
    wire["deps"]!.rows!.items = [{ from: item("202"), to: item("201"), type: "curious", state: "waiting" }];
    cleanup();
    const plain = render(view(answered(wire)));
    expect(plan(plain.container).querySelector("path.orrery-edge")!.getAttribute("class")).toBe("orrery-edge");
  });

  it("says its bindings' states, and the plan with no items in the spec's words or the app's", () => {
    const { container, rerender } = render(view({ ...LIVE, deps: { state: "forbidden" } }));
    expect(plan(container).textContent).toContain("No access to this data");
    rerender(
      view(
        withRows("items", (rows) => {
          rows.items = [];
        }),
      ),
    );
    /* The dependencies still name their items, so the graph is drawn from those. */
    expect(within(plan(container)).getAllByRole("option")).toHaveLength(4);
    const wire = structuredClone(WIRE);
    wire["items"]!.rows!.items = [];
    wire["deps"]!.rows!.items = [];
    rerender(view(answered(wire)));
    expect(plan(container).textContent).toContain("Nothing to show");
    delete wire["items"]!.rows;
    rerender(view(answered(wire)));
    expect(plan(container).textContent).toContain("Nothing to show");
  });

  it("is bound to the theme's tokens in both themes", () => {
    installDesignSystem();
    installSurfaceStyles();
    for (const theme of THEMES) {
      setTheme(theme);
      const container = document.createElement("div");
      container.className = "orrery";
      document.body.append(container);
      const drawn = render(view(LIVE), { container });
      const block = plan(container);
      expect(resolved(block.querySelector(".orrery-viewgraph__sizes")!, "color")).toBe(
        expectedToken(theme, "ink-secondary"),
      );
      expect(resolved(block.querySelector(".orrery-viewgraph__window")!, "border-top-color")).toBe(
        expectedToken(theme, "border-hairline"),
      );
      drawn.unmount();
      container.remove();
    }
  });
});

describe("the walk, with graphs in it", () => {
  it("draws at most four graphs by its own count, whatever the reading said", () => {
    const graph = (index: number): UiNode => ({
      id: `g${index}`,
      kind: "dependency-graph",
      items: "items",
      edges: "deps",
    });
    const root: UiNode = {
      id: "root",
      kind: "stack",
      children: Array.from({ length: UI_LIMITS.graphs + 1 }, (_, index) => graph(index)),
    };
    const { container } = render(
      <ViewTree
        root={root}
        view={{ data: LIVE, bindings: (SPEC as UiViewSpec).data, author: "the coordinator", timeShow: "absolute" }}
      />,
    );
    expect(container.querySelectorAll(".orrery-viewgraph")).toHaveLength(UI_LIMITS.graphs);
    expect(
      node(container, `g${UI_LIMITS.graphs}`).querySelector("[data-placeholder]")!.getAttribute("data-placeholder"),
    ).toBe("over-budget");
  });

  it("names the three kinds for a screen that points at them", () => {
    const spec = SPEC as { root: { children: { children: UiNode[] }[] } };
    const [week] = spec.root.children[0]!.children;
    const [flow, plan] = spec.root.children[1]!.children;
    expect(describeNode(week!, 3)).toMatchObject({ kind: "timeline", word: "timeline", label: "Created each day" });
    expect(describeNode(flow!, 3)).toMatchObject({ word: "workflow graph", label: "Release workflow" });
    expect(describeNode(plan!, 3)).toMatchObject({ word: "dependency graph", label: "What blocks what" });
  });
});

describe("the rows a spec asked for, in the 1.1 kinds", () => {
  /** The fixture's spec with a limit on each binding its timeline and its graphs read. */
  const asking = (limits: Readonly<Record<string, number>>): unknown => {
    const spec = structuredClone(SPEC) as { data: Record<string, { limit?: number }> };
    for (const [id, limit] of Object.entries(limits)) spec.data[id]!.limit = limit;
    return spec;
  };
  const LIMITED = asking({ week: 5, nodes: 4, edges: 3, items: 3, deps: 2 });
  const limited = (data: ViewData): JSX.Element => (
    <RenderView spec={LIMITED} data={data} author="the coordinator" timeShow="absolute" />
  );
  const shown = (block: HTMLElement): string | undefined =>
    block.querySelector(".orrery-agentui__shown")?.textContent ?? undefined;
  const canvas = (block: HTMLElement): string => within(block).getByRole("listbox").getAttribute("aria-label") ?? "";

  it("is a spec the validator takes, and the budget counts a graph's nodes and edges together", () => {
    const validation = validateUiSpec(LIMITED);
    if (!validation.ok) throw new Error(JSON.stringify(validation.issues));
    const { spec } = validation;
    const drawn = Object.fromEntries([...uiNodes(spec)].map(({ node }) => [node.id, uiNodeDrawnRows(node, spec.data)]));
    expect(drawn).toMatchObject({ "week-bars": 5, "week-table": 5, "release-flow": 7, "plan-graph": 5 });
  });

  it("draws no more buckets than the binding asked for, and says it is not all of them", () => {
    /* The fixture's answer holds seven days for a binding that now asks for five. */
    const { container } = render(limited(LIVE));
    expect(within(node(container, "week-bars")).getAllByRole("option")).toHaveLength(5);
    expect(shown(node(container, "week-bars"))).toMatch(/^Showing the first 5.rows\.$/);
    expect(within(node(container, "week-table")).getAllByRole("row")).toHaveLength(1 + 5);
    expect(shown(node(container, "week-table"))).toMatch(/^Showing 5.of.7.rows\.$/);
  });

  it("draws a graph's nodes first and of its edges what the budget has left, and says so", () => {
    /* Six nodes and six edges came where four and three were asked for: seven rows, and no more. */
    const { container } = render(limited(LIVE));
    expect(canvas(node(container, "release-flow"))).toMatch(/^Release workflow, 6.nodes · 1.edge$/);
    expect(node(container, "release-flow").querySelectorAll("path.orrery-edge")).toHaveLength(1);
    expect(shown(node(container, "release-flow"))).toMatch(/^Showing the first 6.rows\.$/);
    /* Four items and four dependencies where three and two were asked for: five rows. */
    const plan = node(container, "plan-graph");
    expect(within(plan).getAllByRole("option")).toHaveLength(4);
    fireEvent.click(within(plan).getByRole("button", { name: "Show as a table" }));
    const waits = within(within(plan).getByRole("table"))
      .getAllByRole("row")
      .slice(1)
      .map((row) => within(row).getAllByRole("cell")[2]!.textContent);
    expect(waits.filter((cell) => cell?.includes("none") !== true)).toHaveLength(1);
    expect(shown(plan)).toMatch(/^Showing the first 4.rows\.$/);
  });

  it("stops at the nodes when they alone are more than the graph asked for", () => {
    const wire = structuredClone(WIRE);
    const one = wire["nodes"]!.rows!.items[1]!;
    wire["nodes"]!.rows!.items = Array.from({ length: 40 }, (_, at) => ({ ...one, node: `n${at}` }));
    wire["nodes"]!.rows!.total = 40;
    const { container } = render(limited(answered(wire)));
    expect(canvas(node(container, "release-flow"))).toMatch(/^Release workflow, 7.nodes · 0.edges$/);
    expect(shown(node(container, "release-flow"))).toMatch(/^Showing 7.of.40.rows\.$/);
  });

  it("draws an answer inside what was asked for whole, and says nothing of it", () => {
    const wire = structuredClone(WIRE);
    for (const [id, most] of Object.entries({ week: 5, nodes: 4, edges: 3, items: 3, deps: 2 })) {
      const rows = wire[id]!.rows!;
      rows.items = rows.items.slice(0, most);
      rows.total = rows.items.length;
    }
    const { container } = render(limited(answered(wire)));
    expect(within(node(container, "week-bars")).getAllByRole("option")).toHaveLength(5);
    expect(within(node(container, "release-flow")).getAllByRole("option")).toHaveLength(4);
    expect(node(container, "release-flow").querySelectorAll("path.orrery-edge")).toHaveLength(3);
    expect(within(node(container, "plan-graph")).getAllByRole("option")).toHaveLength(3);
    for (const id of ["week-bars", "week-table", "release-flow", "plan-graph"]) {
      expect(shown(node(container, id)), id).toBeUndefined();
    }
  });
});

describe("strings from a spec and from data, in the 1.1 kinds", () => {
  const HOSTILE = '<img src=x onerror="alert(1)"><script>alert(1)</script>';
  const DRAWING =
    "a, img, picture, video, audio, source, iframe, object, embed, script, link, style, form, input, [href], [src], [srcset], [action], [onclick], [onerror], [onload]";

  it("are text: a label, a noun, an empty line, a node's id, type and name, an item's name", () => {
    const spec = structuredClone(SPEC) as { root: { children: { children: Record<string, unknown>[] }[] } };
    for (const section of spec.root.children) {
      for (const block of section.children ?? []) {
        if ("label" in block) block["label"] = HOSTILE;
        if ("empty" in block) block["empty"] = HOSTILE;
        if ("noun" in block) block["noun"] = "<b>";
      }
    }
    const wire = structuredClone(WIRE);
    wire["nodes"]!.rows!.items[1] = { node: HOSTILE, type: HOSTILE, name: HOSTILE };
    wire["edges"]!.rows!.items.push({ from: "start", to: HOSTILE });
    wire["steps"]!.rows!.items.push({ nodeId: HOSTILE, status: HOSTILE });
    wire["items"]!.rows!.items[0]!["slug"] = HOSTILE;
    wire["items"]!.rows!.items[1]!["item"] = { id: HOSTILE, name: HOSTILE };
    wire["deps"]!.rows!.items[0]!["type"] = HOSTILE;
    wire["deps"]!.rows!.items[0]!["state"] = HOSTILE;
    wire["week"]!.rows!.items[0]!["succeeded"] = HOSTILE;
    const onOpen = vi.fn();
    const { container } = render(
      <RenderView spec={spec} data={answered(wire)} author="the coordinator" timeShow="absolute" onOpen={onOpen} />,
    );
    expect(container.querySelector("[data-placeholder], .orrery-state--error")).toBeNull();
    for (const toggle of within(container).getAllByRole("button", { name: "Show as a table" })) fireEvent.click(toggle);
    for (const option of within(container).getAllByRole("option")) fireEvent.click(option);
    expect(container.querySelector(DRAWING)).toBeNull();
    expect(container.querySelector("b")).toBeNull();
    expect(container.textContent).toContain(HOSTILE);
    for (const element of container.querySelectorAll("*")) {
      expect(element.getAttribute("class") ?? "").not.toContain("<");
      expect(element.getAttribute("style") ?? "").not.toContain("<");
      expect(element.getAttribute("id") ?? "").not.toContain("<");
    }
    /* Every drawing is the app's own: hidden from the tree and holding only geometry. */
    for (const drawing of container.querySelectorAll("svg")) {
      expect(drawing.getAttribute("aria-hidden")).toBe("true");
      expect(drawing.querySelector("text, a, image, use, foreignObject, script, style")).toBeNull();
    }
    expect(onOpen).not.toHaveBeenCalled();
  });
});

describe("the graph figure, as a primitive", () => {
  it("maps each run status to the minimap tone the workflow canvas gives it", () => {
    expect(
      (["running", "waiting", "blocked", "held", "failed", "cancelled", "succeeded", "stale"] as const).map(runTone),
    ).toEqual(["running", "waiting", "waiting", "waiting", "failed", "failed", "strong", "strong"]);
  });

  it("draws a graph with nothing selected, no caption and no way to open, and fits a measured window", () => {
    const { container } = render(
      <GraphFigure
        label="Two nodes"
        nodes={[{ id: "a" }, { id: "b", tone: "failed" }]}
        edges={[{ from: "a", to: "b" }]}
        roots={["a", "missing"]}
        renderNode={(one, box) => (
          <div id={box.domId} role="option" aria-selected={box.selected} onClick={box.select}>
            {one.id}
          </div>
        )}
        readout={(one) => <span data-read>{one.id}</span>}
        table={{ columns: [{ key: "id", label: "Node" }], rows: [] }}
        measure={() => ({ width: 320, height: 200 })}
      />,
    );
    const figure = within(container);
    expect(container.querySelector(".orrery-viewgraph__label")).toBeNull();
    expect(container.querySelector("[data-read]")).toBeNull();
    const canvas = figure.getByRole("listbox");
    fireEvent.keyDown(canvas, { key: "Enter" });
    fireEvent.keyDown(canvas, { key: "ArrowDown" });
    fireEvent.keyDown(canvas, { key: "Enter" });
    expect(container.querySelector("[data-read]")!.textContent).toBe("a");
    /* An arrow with nowhere to go leaves the selection where it is. */
    fireEvent.keyDown(canvas, { key: "ArrowUp" });
    expect(container.querySelector("[data-read]")!.textContent).toBe("a");
    fireEvent.click(figure.getByRole("button", { name: "Show the minimap" }));
    expect(container.querySelector(".orrery-graphmap")).not.toBeNull();
  });
});
