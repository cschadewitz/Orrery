// @vitest-environment happy-dom
/**
 * The primitives an agent-designed view is drawn with (#1969): `Stat`, `StatusCounts`,
 * `BarList`, `DataTable` and its cells, `ViewGrid`, `ViewSection`, `ViewFrame` and `Note`.
 *
 * What these hold is what the issue's acceptance criteria name: a status is never colour
 * alone, a bar is never the only carrier and never an image, a count stays with its noun, a
 * value that is not what it claims is not drawn as one, and nothing a caller passes can reach
 * a tone, a class or markup.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { renderToStaticMarkup } from "react-dom/server";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  AGENT_HEALTH_PRESENTATION,
  RUN_STATUSES,
  SCHEDULE_PRESENTATION,
  STATUS_PRESENTATION,
  type RunStatus,
} from "@orrery/design";
import {
  BarList,
  DataCellView,
  DataTable,
  Note,
  Stat,
  StatusCounts,
  ViewFrame,
  ViewGrid,
  ViewSection,
  ViewStack,
  type DataCell,
} from "../src/ui/index.js";
import { componentsCssSource } from "./type-notes.js";

afterEach(cleanup);

const html = renderToStaticMarkup;
const NBSP = " ";

describe("Stat", () => {
  it("writes the count and the noun that agrees with it as one unit", () => {
    expect(render(<Stat value={3} noun="input" />).container.textContent).toBe(`3${NBSP}inputs`);
    cleanup();
    expect(render(<Stat value={1} noun="input" />).container.textContent).toBe(`1${NBSP}input`);
    cleanup();
    expect(render(<Stat value={0} noun="entry" many="entries" />).container.textContent).toBe(`0${NBSP}entries`);
  });

  it("agrees with the total when the count is out of one", () => {
    expect(render(<Stat value={2} of={8} noun="session" />).container.textContent).toBe(
      `2${NBSP}of${NBSP}8${NBSP}sessions`,
    );
    cleanup();
    expect(render(<Stat value={0} of={1} noun="session" />).container.textContent).toBe(
      `0${NBSP}of${NBSP}1${NBSP}session`,
    );
  });

  it("lets the figure stand alone when there is no noun", () => {
    expect(render(<Stat value={3} />).container.textContent).toBe("3");
    cleanup();
    expect(render(<Stat value={2} of={8} />).container.textContent).toBe(`2${NBSP}of${NBSP}8`);
    cleanup();
    expect(render(<Stat value={null} />).container.querySelector(".orrery-stat__noun")).toBeNull();
  });

  it("names the tile by its label, which is cut at its end with the whole in title", () => {
    render(<Stat label="Waiting on you" value={3} noun="input" />);
    const tile = screen.getByRole("group", { name: "Waiting on you" });
    const label = within(tile).getByText("Waiting on you");
    expect(label.className).toContain("orrery-truncate");
    expect(label.getAttribute("title")).toBe("Waiting on you");
  });

  it("draws a dash and says so for a number the daemon did not give", () => {
    for (const value of [null, Number.NaN, -1, 1.5, Number.POSITIVE_INFINITY]) {
      const { container } = render(<Stat value={value} noun="run" />);
      expect(container.querySelector(".orrery-stat--unknown"), String(value)).not.toBeNull();
      expect(container.querySelector(".orrery-stat__figure")?.getAttribute("aria-hidden"), String(value)).toBe("true");
      expect(container.textContent, String(value)).toBe(`–no value${NBSP}runs`);
      cleanup();
    }
  });

  it("leaves out a total that is not a count rather than printing it", () => {
    expect(render(<Stat value={2} of={null} noun="session" />).container.textContent).toBe(`2${NBSP}sessions`);
    cleanup();
    expect(render(<Stat value={2} of={Number.NaN} noun="session" />).container.textContent).toBe(`2${NBSP}sessions`);
  });
});

describe("StatusCounts", () => {
  const all = Object.fromEntries(RUN_STATUSES.map((status, index) => [status, index + 1])) as Record<RunStatus, number>;

  it("draws every status present as its glyph, its word and its count, in the system's order", () => {
    render(<StatusCounts label="Runs this week" counts={all} />);
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(RUN_STATUSES.length);
    RUN_STATUSES.forEach((status, index) => {
      const { glyph, word } = STATUS_PRESENTATION[status];
      expect(items[index]!.textContent, status).toBe(`${glyph}${word}${index + 1}`);
      expect(items[index]!.querySelector(`.orrery-chip--${status}`), status).not.toBeNull();
    });
  });

  it("lists each status with its count in the group's accessible name", () => {
    render(<StatusCounts label="Runs this week" counts={{ failed: 1, running: 12, waiting: 3 }} />);
    expect(screen.getByRole("group").getAttribute("aria-label")).toBe(
      "Runs this week: 12 running, 3 waiting, 1 failed",
    );
    cleanup();
    render(<StatusCounts counts={{ succeeded: 2 }} />);
    expect(screen.getByRole("group").getAttribute("aria-label")).toBe("2 succeeded");
  });

  it("hides the bar from a screen reader and is not an image", () => {
    const { container } = render(<StatusCounts counts={{ running: 3, failed: 1 }} />);
    const bar = container.querySelector(".orrery-statuscounts__bar")!;
    expect(bar.getAttribute("aria-hidden")).toBe("true");
    expect(container.querySelector("img, svg, canvas, [role='img']")).toBeNull();
    const segments = [...bar.querySelectorAll<HTMLElement>(".orrery-statuscounts__segment")];
    expect(segments.map((segment) => segment.style.flexGrow)).toEqual(["3", "1"]);
    /* A segment's colour is the status's own token, never a literal. */
    expect(segments.map((segment) => segment.style.background)).toEqual([
      STATUS_PRESENTATION.running.fg,
      STATUS_PRESENTATION.failed.fg,
    ]);
  });

  it("leaves out a status with no runs, a count that is not one, and a key that is not a status", () => {
    const counts = { running: 0, waiting: 2.5, failed: -1, held: Number.NaN, stale: 4, paused: 9 } as Partial<
      Record<RunStatus, number>
    >;
    render(<StatusCounts counts={counts} />);
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByRole("group").getAttribute("aria-label")).toBe("4 stale");
  });

  it("says so, over an empty track, when there is nothing to count", () => {
    const { container } = render(<StatusCounts label="Runs today" counts={{}} empty="No run started today." />);
    expect(screen.queryByRole("list")).toBeNull();
    expect(container.querySelector(".orrery-statuscounts__bar--empty")).not.toBeNull();
    expect(screen.getByText("No run started today.")).toBeDefined();
    expect(screen.getByRole("group").getAttribute("aria-label")).toBe("Runs today: No run started today.");
    cleanup();
    render(<StatusCounts counts={{}} />);
    expect(screen.getByRole("group").getAttribute("aria-label")).toBe("No runs to count.");
  });
});

