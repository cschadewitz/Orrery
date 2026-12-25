/** Whether an element has been on screen for a moment: when a preview is worth fetching (#2541). */
import { useEffect, useState } from "react";

/** On screen for this long, so scrolling past a thousand of them fetches none. */
export const SETTLED_MS = 150;

/** It stays true: what was fetched is kept. `wanted` false watches nothing. */
export function useSettledOnScreen(element: { current: Element | null }, wanted = true): boolean {
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    if (!wanted || settled || element.current === null) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const observer = new IntersectionObserver((entries) => {
      clearTimeout(timer);
      if (entries.at(-1)?.isIntersecting) timer = setTimeout(() => setSettled(true), SETTLED_MS);
    });
    observer.observe(element.current);
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [element, wanted, settled]);
  return settled;
}
