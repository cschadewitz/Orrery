/**
 * Whether a person can see an element (#2545): some of it is inside the window and everything that
 * scrolls around it, and the window is not hidden, minimized or on another desktop. A panel that is
 * closed or hidden has no box, so it is not seen either.
 */
import { useEffect, useState } from "react";

export function useSeen(): [watch: (element: Element | null) => void, seen: boolean] {
  const [element, watch] = useState<Element | null>(null);
  const [inView, setInView] = useState(false);
  const [open, setOpen] = useState(() => document.visibilityState === "visible");

  useEffect(() => {
    const read = () => setOpen(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", read);
    read();
    return () => document.removeEventListener("visibilitychange", read);
  }, []);
  useEffect(() => {
    if (element === null) return;
    const observer = new IntersectionObserver((entries) => setInView(entries.at(-1)?.isIntersecting === true));
    observer.observe(element);
    return () => {
      observer.disconnect();
      setInView(false);
    };
  }, [element]);
  return [watch, open && inView];
}
