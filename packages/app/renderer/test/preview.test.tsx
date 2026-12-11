import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { RUN_STATUSES, SCHEDULE_CLASSES, STATE_VIEW_KINDS, THEMES } from "@orrery/design";
import { Preview } from "../src/preview/preview.js";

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
    expect(markup.match(/class="orrery-canvasctl"/g)).toHaveLength(THEMES.length);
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
    /* One frame per density per theme, and only the compact one rebinds the row height. */
    expect(markup.match(/class="orrery-viewframe"/g)).toHaveLength(THEMES.length * 2);
    expect(markup.match(/class="orrery-surface preview__density" data-density="compact"/g)).toHaveLength(THEMES.length);
    const frames = THEMES.length * 2;
    /* Stat: a count, a count out of a total, and a number the daemon did not give. */
    expect(markup.match(/class="orrery-stat"/g)).toHaveLength(frames * 2);
    expect(markup.match(/class="orrery-stat orrery-stat--unknown"/g)).toHaveLength(frames);
    /* StatusCounts: every status, one status, none. */
    for (const status of RUN_STATUSES) {
      expect(markup.match(new RegExp(`orrery-chip--${status}`, "g"))!.length, status).toBeGreaterThanOrEqual(frames);
    }
    expect(markup.match(/orrery-statuscounts__bar--empty/g)).toHaveLength(frames);
    /* BarList and DataTable: full (a hundred rows, one label past its measure), one row, none. */
    expect(markup.match(/class="orrery-barlist"/g)).toHaveLength(frames * 2);
    expect(markup.match(/No workflow has an active run\./g)).toHaveLength(frames);
    expect(markup.match(/class="orrery-datatable__row"/g)).toHaveLength(frames * 101);
    expect(markup.match(/Nothing is running\./g)).toHaveLength(frames);
    expect(markup).toContain('title="nightly-dependency-refresh-and-security-audit-of-every-package"');
    expect(markup.match(/role="note"/g)).toHaveLength(frames);
  });

  it("shows text that does not fit: a one-line save bar whose sentence gives way, and counts as units", () => {
    expect(markup.match(/aria-label="Unsaved configuration changes"/g)).toHaveLength(THEMES.length);
    expect(markup).toContain("orrery-truncate");
    expect(markup).toContain("4\u00a0changes");
    expect(markup).toContain("+2\u00a0nodes · 1\u00a0changed · 1\u00a0removed · 3\u00a0edges");
  });
});
