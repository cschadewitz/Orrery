/**
 * The list substrate's arithmetic, without a DOM: the window, the scroll offset that
 * reveals a row, the moves a key makes, and where a tick sits in the gutter.
 *
 * `virtual-list.test.tsx` proves the component wires these up; this proves the edges a DOM
 * test would have to contrive a layout to reach — a viewport nothing has measured, an
 * anchor on the last row, a page key on an empty list, a `--row-h` that resolved to
 * nothing at all. The numbers below are the design system's real ones (32px comfortable,
 * 24px compact) so a reader can picture the list they describe.
 */
import { describe, expect, it } from "vitest";
import {
  UNMEASURED_ROWS,
  clampIndex,
  hasContentBeneath,
  indexAtOffset,
  isAtBottom,
  isMeasured,
  isNearEnd,
  listWindow,
  moveIndex,
  pageRows,
  revealAnchor,
  revealScrollTop,
  rowsInView,
  shiftAnchor,
  shiftScrollTop,
  tickOffset,
  tickTargets,
  type ListMetrics,
} from "../src/list/list-window.js";
import { parseRowHeight } from "../src/list/row-height.js";

/** A measured list: 50,000 rows, a comfortable row height, ten rows of viewport. */
const metrics = (over: Partial<ListMetrics> = {}): ListMetrics => ({
  count: 50_000,
  rowHeight: 32,
  viewportHeight: 320,
  scrollTop: 0,
  ...over,
});

/** The same list before anything could be measured: no row height, no viewport. */
const unmeasured = (over: Partial<ListMetrics> = {}): ListMetrics =>
  metrics({ rowHeight: 0, viewportHeight: 0, ...over });

describe("the window over a measured list", () => {
  it("renders the band on screen plus the overscan, and nothing else", () => {
    const window = listWindow(metrics());
    expect(window.measured).toBe(true);
    expect(window.first).toBe(0);
    // Ten rows of viewport, four of overscan below, none above the top of the list.
    expect(window.end).toBe(14);
    expect(window.end - window.first).toBeLessThan(100);
  });

  it("stands the rest of the list in as two spacers, so the scrollbar is the whole list", () => {
    const window = listWindow(metrics({ scrollTop: 32_000 }));
    expect(window.first).toBe(996);
    expect(window.end).toBe(1014);
    expect(window.padTop).toBe(996 * 32);
    expect(window.padBottom).toBe((50_000 - 1014) * 32);
    // The two spacers plus the window are the list, to the pixel: anything else is a
    // scrollbar that lies about how much there is.
    expect(window.padTop + (window.end - window.first) * 32 + window.padBottom).toBe(50_000 * 32);
  });

  it("stops at the ends rather than running past them", () => {
    const window = listWindow(metrics({ scrollTop: 50_000 * 32 }));
    expect(window.end).toBe(50_000);
    expect(window.first).toBeLessThan(window.end);
    expect(window.padBottom).toBe(0);
  });

  it("is the whole of a list shorter than the viewport", () => {
    expect(listWindow(metrics({ count: 5 }))).toMatchObject({ first: 0, end: 5, padTop: 0, padBottom: 0 });
  });

  it("is empty for an empty list, without dividing anything", () => {
    expect(listWindow(metrics({ count: 0 }))).toMatchObject({ first: 0, end: 0, padTop: 0, padBottom: 0 });
  });
});

describe("the window over a list nothing has measured", () => {
  /* The case that matters most: a first frame, a hidden pane, an environment with no
     layout. Dividing by a zero row height would render all fifty thousand rows, which is
     the freeze the substrate exists to prevent. */
  it("is a fixed count of rows rather than a division by zero", () => {
    const window = listWindow(unmeasured());
    expect(window.measured).toBe(false);
    expect(window.first).toBe(0);
    expect(window.end).toBe(UNMEASURED_ROWS);
    expect(window.padTop).toBe(0);
    expect(window.padBottom).toBe(0);
  });

  it("is a window on the anchor, pulled back off the end so it stays full", () => {
    expect(listWindow(unmeasured({ anchor: 30_000 })).first).toBe(30_000);
    expect(listWindow(unmeasured({ anchor: 49_999 })).first).toBe(50_000 - UNMEASURED_ROWS);
  });

  it("is the whole of a short list, which is why a five-row list still renders five rows", () => {
    expect(listWindow(unmeasured({ count: 5, anchor: 4 }))).toMatchObject({ first: 0, end: 5 });
  });

  it("says so, because a half-measured list is not measured", () => {
    expect(isMeasured(metrics())).toBe(true);
    expect(isMeasured(metrics({ rowHeight: 0 }))).toBe(false);
    expect(isMeasured(metrics({ viewportHeight: 0 }))).toBe(false);
  });
});

