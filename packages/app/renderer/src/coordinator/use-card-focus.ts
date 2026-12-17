/**
 * Focus after a decision (#1886, RULES.md rule 10): when an approval card that held focus leaves
 * — decided here, decided elsewhere, expired — focus moves to its neighbour card
 * (`focusAfterLeaving`), or to the region the cards belong to when none is left, never to the page
 * body. Focus a person put somewhere else stays there.
 *
 * A card says it is leaving holding focus twice over: when its decision is sent with focus inside
 * it (`deciding`), since the buttons wait disabled meanwhile and a browser may let go of focus
 * then, and from its own layout-effect cleanup on the way out (`leaving`).
 */
import { useCallback, useLayoutEffect, useRef, type RefObject } from "react";
import { focusAfterLeaving } from "../ui/index.js";

export interface CardFocus {
  /** One stable ref callback per card id. */
  register: (id: string, element: HTMLElement | null) => void;
  /** The card is sending a decision: remember whether focus was inside it. */
  deciding: (id: string) => void;
  /** The card is unmounting with focus inside it. */
  leaving: (id: string) => void;
}

export function useCardFocus(keys: readonly string[], region: RefObject<HTMLElement | null>): CardFocus {
  const cards = useRef(new Map<string, HTMLElement>());
  const drawn = useRef<readonly string[]>(keys);
  const held = useRef(new Set<string>());
  const signature = keys.join("|");

  const register = useCallback((id: string, element: HTMLElement | null) => {
    if (element) cards.current.set(id, element);
    else cards.current.delete(id);
  }, []);
  const deciding = useCallback((id: string) => {
    if (cards.current.get(id)?.contains(document.activeElement)) held.current.add(id);
  }, []);
  const leaving = useCallback((id: string) => {
    held.current.add(id);
  }, []);

  useLayoutEffect(() => {
    const before = drawn.current;
    drawn.current = keys;
    const gone = before.filter((id) => !keys.includes(id) && held.current.has(id));
    // A card still here keeps its claim only while a decision on it is open; one that left is done.
    for (const id of [...held.current]) if (!keys.includes(id)) held.current.delete(id);
    if (gone.length === 0) return;
    const active = document.activeElement;
    // Focus that is somewhere real (not the body, and not inside a card that is going) is not lost.
    if (active !== null && active !== document.body && active.isConnected) return;
    const at = focusAfterLeaving(before, keys, gone[0]!);
    const next = at === undefined ? undefined : cards.current.get(keys[at]!);
    (next ?? region.current)?.focus();
  }, [signature]);

  return { register, deciding, leaving };
}
