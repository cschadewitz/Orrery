/**
 * Focus for a list whose answered rows leave it: when the row that held focus goes, focus moves to
 * its neighbour's first enabled button, or to the list's section when none is left. Each row calls
 * `useLeavingFocus`; the section, focusable with `tabIndex={-1}`, calls `useListFocus`.
 */
import { useCallback, useLayoutEffect, useRef, type RefObject } from "react";
import { focusAfterLeaving } from "../ui/index.js";

export function useListFocus(keys: readonly string[]): {
  section: RefObject<HTMLDivElement | null>;
  list: RefObject<HTMLUListElement | null>;
  onLeaveHoldingFocus: (key: string) => void;
} {
  const section = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const drawn = useRef(keys);
  const leftHoldingFocus = useRef<string | undefined>(undefined);
  const onLeaveHoldingFocus = useCallback((key: string) => {
    leftHoldingFocus.current = key;
  }, []);
  useLayoutEffect(() => {
    const before = drawn.current;
    drawn.current = keys;
    const gone = leftHoldingFocus.current;
    leftHoldingFocus.current = undefined;
    if (gone === undefined || keys.includes(gone)) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    const at = focusAfterLeaving(before, keys, gone);
    const next =
      at === undefined
        ? null
        : (list.current?.children[at]?.querySelector<HTMLElement>("button:not([aria-disabled='true'])") ?? null);
    (next ?? section.current)?.focus();
  }, [keys]);
  return { section, list, onLeaveHoldingFocus };
}

/** Said from the row's own unmount, while it is still in the document: whether focus left with it. */
export function useLeavingFocus(
  row: RefObject<HTMLLIElement | null>,
  key: string,
  onLeaveHoldingFocus: (key: string) => void,
): void {
  useLayoutEffect(() => {
    const element = row.current;
    return () => {
      if (element?.contains(document.activeElement)) onLeaveHoldingFocus(key);
    };
  }, [row, key, onLeaveHoldingFocus]);
}
