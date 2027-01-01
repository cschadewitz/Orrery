/**
 * Where focus was, and putting it back: for something that takes focus and later gives it up,
 * such as a file opened in the docked panel (#2541).
 *
 * The element itself is not enough. A line of output leaves the document when its list scrolls,
 * and the link that was in it goes too. So everything around it that can take focus is noted as
 * well, inside out, and the first one still on screen gets it. The primary pane is last: focus
 * is never dropped on the page body (docs/design/50-accessibility-and-keyboard.md).
 */

/** What had focus and what is around it, innermost first. Empty when nothing had it. */
export type FocusPoint = readonly HTMLElement[];

const FOCUSABLE = "a[href], button, input, select, textarea, summary, [tabindex]";

export function rememberFocus(from: Element | null = document.activeElement): FocusPoint {
  const point: HTMLElement[] = [];
  for (let node = from; node !== null && node !== document.body; node = node.parentElement) {
    if (node instanceof HTMLElement && node.matches(FOCUSABLE)) point.push(node);
  }
  return point;
}

/** Focus the innermost element of `point` that still takes it, or the primary pane. */
export function returnFocus(point: FocusPoint): void {
  for (const element of point) {
    if (!element.isConnected || element.closest("[hidden]") !== null) continue;
    element.focus({ preventScroll: true });
    if (document.activeElement === element) return;
  }
  document.querySelector<HTMLElement>("main[tabindex]")?.focus({ preventScroll: true });
}
