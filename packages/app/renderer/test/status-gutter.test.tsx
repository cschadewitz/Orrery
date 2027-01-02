// @vitest-environment happy-dom
/**
 * The status gutter of a list with more marks than it has room for (#2774), on each surface that has
 * one: the run tree, the timeline and the Plan schedule. Every marked row can be chosen, by pointer and
 * by keyboard, through targets of at least the size of a control. `list-window.test.ts` has the
 * arithmetic; `layout.spec.ts` the real pixels.
 */
import type { JSX } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { PlanItemView } from "@orrery/protocol";
import { ScheduleTable, scheduleRowId } from "../src/plan/schedule-table.js";
import { RunTree, type RunTreeProps } from "../src/runs/tree/run-tree.js";
import { ALL_KINDS, Timeline } from "../src/runs/timeline/timeline.js";
import { timelineRowId } from "../src/runs/timeline/timeline-entries.js";
import { PLAN_ITEMS } from "./fixtures-plan.js";
import { harness, installBridge } from "./harness.js";

const ROW = 32;
const HIT = 24;
const GUTTER = 300;
const none = (): void => {};

interface Surface {
  /** The list's name. */
  name: string;
  noun: string;
  /** `count` rows, of which those that `marked` says are failed or waiting, in turns. */
  draw: (count: number, marked: (index: number) => boolean) => JSX.Element;
  rowId: (index: number) => string;
}
const status = (index: number): "failed" | "waiting" => (index % 2 === 0 ? "failed" : "waiting");

const SURFACES: Surface[] = [
  {
    name: "Run tree",
    noun: "rows",
    draw: (count, marked) => (
      <RunTree
        tree={
          {
            rows: Array.from({ length: count }, (_, n) => ({
              key: `run-${n}`,
              kind: "run",
              level: 0,
              indent: 0,
              ancestors: [],
              name: "The same name",
              status: marked(n) ? status(n) : "succeeded",
              runId: `run-${n}`,
              hasChildren: false,
              expanded: false,
            })),
          } as unknown as RunTreeProps["tree"]
        }
        selectedRunId={undefined}
        selectedStepRunId={undefined}
        onSelect={none}
        onOpen={none}
        live={false}
      />
    ),
    rowId: (index) => `tree-row-run-${index}`,
  },
  {
    name: "Event timeline",
    noun: "events",
    draw: (count, marked) => (
      <Timeline
        state={{
          phase: "ready",
          entries: Array.from({ length: count }, (_, n) => ({
            seq: n,
            fromSeq: n,
            at: "2026-03-01T09:01:00.000Z",
            kind: "step.ended",
            summary: "The same step",
            count: 1,
            ...(marked(n) ? { status: status(n) } : {}),
          })),
          lastSeq: count - 1,
          hasEarlier: false,
          loadingEarlier: false,
        }}
        currentStep={undefined}
        selectedSeq={undefined}
        onSelect={none}
        loadEarlier={none}
        onRetry={none}
        listRef={null}
        kind={ALL_KINDS}
        onKind={none}
        follow={false}
        onHold={none}
      />
    ),
    rowId: timelineRowId,
  },
  {
    name: "Schedule",
    noun: "work items",
    draw: (count, marked) => (
      <ScheduleTable
        items={Array.from({ length: count }, (_, n): PlanItemView => ({
          ...PLAN_ITEMS[0]!,
          id: `item-${n}`,
          slug: "the-same-slug",
          classification: marked(n) ? status(n) : "ready",
        }))}
        selectedId={undefined}
        onSelect={none}
        onExplain={none}
        explainFor={undefined}
        lines={undefined}
        explainError={undefined}
        onCloseExplanation={none}
        onOpenRun={none}
      />
    ),
    rowId: (index) => scheduleRowId(`item-${index}`),
  },
];

let cascade: HTMLStyleElement;
let clientHeight: PropertyDescriptor | undefined;
let dispose: () => void;

beforeEach(() => {
  installBridge();
  cascade = document.createElement("style");
  cascade.textContent = `.orrery-list__scroller { --row-h: ${ROW}px; } .orrery-minimap { --hit-min: ${HIT}px; }`;
  document.head.append(cascade);
  clientHeight = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "clientHeight");
  Object.defineProperty(window.HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList.contains("orrery-list__scroller") ? GUTTER : 0;
    },
  });
});
afterEach(() => {
  cleanup();
  dispose();
  cascade.remove();
  Reflect.deleteProperty(window.HTMLElement.prototype, "clientHeight");
  if (clientHeight) Object.defineProperty(window.HTMLElement.prototype, "clientHeight", clientHeight);
});

