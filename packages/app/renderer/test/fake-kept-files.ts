/** A fake `window.orrery.keptFiles` (#2546): what the page told it, and what a test has it say. */
import { act } from "@testing-library/react";
import type { KeptFileChecked, KeptFilesBridge } from "../../src/files-bridge.js";

export interface FakeKeptFiles {
  bridge: KeptFilesBridge;
  /** The run the page said it shows, in order. */
  shown: (string | null)[];
  /** Bytes in use, and what `clear` leaves: files being shown. */
  used: number;
  left: number;
  /** The next answers are failures. */
  broken: boolean;
  /** Main asked the daemon about an address. */
  checked: (url: string, state: KeptFileChecked["state"]) => Promise<void>;
  listeners: Set<(checked: KeptFileChecked) => void>;
}

export function fakeKeptFiles(): FakeKeptFiles {
  const failed = { ok: false as const, error: { code: "FILE_CACHE", message: "The folder could not be read." } };
  const listeners = new Set<(checked: KeptFileChecked) => void>();
  const fake: FakeKeptFiles = {
    shown: [],
    used: 0,
    left: 0,
    broken: false,
    listeners,
    checked: (url, state) => act(async () => listeners.forEach((listener) => listener({ url, state }))),
    bridge: {
      showing: (runId) => void fake.shown.push(runId),
      onChecked: (listener) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
      used: () => Promise.resolve(fake.broken ? failed : { ok: true, result: fake.used }),
      clear: () => {
        if (fake.broken) return Promise.resolve(failed);
        fake.used = fake.left;
        return Promise.resolve({ ok: true, result: fake.used });
      },
    },
  };
  return fake;
}
