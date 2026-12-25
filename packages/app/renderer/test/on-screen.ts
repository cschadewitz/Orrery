/**
 * What is on screen, said by the test: happy-dom lays nothing out, so its own observer never tells.
 * `observed` has every element that something waits to see, and tells it.
 */
import { vi } from "vitest";

export const observed = new Map<Element, (on: boolean) => void>();

class FakeIntersectionObserver {
  private readonly watched: Element[] = [];
  constructor(private readonly tell: (entries: { isIntersecting: boolean }[]) => void) {}
  observe(element: Element): void {
    this.watched.push(element);
    observed.set(element, (isIntersecting) => this.tell([{ isIntersecting }]));
  }
  disconnect(): void {
    for (const element of this.watched) observed.delete(element);
  }
}

/** Undone by `vi.unstubAllGlobals()`. */
export function stubOnScreen(): void {
  observed.clear();
  vi.stubGlobal("IntersectionObserver", FakeIntersectionObserver);
}
