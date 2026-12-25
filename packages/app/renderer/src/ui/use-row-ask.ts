/**
 * A row that asks in place before it does something with no way back (RULES.md 17): Keep is focused
 * while it asks, and `Esc`, Keep or focus leaving the row withdraws the question, the first two
 * handing focus back to the control that asked. The row marks them `data-row-keep` and
 * `data-row-ask`, puts `element` and `onBlur` on itself, and calls `disarm(true)` from Keep.
 */
import { useLayoutEffect, useRef, type FocusEvent as ReactFocusEvent, type RefObject } from "react";
import { useTransientLayer } from "../layers-context.js";

export function useRowAsk(
  name: string,
  asking: boolean,
  onDisarm: () => void,
): {
  element: RefObject<HTMLLIElement | null>;
  disarm: (refocus: boolean) => void;
  onBlur: (event: ReactFocusEvent<HTMLLIElement>) => void;
} {
  const element = useRef<HTMLLIElement>(null);
  const restore = useRef(false);
  const disarm = (refocus: boolean) => {
    restore.current = refocus;
    onDisarm();
  };
  useTransientLayer(asking, { name: `${name}-confirm`, close: () => disarm(true) });
  useLayoutEffect(() => {
    if (asking) {
      element.current?.querySelector<HTMLElement>("[data-row-keep]")?.focus();
      return;
    }
    if (restore.current) {
      restore.current = false;
      element.current?.querySelector<HTMLElement>("[data-row-ask]")?.focus();
    }
  }, [asking]);
  const onBlur = (event: ReactFocusEvent<HTMLLIElement>) => {
    if (!asking) return;
    const next = event.relatedTarget;
    if (next !== null && event.currentTarget.contains(next)) return;
    if (next === null && !document.hasFocus()) return;
    disarm(false);
  };
  return { element, disarm, onBlur };
}
