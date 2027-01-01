import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { RUN_STATUSES, SCHEDULE_CLASSES, STATE_VIEW_KINDS, THEMES } from "@orrery/design";
import { UI_COMPONENT_KINDS, type UiComponentKind } from "@orrery/protocol";
import { Preview } from "../src/preview/preview.js";
import { VALID_FIXTURES, ViewFixtures } from "../src/preview/view-fixtures.js";
import { ViewPrimitives } from "../src/preview/view-primitives.js";

/* The preview is the review surface for the rest of the milestone (#147), so it has to
   keep rendering even though nobody imports it from a screen. These assertions are about
   its completeness — every theme, every status, every state — not about how it looks. */
describe("the primitive preview", () => {
  const markup = renderToStaticMarkup(<Preview />);

  it("renders both themes side by side, as attributed subtrees", () => {
    for (const theme of THEMES) expect(markup).toContain(`data-theme="${theme}"`);
    expect(markup.match(/class="preview__theme /g)).toHaveLength(THEMES.length);
  });

  it("renders every status, schedule class and state view, in each theme", () => {
    for (const status of RUN_STATUSES) {
      expect(markup.match(new RegExp(`orrery-chip--${status}`, "g")), status).not.toBeNull();
    }
    for (const classification of SCHEDULE_CLASSES) {
      expect(markup, classification).toContain(`orrery-badge--${classification}`);
    }
    for (const kind of STATE_VIEW_KINDS) {
      expect(markup, kind).toContain(`orrery-state--${kind}`);
    }
  });

  it("renders the graph canvas's corner — the controls and the minimap — in each theme", () => {
    /* The corner's own demo, the two graphs embedded in the `trends-and-graphs` view (#1976) and
       the three of the one-off workflow card (#2445), which draw the same controls and keep their
       minimap hidden until asked. */
    expect(markup.match(/class="orrery-canvasctl"/g)).toHaveLength(THEMES.length * 6);
    expect(markup.match(/class="orrery-graphmap"/g)).toHaveLength(THEMES.length);
    expect(markup).toContain('aria-label="Lay out top to bottom"');
  });

  it("shows a menu's every kind of item, the danger one last, on the raised surface", () => {
    expect(markup.match(/orrery-menu__item orrery-menu__item--danger/g)).toHaveLength(THEMES.length);
    expect(markup.match(/orrery-menu__machine/g)?.length).toBeGreaterThanOrEqual(THEMES.length);
    expect(markup.match(/class="orrery-menu__note/g)).toHaveLength(THEMES.length);
  });

  it("shows a release confirmed in place: the row at rest and armed", () => {
    expect(markup.match(/class="orrery-agents__claim"/g)).toHaveLength(THEMES.length);
    expect(markup.match(/orrery-agents__claim--armed/g)).toHaveLength(THEMES.length);
    expect(markup).toContain('aria-label="Release Database schema?"');
  });

  it("shows the view primitives in each theme at both densities: empty, one row, full and cut", () => {
    /* The section itself, so the spec renderer's section below it is not counted here. */
    const views = renderToStaticMarkup(<ViewPrimitives />);
    expect(markup.match(/>Views</g)).toHaveLength(THEMES.length);
    expect(markup.match(/Draft from the coordinator, not kept\./g)).toHaveLength(THEMES.length * 2);
    /* One frame per density, and only the compact one rebinds the row height. */
    const frames = 2;
    expect(views.match(/class="orrery-viewframe"/g)).toHaveLength(frames);
    expect(views.match(/class="orrery-surface preview__density" data-density="compact"/g)).toHaveLength(1);
    /* Stat: a count, a count out of a total, and a number the daemon did not give. */
    expect(views.match(/class="orrery-stat"/g)).toHaveLength(frames * 2);
    expect(views.match(/class="orrery-stat orrery-stat--unknown"/g)).toHaveLength(frames);
    /* StatusCounts: every status, one status, none. */
    for (const status of RUN_STATUSES) {
      expect(views.match(new RegExp(`orrery-chip--${status}`, "g"))!.length, status).toBeGreaterThanOrEqual(frames);
    }
    expect(views.match(/orrery-statuscounts__bar--empty/g)).toHaveLength(frames);
    /* BarList and DataTable: full (a hundred rows, one label past its measure), one row, none. */
    expect(views.match(/class="orrery-barlist"/g)).toHaveLength(frames * 2);
    expect(views.match(/No workflow has an active run\./g)).toHaveLength(frames);
    expect(views.match(/class="orrery-datatable__row"/g)).toHaveLength(frames * 101);
    expect(views.match(/Nothing is running\./g)).toHaveLength(frames);
    expect(views).toContain('title="nightly-dependency-refresh-and-security-audit-of-every-package"');
    expect(views.match(/role="note"/g)).toHaveLength(frames);
  });

  it("draws the protocol's view fixtures in each theme: every kind, every state, and what is refused", () => {
    const specs = renderToStaticMarkup(<ViewFixtures />);
    expect(markup.match(/>View specs</g)).toHaveLength(THEMES.length);
    expect(markup.match(/>valid\/active-work\.json</g)).toHaveLength(THEMES.length);
    /* Every valid fixture is a case, and between them every kind of the catalog is drawn. */
    expect(VALID_FIXTURES.length).toBeGreaterThanOrEqual(6);
    for (const name of VALID_FIXTURES) expect(specs.includes(`>${name}<`), name).toBe(true);
    const drawn: Readonly<Record<UiComponentKind, string>> = {
      stack: 'class="orrery-viewstack"',
      grid: 'class="orrery-viewgrid',
      section: 'class="orrery-viewsection"',
      note: 'role="note"',
      stat: 'class="orrery-stat"',
      "status-counts": 'class="orrery-statuscounts"',
      "bar-list": 'class="orrery-barlist"',
      table: 'class="orrery-datatable"',
      list: 'class="orrery-agentui__list orrery-tree"',
      "key-value": 'class="orrery-kv orrery-agentui__pairs"',
      timeline: 'class="orrery-timebars"',
      "workflow-graph": 'aria-label="Release workflow view"',
      "dependency-graph": 'aria-label="What blocks what view"',
    };
    expect(Object.keys(drawn).sort()).toEqual([...UI_COMPONENT_KINDS].sort());
    for (const [kind, mark] of Object.entries(drawn)) expect(specs.includes(mark), kind).toBe(true);
    /* Each binding state, the last known rows, a newer kind's placeholder, and three refusals. */
    for (const kind of ["loading", "empty", "error"]) {
      expect(specs.includes(`orrery-state--${kind}`), kind).toBe(true);
    }
    for (const said of [
      "Nothing is running.",
      "No access to this data",
      "Nothing found",
      "Not available from this daemon",
      "Could not load this data",
      "Last known, read",
      "This version of Orrery cannot draw this kind of block.",
      "This view cannot be shown",
      "This view is too large to show",
      "This view needs a different version of Orrery",
    ]) {
      expect(specs.includes(said), said).toBe(true);
    }
    expect(specs.includes('data-placeholder="unknown-kind"')).toBe(true);
    /* A URL in a note is characters: the gallery's only links are the page's own. */
    expect(specs).toContain("https://example.com/runbook");
    expect(/<a\b|href=|<img\b|src=/.test(specs)).toBe(false);
  });

  it("shows a file of a run in each theme: shown, held for reduced motion, omitted, failed and as a card", () => {
    expect(markup.match(/>A file of a run</g)).toHaveLength(THEMES.length);
    expect(markup.match(/alt="orders-by-week\.svg"/g)).toHaveLength(THEMES.length);
    expect(markup.match(/>Show moving picture</g)).toHaveLength(THEMES.length);
    expect(markup.match(/This file holds a value the run protects\./g)).toHaveLength(THEMES.length);
    expect(markup.match(/The file could not be reached, or it is not a picture this app can show\./g)).toHaveLength(
      THEMES.length,
    );
    expect(markup.match(/orders-by-region-and-channel-final-reviewed-copy-2026-12-24\.pdf</g)).toHaveLength(
      THEMES.length,
    );
  });

  it("shows text that does not fit: a one-line save bar whose sentence gives way, and counts as units", () => {
    expect(markup.match(/aria-label="Unsaved configuration changes"/g)).toHaveLength(THEMES.length);
    expect(markup).toContain("orrery-truncate");
    expect(markup).toContain("4\u00a0changes");
    expect(markup).toContain("+2\u00a0nodes · 1\u00a0changed · 1\u00a0removed · 3\u00a0edges");
  });
});
