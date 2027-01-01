/**
 * Keeps focus in a region whose content is replaced: spread the result on the region's element.
 *
 * `focusAfterLeaving` answers which neighbour takes focus when a row leaves a list. Here there is
 * no neighbour: a button gives way to the thing it asked for, or a picture to a sentence. The
 * region takes the focus itself, so the next `Tab` and the region's own keys go on from there.
 *
 * React does not report a blur for an element it takes out of the document, and does report one
 * when a person leaves. So focus that was in here, was never reported leaving, and is now on the
 * page body went with the element that had it. Focus somebody moved elsewhere is not touched.
 */
import { useLayoutEffect, useRef, type FocusEvent, type RefObject } from "react";

export interface KeepFocusProps<E extends HTMLElement> {
  ref: RefObject<E | null>;
  tabIndex: -1;
  onFocus: () => void;
  onBlur: (event: FocusEvent<E>) => void;
}

export function useKeepFocus<E extends HTMLElement>(): KeepFocusProps<E> {
  const ref = useRef<E>(null);
  const within = useRef(false);

  /* Every commit, and before paint: the one that took the element out is the one to answer. */
  useLayoutEffect(() => {
    if (!within.current) return;
    if (document.activeElement !== null && document.activeElement !== document.body) return;
    ref.current?.focus({ preventScroll: true });
  });

  return {
    ref,
    tabIndex: -1,
    onFocus: () => {
      within.current = true;
    },
    onBlur: (event) => {
      // The whole window went to the back: the element still has the focus and will get it again.
      if (document.activeElement === event.target) return;
      if (!event.currentTarget.contains(event.relatedTarget)) within.current = false;
    },
  };
}