describe("revealing a row", () => {
  it("leaves a row that is already whole-visible exactly where it is", () => {
    expect(revealScrollTop(5, metrics({ scrollTop: 96 }))).toBe(96);
  });

  it("brings a row above the band to the top and one below it to the bottom", () => {
    expect(revealScrollTop(0, metrics({ scrollTop: 320 }))).toBe(0);
    // Row 20 ends at 672px; a 320px viewport has to start at 352 to end there.
    expect(revealScrollTop(20, metrics({ scrollTop: 0 }))).toBe(352);
  });

  it("clamps to a row the list has", () => {
    expect(revealScrollTop(99_999, metrics())).toBe(50_000 * 32 - 320);
    expect(revealScrollTop(-4, metrics({ scrollTop: 320 }))).toBe(0);
  });

  it("moves the anchor instead when there are no pixels to move", () => {
    // Already in the window: nothing moves, so the rows do not jump under a person.
    expect(revealAnchor(10, unmeasured())).toBe(0);
    // Below it: the row becomes the last of the window. Above it: the first.
    expect(revealAnchor(200, unmeasured())).toBe(200 - UNMEASURED_ROWS + 1);
    expect(revealAnchor(3, unmeasured({ anchor: 100 }))).toBe(3);
    expect(revealAnchor(0, unmeasured({ count: 0 }))).toBe(0);
  });
});

describe("the moves a key makes", () => {
  it("takes the end it points at when nothing is selected yet", () => {
    expect(moveIndex("next", undefined, 5, 4)).toBe(0);
    expect(moveIndex("previous", undefined, 5, 4)).toBe(4);
    expect(moveIndex("page-down", undefined, 5, 4)).toBe(0);
    expect(moveIndex("page-up", undefined, 5, 4)).toBe(4);
  });

  it("steps one row, a page, or straight to an end", () => {
    expect(moveIndex("next", 2, 50, 9)).toBe(3);
    expect(moveIndex("previous", 2, 50, 9)).toBe(1);
    expect(moveIndex("page-down", 2, 50, 9)).toBe(11);
    expect(moveIndex("page-up", 20, 50, 9)).toBe(11);
    expect(moveIndex("first", 20, 50, 9)).toBe(0);
    expect(moveIndex("last", 20, 50, 9)).toBe(49);
  });

  it("stops at the ends rather than wrapping, which would lose anyone holding a key", () => {
    expect(moveIndex("previous", 0, 50, 9)).toBe(0);
    expect(moveIndex("next", 49, 50, 9)).toBe(49);
    expect(moveIndex("page-down", 48, 50, 9)).toBe(49);
    expect(moveIndex("page-up", 1, 50, 9)).toBe(0);
  });

  it("does nothing to an empty list", () => {
    expect(moveIndex("next", undefined, 0, 9)).toBe(0);
    expect(clampIndex(7, 0)).toBe(0);
  });

  it("is a viewport less one row, so the bottom row becomes the top one", () => {
    expect(rowsInView(metrics())).toBe(10);
    expect(pageRows(metrics())).toBe(9);
    // Compact rows: the same viewport holds more of them, so a page is longer.
    expect(pageRows(metrics({ rowHeight: 24 }))).toBe(13);
    // Unmeasured, a page is the unmeasured window — the only honest answer available.
    expect(pageRows(unmeasured())).toBe(UNMEASURED_ROWS - 1);
    // A viewport shorter than a row still moves a row, rather than standing still.
    expect(pageRows(metrics({ viewportHeight: 8 }))).toBe(1);
  });
});