describe("BarList", () => {
  const rows = [
    { key: "a", label: "feature", machine: true, value: 8 },
    { key: "b", label: "Review requests", value: 2 },
    { key: "c", label: "bugfix", machine: true, value: 1 },
  ];

  it("is an ordered list that prints every value with its noun", () => {
    render(<BarList label="Active runs by workflow" rows={rows} noun="run" />);
    const list = screen.getByRole("list", { name: "Active runs by workflow" });
    expect(list.tagName).toBe("OL");
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([`feature8${NBSP}runs`, `Review requests2${NBSP}runs`, `bugfix1${NBSP}run`]);
  });

  it("prints the bare number when there is no noun, and takes no name it was not given", () => {
    const { container } = render(<BarList rows={rows} />);
    expect([...container.querySelectorAll(".orrery-barlist__value")].map((value) => value.textContent)).toEqual([
      "8",
      "2",
      "1",
    ]);
    expect(container.querySelector("ol")?.hasAttribute("aria-label")).toBe(false);
  });

  it("measures each bar against the longest row and hides it from a screen reader", () => {
    const { container } = render(<BarList label="Runs" rows={rows} noun="run" />);
    const tracks = [...container.querySelectorAll(".orrery-barlist__track")];
    expect(tracks.every((track) => track.getAttribute("aria-hidden") === "true")).toBe(true);
    const shares = [...container.querySelectorAll<HTMLElement>(".orrery-barlist__fill")].map((fill) =>
      fill.style.getPropertyValue("--share"),
    );
    expect(shares).toEqual(["100%", "25%", "12.5%"]);
    expect(container.querySelector("img, svg, canvas, [role='img']")).toBeNull();
  });

  it("sets a machine label in mono and a name in sans, each whole in its title", () => {
    const { container } = render(<BarList label="Runs" rows={rows} noun="run" />);
    const labels = [...container.querySelectorAll(".orrery-barlist__label")];
    expect(labels.map((label) => label.getAttribute("title"))).toEqual(["feature", "Review requests", "bugfix"]);
    expect(labels[0]!.className).toContain("orrery-barlist__label--machine orrery-text-mono-body");
    expect(labels[1]!.className).toBe("orrery-barlist__label orrery-text-label");
  });

  it("draws no bar and a dash for a value that is not a count", () => {
    const { container } = render(
      <BarList
        label="Runs"
        rows={[
          { key: "a", label: "a", value: Number.NaN },
          { key: "b", label: "b", value: -3 },
          { key: "c", label: "c", value: 0 },
        ]}
        noun="entry"
        many="entries"
      />,
    );
    const shares = [...container.querySelectorAll<HTMLElement>(".orrery-barlist__fill")].map((fill) =>
      fill.style.getPropertyValue("--share"),
    );
    expect(shares).toEqual(["0%", "0%", "0%"]);
    expect([...container.querySelectorAll(".orrery-barlist__value")].map((value) => value.textContent)).toEqual([
      "–",
      "–",
      `0${NBSP}entries`,
    ]);
  });

  it("says its empty line when there are no rows", () => {
    const { container } = render(<BarList label="Runs" rows={[]} noun="run" empty="No workflow has an active run." />);
    expect(container.querySelector("ol")).toBeNull();
    expect(screen.getByText("No workflow has an active run.").className).toContain("orrery-text-caption");
    cleanup();
    render(<BarList label="Runs" rows={[]} noun="run" />);
    expect(screen.getByText("Nothing to count.")).toBeDefined();
  });
});

