// @vitest-environment happy-dom
/**
 * The surface nav, and in particular the rail it collapses to below 960px (#261).
 *
 * What is being held here is that the rail draws the *designed* glyphs — `semantics.json`'s
 * `surface` map, reached through `@orrery/design` — rather than characters picked in
 * `surfaces.ts`, and that losing the label on screen loses nothing else: every button keeps
 * its name and its `⌘<n>` digit at every width. The expected side is read from the design
 * package, so a glyph changed there fails here until the app follows it, and a glyph written
 * back into the app as a literal fails here too.
 */
import type { ReactElement } from "react";
import { describe, expect, it } from "vitest";
import { SURFACE_IDS, SURFACE_PRESENTATION } from "@orrery/design";
import { Sidebar } from "../src/chrome/sidebar.js";
import { ALWAYS_SURFACES, SURFACES, surfacesFor } from "../src/chrome/surfaces.js";
import { inBothThemes, resolved } from "./themes.js";

/** The nav inside the shell element the collapsed rules select on. */
const rail = (collapsed: boolean): ReactElement => (
  <div className="orrery-body" {...(collapsed ? { "data-sidebar": "collapsed" } : {})}>
    <Sidebar active="attention" onSelect={() => undefined} waitingCount={2} />
  </div>
);

const buttons = (container: HTMLElement): HTMLButtonElement[] => [
  ...container.querySelectorAll<HTMLButtonElement>("button.orrery-nav"),
];

describe("the surface nav", () => {
  it("takes its order, words and glyphs from @orrery/design, not from the app", () => {
    expect(SURFACES.map((s) => s.id)).toEqual([...SURFACE_IDS]);
    for (const surface of SURFACES) {
      const presentation = SURFACE_PRESENTATION[surface.id];
      expect(surface.label, surface.id).toBe(presentation.word);
      expect(surface.glyph, surface.id).toBe(presentation.glyph);
    }
  });

  it("gives the surfaces the digits ⌘1 onward in sidebar order", () => {
    expect(SURFACES.map((s) => s.shortcut)).toEqual(SURFACES.map((_, index) => index + 1));
    /* The seven every daemon has keep ⌘1–⌘7 whatever else a daemon offers. */
    expect(ALWAYS_SURFACES.map((s) => s.shortcut)).toEqual([1, 2, 3, 4, 5, 6, 7]);
  });

  it("offers Views and Memory only to a daemon that lists their reads, last, so no key moves (#1971, #1407)", () => {
    expect(SURFACES.filter((s) => s.requires !== undefined).map((s) => [s.id, s.requires])).toEqual([
      ["views", "ui.views.list"],
      ["memory", "memory.list"],
    ]);
    expect(SURFACES.slice(-2).map((s) => s.id)).toEqual(["views", "memory"]);
    /* A daemon that lists nothing, or lists other things, has the seven. */
    expect(surfacesFor([])).toBe(ALWAYS_SURFACES);
    expect(surfacesFor(["hello", "runs.list", "ui.catalog"])).toBe(ALWAYS_SURFACES);
    expect(ALWAYS_SURFACES.map((s) => s.id)).toEqual(SURFACE_IDS.filter((id) => id !== "views" && id !== "memory"));
    /* One that lists both has all nine, as one stable array; so does each rail with one of them,
       and Memory keeps its own digit where there are no views. */
    expect(surfacesFor(["hello", "ui.views.list", "memory.list"])).toBe(SURFACES);
    const views = surfacesFor(["ui.views.list"]);
    expect(views.slice(7).map((s) => [s.id, s.shortcut])).toEqual([["views", 8]]);
    expect(surfacesFor(["hello", "ui.views.list"])).toBe(views);
    const memory = surfacesFor(["memory.list"]);
    expect(memory.slice(7).map((s) => [s.id, s.shortcut])).toEqual([["memory", 9]]);
    expect(surfacesFor(["memory.list", "hello"])).toBe(memory);
  });
});

describe("the collapsed rail", () => {
  it("renders the seven every daemon has, each with its designed glyph, in both themes", () => {
    inBothThemes(rail(true), ({ container, theme }) => {
      const items = buttons(container);
      expect(items, theme).toHaveLength(7);

      items.forEach((item, index) => {
        const surface = SURFACES[index]!;
        const presentation = SURFACE_PRESENTATION[surface.id];

        /* Still named: the glyph is decorative and the title is what a screen reader
           falls back to, so the button says "Attention" at every width. */
        expect(item.title, `${theme} ${surface.id}`).toBe(presentation.word);

        const glyph = item.querySelector(".orrery-nav__glyph");
        expect(glyph?.textContent, `${theme} ${surface.id}`).toBe(presentation.glyph);
        expect(glyph?.getAttribute("aria-hidden"), `${theme} ${surface.id}`).toBe("true");
        /* The glyph is what is left on screen, so it is the one thing that must not be
           hidden by the collapsed rules. */
        expect(resolved(glyph!, "display"), `${theme} ${surface.id}`).not.toBe("none");

        /* …and the word is hidden rather than removed. */
        const label = item.querySelector(".orrery-nav__label");
        expect(label?.textContent, `${theme} ${surface.id}`).toBe(presentation.word);
        expect(resolved(label!, "display"), `${theme} ${surface.id}`).toBe("none");
      });
    });
  });

  it("draws no glyph the design system has not declared", () => {
    inBothThemes(rail(true), ({ container }) => {
      const drawn = buttons(container).map((item) => item.querySelector(".orrery-nav__glyph")?.textContent);
      const declared = ALWAYS_SURFACES.map((surface) => SURFACE_PRESENTATION[surface.id].glyph);
      expect(drawn).toEqual(declared);
      /* Seven destinations told apart by shape alone once the labels go. */
      expect(new Set(drawn).size).toBe(7);
    });
  });

  it("draws every surface a daemon offers, each told apart by shape alone", () => {
    inBothThemes(
      <div className="orrery-body" data-sidebar="collapsed">
        <Sidebar active="memory" onSelect={() => undefined} surfaces={SURFACES} />
      </div>,
      ({ container, theme }) => {
        const drawn = buttons(container).map((item) => item.querySelector(".orrery-nav__glyph")?.textContent);
        expect(drawn, theme).toEqual(SURFACE_IDS.map((id) => SURFACE_PRESENTATION[id].glyph));
        expect(new Set(drawn).size, theme).toBe(SURFACE_IDS.length);
        expect(buttons(container).at(-1)?.getAttribute("aria-current"), theme).toBe("page");
      },
    );
  });
});

describe("the expanded sidebar", () => {
  it("still shows the words, and the waiting count on Attention", () => {
    inBothThemes(rail(false), ({ container, theme }) => {
      const items = buttons(container);
      const label = items[0]?.querySelector(".orrery-nav__label");
      expect(label?.textContent, theme).toBe(SURFACE_PRESENTATION.attention.word);
      expect(resolved(label!, "display"), theme).not.toBe("none");
      expect(items[0]?.querySelector(".orrery-nav__count")?.textContent, theme).toBe("2");
    });
  });
});