describe("the gutter", () => {
  it("places a tick by its place in the whole list, not in the window", () => {
    expect(tickOffset(0, 50_000)).toBe(0);
    expect(tickOffset(25_000, 50_000)).toBe(50);
    expect(tickOffset(49_999, 50_000)).toBeCloseTo(99.998);
    expect(tickOffset(3, 0)).toBe(0);
  });

  describe("its targets (#2774)", () => {
    const HIT = 24;
    /** Every tick has one target, which its mark is in; and no target is small, over another or outside. */
    const check = (indexes: readonly number[], count: number, height: number) => {
      const offsets = indexes.map((index) => tickOffset(index, count));
      const targets = tickTargets(offsets, height, HIT);
      expect(targets.flatMap((target) => target.ticks).sort((a, b) => a - b)).toEqual(indexes.map((_, at) => at));
      let end = 0;
      for (const { top, height: size, ticks } of targets) {
        expect(top).toBeGreaterThanOrEqual(end - 1e-6);
        expect(size).toBeGreaterThanOrEqual(Math.min(HIT, height) - 1e-6);
        end = top + size;
        expect(end).toBeLessThanOrEqual(height + 1e-6);
        for (const tick of ticks) {
          const mark = (offsets[tick]! / 100) * height;
          expect(mark).toBeGreaterThanOrEqual(top - 1e-6);
          expect(mark).toBeLessThanOrEqual(end + 1e-6);
        }
      }
      return targets;
    };

    it("gives a tick with room a full target of its own around its mark", () => {
      expect(check([10, 50], 100, 300)).toEqual([
        { top: 18, height: 24, ticks: [0] },
        { top: 138, height: 24, ticks: [1] },
      ]);
    });

    it("keeps the targets of the first and the last row inside the gutter", () => {
      expect(check([0, 999], 1000, 300)).toEqual([
        { top: 0, height: 24, ticks: [0] },
        { top: 276, height: 24, ticks: [1] },
      ]);
    });

    it("joins ticks that are too close for a target each, and only those", () => {
      const targets = check([10, 12, 13, 60], 100, 300);
      expect(targets.map((target) => target.ticks)).toEqual([[0, 1, 2], [3]]);
      expect(targets[0]!.top).toBe(18);
    });

    it("gives two ticks of one row one target", () => {
      expect(check([40, 40], 100, 300).map((target) => target.ticks)).toEqual([[0, 1]]);
    });

    it("cuts a long crowd into as many targets as fit, each for the rows beside it", () => {
      const all = Array.from({ length: 1000 }, (_, index) => index);
      const targets = check(all, 1000, 300);
      expect(targets).toHaveLength(12);
      expect(targets[0]!.ticks[0]).toBe(0);
      expect(targets.at(-1)!.ticks.at(-1)).toBe(999);
      // Just over and just under a target apart.
      check([0, 8, 16, 24, 31, 39, 47], 100, 300);
      check([0, 7, 14, 21, 28, 35, 99], 100, 300);
    });

    it("holds for any ticks in a gutter of any height, one lower than a target included", () => {
      for (const height of [8, 24, 47.5, 102, 300, 1111])
        for (const step of [1, 2, 3, 5, 7, 11, 29, 83])
          check(
            Array.from({ length: 500 }, (_, index) => index).filter((index) => index % step === 0 || index % 97 < 3),
            500,
            height,
          );
      expect(check([0, 5, 9], 10, 8)).toEqual([{ top: 0, height: 8, ticks: [0, 1, 2] }]);
      expect(tickTargets([], 300, HIT)).toEqual([]);
    });
  });

  it("reads back the row a fraction of its height names", () => {
    expect(indexAtOffset(0, 50_000)).toBe(0);
    expect(indexAtOffset(0.5, 50_000)).toBe(25_000);
    expect(indexAtOffset(1, 50_000)).toBe(49_999);
    expect(indexAtOffset(-1, 50_000)).toBe(0);
  });
});

