/**
 * Whether something is on screen: an element inside what its panes show of it, and the window itself.
 * A picture is fetched only then, and a list is read only then (#2544).
 */
import { useEffect, useState, useSyncExternalStore } from "react";

/** The element, by the ref that is returned, is at least partly in view. Not known is not. */
export function useOnScreen<E extends Element>(): [(element: E | null) => void, boolean] {
  const [element, setElement] = useState<E | null>(null);
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (element === null) return;
    const observer = new IntersectionObserver((seen) => setOn(seen.at(-1)?.isIntersecting === true));
    observer.observe(element);
    return () => observer.disconnect();
  }, [element]);
  return [setElement, on];
}

const subscribe = (listener: () => void): (() => void) => {
  document.addEventListener("visibilitychange", listener);
  return () => document.removeEventListener("visibilitychange", listener);
};

/** The window is not minimised or covered up, as far as the system says. */
export const useWindowShown = (): boolean =>
  useSyncExternalStore(subscribe, () => document.visibilityState === "visible");