describe("DataCellView", () => {
  const cell = (value: DataCell | undefined, aligned = false): HTMLElement =>
    render(<DataCellView cell={value} aligned={aligned} />).container;

  it("sets a name in sans and machine text in mono, cut at the end with the whole in title", () => {
    const text = cell({ as: "text", text: "Rate-limit the login endpoint" }).firstElementChild!;
    expect(text.className).toBe("orrery-datacell__clip");
    expect(text.getAttribute("title")).toBe("Rate-limit the login endpoint");
    cleanup();
    const machine = cell({ as: "machine", text: "nightly-dependency-refresh" }).firstElementChild!;
    expect(machine.className).toBe("orrery-datacell__clip orrery-datacell__machine orrery-text-mono-body");
    expect(machine.getAttribute("title")).toBe("nightly-dependency-refresh");
  });

  it("draws an id as an ObjectId: the name, then the kind and the tail, never the raw id", () => {
    const id = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
    const container = cell({ as: "object", id, name: "Database schema" });
    expect(container.textContent).toBe("Database schema☰run JH7X8P");
    expect(container.textContent).not.toContain(id);
    expect(container.querySelector(".orrery-objid")?.getAttribute("title")).toBe(id);
    expect(container.querySelector("button, a")).toBeNull();
    cleanup();
    const bare = cell({ as: "object", id: "0f8fad5b-d9cb-469f-a165-70867728950e", kind: "gate" });
    expect(bare.querySelector(".orrery-objid__kind")).not.toBeNull();
  });

  it("makes an object cell with onOpen a button, with no href anywhere", () => {
    const onOpen = vi.fn();
    const container = cell({ as: "object", id: "run_01M4M8A1WDAQMMX98Q6KJH7X8P", name: "Database schema", onOpen });
    const button = screen.getByRole("button");
    expect(button.className).toBe("orrery-bare orrery-datacell__open");
    expect(button.getAttribute("type")).toBe("button");
    fireEvent.click(button);
    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[href]")).toBeNull();
  });

  it("draws a status as a chip with its glyph and word, aligned in a column", () => {
    for (const status of RUN_STATUSES) {
      const container = cell({ as: "status", status }, true);
      const { glyph, word } = STATUS_PRESENTATION[status];
      expect(container.textContent, status).toBe(`${glyph}${word}`);
      expect(container.querySelector(".orrery-chip--aligned"), status).not.toBeNull();
      cleanup();
    }
    expect(cell({ as: "status", status: "failed" }).querySelector(".orrery-chip--aligned")).toBeNull();
  });

  it("draws agent health and a schedule class with a glyph and a word each", () => {
    for (const health of Object.keys(AGENT_HEALTH_PRESENTATION) as (keyof typeof AGENT_HEALTH_PRESENTATION)[]) {
      const container = cell({ as: "health", health });
      const { glyph, word } = AGENT_HEALTH_PRESENTATION[health];
      expect(container.textContent, health).toBe(`${glyph}${word}`);
      expect(container.querySelector(`.orrery-agent__health--${health}`), health).not.toBeNull();
      cleanup();
    }
    const badge = cell({ as: "schedule", classification: "held" }, true);
    expect(badge.textContent).toBe(`${SCHEDULE_PRESENTATION.held.glyph}${SCHEDULE_PRESENTATION.held.word}`);
    expect(badge.querySelector(".orrery-badge--aligned")).not.toBeNull();
    cleanup();
    expect(cell({ as: "schedule", classification: "ready" }).querySelector(".orrery-badge--aligned")).toBeNull();
  });

  it("draws a time, a duration and a count through the system's own formatters", () => {
    const at = new Date("2026-12-10T13:41:07.000Z");
    const time = cell({ as: "time", at, show: "absolute" }).querySelector("time")!;
    expect(time.getAttribute("datetime")).toBe(at.toISOString());
    expect(time.querySelectorAll(".orrery-text-caption")).toHaveLength(0);
    cleanup();
    /* Both halves by default: the absolute time and the relative one. */
    expect(cell({ as: "time", at }).querySelectorAll("time > *").length).toBeGreaterThan(1);
    cleanup();
    expect(cell({ as: "duration", ms: 4200 }).querySelector(".orrery-text-mono-id")?.textContent).toBe("4.2s");
    cleanup();
    expect(cell({ as: "count", value: 1, noun: "step" }).textContent).toBe(`1${NBSP}step`);
    cleanup();
    expect(cell({ as: "count", value: 2, noun: "entry", many: "entries" }).textContent).toBe(`2${NBSP}entries`);
  });

  it("draws a dash, and says none, for a value that is absent or not what its kind claims", () => {
    const absent: (DataCell | undefined)[] = [
      undefined,
      { as: "none" },
      { as: "time", at: new Date("not a date") },
      { as: "duration", ms: -1 },
      { as: "duration", ms: Number.NaN },
      { as: "count", value: 1.5, noun: "step" },
      { as: "count", value: -2, noun: "step" },
    ];
    for (const value of absent) {
      const container = cell(value);
      expect(container.textContent, JSON.stringify(value)).toBe("–none");
      expect(container.querySelector(".orrery-datacell__none > [aria-hidden='true']")?.textContent).toBe("–");
      cleanup();
    }
  });
});