describe("prepending a page to the front of a list", () => {
  /* "Load earlier output" and the timeline's backwards paging. Every index moves down by
     the number of rows that arrived, so an offset left alone shows the page that was
     already on screen — which is the one failure that makes the button pointless. */

  it("scrolls down by exactly the height of what arrived", () => {
    // 100 rows in front of a list scrolled 50 rows down: the same rows stay under the eye.
    expect(shiftScrollTop(100, metrics({ count: 2_100, scrollTop: 50 * 32 }))).toBe(150 * 32);
  });

  it("is the same arithmetic in reverse for a trim from the front, and stops at the top", () => {
    expect(shiftScrollTop(-100, metrics({ scrollTop: 150 * 32 }))).toBe(50 * 32);
    expect(shiftScrollTop(-100, metrics({ scrollTop: 10 * 32 }))).toBe(0);
  });

  it("leaves an unmeasured list's offset alone, because it has none to move", () => {
    expect(shiftScrollTop(100, unmeasured({ scrollTop: 0 }))).toBe(0);
  });

  it("moves the anchor instead when there are no pixels, and clamps it to the list", () => {
    expect(shiftAnchor(100, unmeasured({ anchor: 20, count: 2_000 }))).toBe(120);
    expect(shiftAnchor(-100, unmeasured({ anchor: 20, count: 2_000 }))).toBe(0);
    expect(shiftAnchor(100, unmeasured({ anchor: 0, count: 0 }))).toBe(0);
  });
});

describe("whether a stream is still at its end", () => {
  /* The question `follow` asks of pixels. The tolerance is a row rather than a pixel: a
     fractional row height and a device pixel ratio that does not divide both leave a list
     that is visibly at the bottom a fraction short of it, and a follow mode that dropped
     out there would drop out constantly. */

  it("is at the bottom when the last row is the one on screen", () => {
    // 100 rows of 32px is 3200px of content; ten rows of viewport ends it at 2880.
    expect(isAtBottom(metrics({ count: 100, scrollTop: 2_880 }))).toBe(true);
    expect(isAtBottom(metrics({ count: 100, scrollTop: 2_879 }))).toBe(true);
    expect(isAtBottom(metrics({ count: 100, scrollTop: 2_847 }))).toBe(false);
  });

  it("is at the bottom when there is no scroll to have left", () => {
    // Unmeasured and empty are both "nothing has scrolled away from the end", which is what
    // keeps a stream following through its first frame and through a step that has not
    // printed yet, rather than dropping out of follow before it ever starts.
    expect(isAtBottom(unmeasured())).toBe(true);
    expect(isAtBottom(metrics({ count: 0 }))).toBe(true);
  });
});

describe("the sticky header", () => {
  it("lifts only once something is under it", () => {
    expect(hasContentBeneath(0)).toBe(false);
    expect(hasContentBeneath(1)).toBe(true);
  });
});

describe("reading the row height back out of the cascade", () => {
  it("takes a computed pixel length and nothing else", () => {
    expect(parseRowHeight("32px")).toBe(32);
    expect(parseRowHeight("  24px  ")).toBe(24);
    expect(parseRowHeight("28.5px")).toBe(28.5);
  });

  it("is zero — not a guess — for anything that did not go through the cascade", () => {
    // A `--row-h` that is still a reference, a relative unit, or nothing at all: each one
    // means "not measured", and the window falls back to counting rows.
    expect(parseRowHeight("")).toBe(0);
    expect(parseRowHeight("var(--row-comfortable)")).toBe(0);
    expect(parseRowHeight("2rem")).toBe(0);
    expect(parseRowHeight("0px")).toBe(0);
    expect(parseRowHeight("-32px")).toBe(0);
  });
});

describe("whether a list that loads as it is scrolled should ask for more", () => {
  it("is once less than another viewport of rows is left below", () => {
    // 100 rows of 32px, ten on screen: 3200px, so 320px are left below an offset of 2560.
    expect(isNearEnd(metrics({ count: 100, scrollTop: 2_560 }))).toBe(true);
    expect(isNearEnd(metrics({ count: 100, scrollTop: 2_559 }))).toBe(false);
  });

  it("is when the rows do not fill two viewports, and when there are none", () => {
    expect(isNearEnd(metrics({ count: 20 }))).toBe(true);
    expect(isNearEnd(metrics({ count: 21 }))).toBe(false);
    expect(isNearEnd(metrics({ count: 0 }))).toBe(true);
  });

  it("is whether the last row is rendered where nothing was measured", () => {
    expect(isNearEnd(unmeasured({ count: UNMEASURED_ROWS - 1 }))).toBe(true);
    expect(isNearEnd(unmeasured({ count: 50_000 }))).toBe(false);
  });
});
