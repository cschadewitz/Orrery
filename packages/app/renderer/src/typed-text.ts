/**
 * Text that is only in a field so far (#2684). A field that hands its text over when it is left
 * says here that it holds some, so the bar above it does not call it saved, an update or another
 * daemon does not take the screen away, and the window hands it over before it closes.
 */
import { useEffect, useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useUpdateDraft } from "./update-drafts.js";

const holding = new Set<symbol>();
const owners = new Set<() => Promise<unknown>>();
const listeners = new Set<() => void>();
const holds = () => holding.size > 0;

function hold(key: symbol, held: boolean): void {
  const before = holds();
  if (held) holding.add(key);
  else holding.delete(key);
  if (holds() === before) return;
  window.orrery?.typedText?.hold(holds());
  for (const listener of [...listeners]) listener();
}

/** This field holds text its owner does not have. */
export function useHoldsTypedText(held: boolean): void {
  const key = useRef(Symbol("field"));
  useUpdateDraft(held);
  useLayoutEffect(() => {
    const id = key.current;
    hold(id, held);
    return () => hold(id, false);
  }, [held]);
}

/** Whether any field holds such text. */
export function useTypedTextHeld(): boolean {
  return useSyncExternalStore((listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }, holds);
}

/** Who keeps the text once it is handed over: `settled` resolves when what was sent is answered. */
export function useTypedTextOwner(settled: () => Promise<unknown>): void {
  useEffect(() => {
    owners.add(settled);
    const off = window.orrery.typedText?.onHandOver(handOverTypedText);
    return () => {
      owners.delete(settled);
      off?.();
    };
  }, [settled]);
}

/** Leave the field, as the person would, and wait until its owner has an answer. */
export async function handOverTypedText(): Promise<void> {
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
  await Promise.allSettled([...owners].map((settled) => settled()));
}