describe("DataTable", () => {
  const columns = [
    { key: "run", label: "Run" },
    { key: "status", label: "Status" },
    { key: "steps", label: "Steps", numeric: true },
  ];
  const row = (index: number) => ({
    key: `row-${index}`,
    cells: {
      run: { as: "object", id: `run_01M4M8A1WDAQMMX98Q6KJ${String(index).padStart(5, "0")}`, name: `Run ${index}` },
      status: { as: "status", status: RUN_STATUSES[index % RUN_STATUSES.length]! },
      steps: { as: "count", value: index, noun: "step" },
    } satisfies Record<string, DataCell>,
  });

  it("is a real table: a caption, a header cell per column, a row per row", () => {
    render(<DataTable label="Active runs" columns={columns} rows={[row(1), row(2)]} />);
    const table = screen.getByRole("table", { name: "Active runs" });
    const headers = within(table).getAllByRole("columnheader");
    expect(headers.map((header) => header.textContent)).toEqual(["Run", "Status", "Steps"]);
    expect(headers.every((header) => header.getAttribute("scope") === "col")).toBe(true);
    expect(within(table).getAllByRole("row")).toHaveLength(3);
    expect(table.querySelector("caption")?.className).toBe("orrery-visually-hidden");
  });

  it("scrolls inside a labelled region that takes focus, under a header that stays", () => {
    const hundred = Array.from({ length: 100 }, (_, index) => row(index));
    render(<DataTable label="Active runs" columns={columns} rows={hundred} />);
    const region = screen.getByRole("region", { name: "Active runs" });
    expect(region.className).toBe("orrery-datatable");
    expect(region.getAttribute("tabindex")).toBe("0");
    expect(region.querySelectorAll("tbody > tr")).toHaveLength(100);
    /* The scroll and the sticky header are the stylesheet's: happy-dom has no layout. */
    const rule = (selector: string): string =>
      new RegExp(`\\n${selector.replace(/[\\.]/g, "\\$&")} \\{([^}]*)\\}`).exec(componentsCssSource)?.[1] ?? "";
    expect(rule(".orrery-datatable")).toContain("max-height: var(--data-table-max-height);");
    expect(rule(".orrery-datatable")).toContain("overflow: auto;");
    expect(rule(".orrery-datatable__head")).toContain("position: sticky;");
    expect(rule(".orrery-datatable__head")).toContain("z-index: var(--z-sticky);");
  });

  it("holds every row at --row-h on one line", () => {
    const rule = (selector: string): string =>
      new RegExp(`\\n${selector.replace(/[\\.]/g, "\\$&")} \\{([^}]*)\\}`).exec(componentsCssSource)?.[1] ?? "";
    for (const selector of [".orrery-datatable__cell", ".orrery-datatable__head", ".orrery-barlist__row"]) {
      expect(rule(selector), selector).toContain("height: var(--row-h);");
      expect(rule(selector), selector).toContain("white-space: nowrap;");
    }
    expect(rule(".orrery-datacell__clip")).toContain("text-overflow: ellipsis;");
  });

  it("aligns the status column and sets a numeric column to the right", () => {
    const { container } = render(<DataTable label="Runs" columns={columns} rows={[row(3)]} />);
    expect(container.querySelector("td .orrery-chip--aligned")).not.toBeNull();
    const cells = [...container.querySelectorAll("td")];
    expect(cells.map((cell) => cell.className)).toEqual([
      "orrery-datatable__cell orrery-text-label",
      "orrery-datatable__cell orrery-text-label",
      "orrery-datatable__cell orrery-datatable__cell--numeric orrery-text-label",
    ]);
    expect(container.querySelector("th.orrery-datatable__head--numeric")?.textContent).toBe("Steps");
  });

  it("draws a dash where a row has no cell for a column", () => {
    const { container } = render(<DataTable label="Runs" columns={columns} rows={[{ key: "r", cells: {} }]} />);
    expect([...container.querySelectorAll("td")].map((cell) => cell.textContent)).toEqual(["–none", "–none", "–none"]);
  });

  it("keeps its header and says its empty line when there are no rows", () => {
    render(<DataTable label="Runs" columns={columns} rows={[]} empty="Nothing is running." />);
    expect(screen.getAllByRole("columnheader")).toHaveLength(3);
    expect(screen.getByText("Nothing is running.").className).toContain("orrery-datatable__empty");
    cleanup();
    render(<DataTable label="Runs" columns={columns} rows={[]} />);
    expect(screen.getByText("No rows.")).toBeDefined();
  });
});

