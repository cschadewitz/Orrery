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
/** What was handed over and has no answer yet. The window waits for it too, and no field holds it any more. */
const sent = new Set<symbol>();
let told = false;

function tell(): void {
  const waits = holds() || sent.size > 0;
  if (waits === told) return;
  told = waits;
  window.orrery?.typedText?.hold(waits);
}

function hold(key: symbol, held: boolean): void {
  const before = holds();
  if (held) holding.add(key);
  else holding.delete(key);
  tell();
  if (holds() === before) return;
  for (const listener of [...listeners]) listener();
}

/** An edit is on its way to its owner: the window is not to close before `answered` settles. */
export function holdUntilAnswered(answered: Promise<unknown>): void {
  const key = Symbol("sent");
  sent.add(key);
  tell();
  const done = () => {
    sent.delete(key);
    tell();
  };
  answered.then(done, done);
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