function show(surface: Surface, count: number, marked: (index: number) => boolean) {
  const h = harness();
  dispose = h.dispose;
  const view = render(<h.Providers>{surface.draw(count, marked)}</h.Providers>);
  return (next: number, which: (index: number) => boolean) =>
    view.rerender(<h.Providers>{surface.draw(next, which)}</h.Providers>);
}
const gutter = (surface: Surface) => within(screen.getByRole("group", { name: `${surface.name}, status gutter` }));
const targets = (surface: Surface) =>
  gutter(surface)
    .getAllByRole("button")
    .filter((button) => button.getAttribute("role") !== "menuitem");
const entries = () => screen.getAllByRole("menuitem");
const shown = (id: string): boolean => document.getElementById(id) !== null;

describe.each(SURFACES)("the status gutter of $name", (surface) => {
  it("goes straight to a row whose mark stands alone, the first and the last one too", () => {
    show(surface, 1000, (index) => [0, 500, 999].includes(index));
    expect(targets(surface)).toHaveLength(3);
    for (const [at, index] of [
      [1, 500],
      [2, 999],
      [0, 0],
    ] as const) {
      fireEvent.click(targets(surface)[at]!);
      expect(screen.queryByRole("menu")).toBeNull();
      expect(shown(surface.rowId(index)), `row ${index}`).toBe(true);
    }
  });

  it("offers each of a thousand marked rows once, in targets of the size of a control", () => {
    show(surface, 1000, () => true);
    const buttons = targets(surface);
    expect(buttons).toHaveLength(Math.floor(GUTTER / HIT));
    // A mark each, as ever.
    expect(document.querySelectorAll(".orrery-minimap__mark")).toHaveLength(1000);

    const rows = buttons.flatMap((button) => {
      fireEvent.click(button);
      const hints = entries().map((entry) => Number(/row (\d+)$/.exec(entry.textContent ?? "")?.[1]));
      expect(button.getAttribute("aria-label")).toBe(
        `${hints.length} ${surface.noun}, failed or waiting, rows ${hints[0]} to ${hints.at(-1)}`,
      );
      fireEvent.click(button);
      return hints;
    });
    expect(rows).toEqual(Array.from({ length: 1000 }, (_, index) => index + 1));
  });

  it("goes to exactly the row that is chosen, the first and the last one too", () => {
    show(surface, 1000, () => true);
    const last = targets(surface).length - 1;
    for (const [target, entry] of [
      [last, -1],
      [6, 40],
      [0, 0],
    ] as const) {
      fireEvent.click(targets(surface)[target]!);
      const item = entries().at(entry)!;
      const index = Number(/row (\d+)$/.exec(item.textContent ?? "")![1]) - 1;
      fireEvent.click(item);
      expect(screen.queryByRole("menu")).toBeNull();
      expect(shown(surface.rowId(index)), `row ${index}`).toBe(true);
    }
  });

  it("is used by keyboard alone: open, move, choose, and back on the target", () => {
    show(surface, 1000, () => true);
    const target = targets(surface).at(-1)!;
    target.focus();
    expect(target.getAttribute("aria-haspopup")).toBe("menu");
    // What a browser makes of Enter on a button.
    fireEvent.click(target);
    expect(document.activeElement).toBe(entries()[0]);
    const key = (name: string) => fireEvent.keyDown(document.activeElement!, { key: name, code: name });
    key("End");
    key("ArrowUp");
    expect(document.activeElement).toBe(entries().at(-2));
    key("Enter");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(shown(surface.rowId(998))).toBe(true);
    expect(document.activeElement).toBe(targets(surface).at(-1));
  });

  it("keeps an open menu as it is while rows arrive", () => {
    const redraw = show(surface, 100, (index) => index < 10);
    fireEvent.click(targets(surface)[0]!);
    const before = entries().map((entry) => entry.textContent);
    act(() => redraw(1000, () => true));
    expect(entries().map((entry) => entry.textContent)).toEqual(before);
    fireEvent.click(entries()[7]!);
    expect(shown(surface.rowId(7))).toBe(true);
    expect(targets(surface)).toHaveLength(Math.floor(GUTTER / HIT));
  });
});