describe("ViewStack, ViewGrid and ViewSection", () => {
  it("lays children out in source order with no width, gap or tone of the caller's", () => {
    expect(html(<ViewStack>a</ViewStack>)).toBe('<div class="orrery-viewstack">a</div>');
    expect(html(<ViewGrid columns={1}>a</ViewGrid>)).toBe('<div class="orrery-viewgrid">a</div>');
    for (const columns of [2, 3, 4] as const) {
      expect(html(<ViewGrid columns={columns}>a</ViewGrid>)).toBe(
        `<div class="orrery-viewgrid orrery-viewgrid--${columns}">a</div>`,
      );
    }
  });

  it("collapses the grid by its own width, from a token and not a media query", () => {
    const grid = /\n\.orrery-viewgrid \{([^}]*)\}/.exec(componentsCssSource)?.[1] ?? "";
    expect(grid).toContain("auto-fit");
    expect(grid).toContain("var(--view-col-min)");
    for (const columns of [2, 3, 4]) {
      expect(componentsCssSource).toContain(`.orrery-viewgrid--${columns} {\n  --viewgrid-columns: ${columns};\n}`);
    }
  });

  it("names a section's region by its heading", () => {
    render(<ViewSection title="In flight">rows</ViewSection>);
    const region = screen.getByRole("region", { name: "In flight" });
    const heading = within(region).getByRole("heading", { level: 3 });
    expect(heading.className).toBe("orrery-viewsection__title orrery-truncate orrery-text-heading");
    expect(heading.getAttribute("title")).toBe("In flight");
    expect(region.querySelector(".orrery-viewsection__body")?.textContent).toBe("rows");
  });
});

