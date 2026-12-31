/**
 * `vi.waitFor` looks again every 50 ms unless the caller says otherwise, so a wait whose condition
 * comes true a moment after the first look costs most of 50 ms. Here it looks every 5 ms. A caller's
 * own `interval` stands, and so does Vitest's default under fake timers, where the interval is how
 * far each look advances the clock.
 */
import { vi } from "vitest";

const waitFor = vi.waitFor.bind(vi);
type Options = Parameters<typeof vi.waitFor>[1];
(vi as { waitFor: unknown }).waitFor = (callback: Parameters<typeof vi.waitFor>[0], options?: Options) => {
  if (vi.isFakeTimers()) return waitFor(callback, options);
  const given = typeof options === "number" ? { timeout: options } : { ...options };
  return waitFor(callback, { ...given, interval: given.interval ?? 5 });
};