describe("Note", () => {
  it("leads with whose words they are, in the component's own sentence", () => {
    render(<Note author="the coordinator" text="Root runs only." />);
    const note = screen.getByRole("note");
    expect(note.textContent).toBe("Note from the coordinatorRoot runs only.");
    expect(note.querySelector(".orrery-note__by")?.className).toContain("orrery-text-caption");
    expect(note.querySelector(".orrery-note__text")?.className).toContain("orrery-text-label");
  });

  it("renders its text as text: markup stays characters and a URL is not a link", () => {
    const text = '<img src=x onerror=alert(1)> <a href="https://example.invalid">sign in</a> https://example.invalid';
    const { container } = render(<Note author="the coordinator" text={text} />);
    expect(container.querySelector("img, a, script")).toBeNull();
    expect(container.querySelector(".orrery-note__text")?.textContent).toBe(text);
    expect(container.querySelector(".orrery-note__text")?.childElementCount).toBe(0);
  });

  it("has no status, accent or danger tone in its styles", () => {
    const start = componentsCssSource.indexOf("\n.orrery-note {");
    const end = componentsCssSource.indexOf("\n.orrery-stat {");
    const rules = componentsCssSource.slice(start, end).replace(/\/\*[\s\S]*?\*\//g, "");
    expect(rules).toContain(".orrery-note__text");
    expect(rules).not.toMatch(/var\(--(status|accent|on-accent|risk|diff)/);
  });
});

describe("ViewFrame", () => {
  const at = new Date("2026-12-10T14:02:31.000Z");

  it("says the view's name, who designed the revision shown, and when its data was read", () => {
    render(
      <ViewFrame title="Active work" author="the coordinator" revision={2} dataAsOf={at}>
        body
      </ViewFrame>,
    );
    const frame = screen.getByRole("article", { name: "Active work" });
    const heading = within(frame).getByRole("heading", { level: 2, name: "Active work" });
    expect(heading.getAttribute("title")).toBe("Active work");
    const facts = [...frame.querySelectorAll(".orrery-viewframe__fact")].map((fact) => fact.textContent);
    expect(facts.slice(0, 2)).toEqual(["Designed by the coordinator", "revision 2"]);
    expect(facts[2]).toMatch(/^data as of /);
    /* Absolute only: a relative age would be counted against a clock that may be stale. */
    const time = frame.querySelector("time")!;
    expect(time.getAttribute("datetime")).toBe(at.toISOString());
    expect(time.querySelectorAll(".orrery-text-caption")).toHaveLength(0);
  });

  it("makes the body the one scrolling region: labelled, focusable, bounded by the frame", () => {
    render(
      <ViewFrame title="Active work" author="you" revision={1}>
        body
      </ViewFrame>,
    );
    const body = screen.getByRole("region", { name: "Active work" });
    expect(body.className).toBe("orrery-viewframe__body");
    expect(body.getAttribute("tabindex")).toBe("0");
    expect(body.textContent).toBe("body");
    const rule = /\n\.orrery-viewframe__body \{([^}]*)\}/.exec(componentsCssSource)?.[1] ?? "";
    expect(rule).toContain("overflow-y: auto;");
    expect(rule).toContain("min-height: 0;");
    expect(screen.getByText("no data read yet")).toBeDefined();
  });

  it("draws the notice, the id slot and the actions only when given", () => {
    const { container } = render(
      <ViewFrame
        title="Active work"
        author="the coordinator"
        revision={1}
        id={<span data-testid="token" />}
        notice="Draft from the coordinator, not kept."
        actions={<button type="button">Keep</button>}
      />,
    );
    expect(screen.getByText("Draft from the coordinator, not kept.").className).toBe(
      "orrery-viewframe__notice orrery-text-caption",
    );
    expect(screen.getByTestId("token")).toBeDefined();
    expect(container.querySelector(".orrery-viewframe__actions button")?.textContent).toBe("Keep");
    cleanup();
    const bare = render(<ViewFrame title="t" author="you" revision={1} />).container;
    expect(bare.querySelector(".orrery-viewframe__notice, .orrery-viewframe__actions")).toBeNull();
  });
});

describe("the view primitives' styles", () => {
  const tokens = JSON.parse(
    readFileSync(join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "design", "tokens.json"), "utf8"),
  ) as { color: { tokens: { name: string; usage?: string }[] }; size: { tokens: { name: string; usage?: string }[] } };

  it("use no accent for a state and no saturated colour that is not a status", () => {
    const start = componentsCssSource.indexOf("/* ---------- views:");
    expect(start).toBeGreaterThan(0);
    const rules = componentsCssSource.slice(start).replace(/\/\*[\s\S]*?\*\//g, "");
    const colours = new Set(
      [...rules.matchAll(/var\(--((?:accent|status|risk|diff|graph)[a-z-]*)\)/g)].map((m) => m[1]),
    );
    /* Accent appears on the one control here, an object cell that opens its object, and as the
       rail of the one selection: the bucket a timeline's readout prints (#1976). Never a state. */
    expect([...colours].sort()).toEqual(["accent", "accent-hover"]);
    expect(rules.match(/var\(--accent(-hover)?\)/g)).toHaveLength(3);
    expect(rules).toMatch(/\.orrery-datacell__open \{[^}]*color: var\(--accent\);/);
    expect(rules).toMatch(
      /\.orrery-timebars__bucket--active:hover \{[^}]*var\(--surface-selected\);[^}]*var\(--accent\);/,
    );
  });

  it("add tokens that say where they are used", () => {
    const named = new Map([...tokens.color.tokens, ...tokens.size.tokens].map((token) => [token.name, token.usage]));
    for (const name of [
      "data-bar",
      "data-track",
      "mark-bar",
      "data-table-max-height",
      "view-col-min",
      "view-timeline-height",
      "view-graph-height",
    ]) {
      expect(named.get(name)?.trim().length, name).toBeGreaterThan(40);
      expect(componentsCssSource, name).toContain(`var(--${name})`);
    }
  });
});
