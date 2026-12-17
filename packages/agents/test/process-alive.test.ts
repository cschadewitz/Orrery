import { describe, expect, it } from "vitest";
import { alive, aliveWith, type ProcessProbe } from "./process-alive.js";

const missing = Object.assign(new Error("ENOENT"), { code: "ENOENT" });
const denied = Object.assign(new Error("EACCES"), { code: "EACCES" });

function probe(overrides: Partial<ProcessProbe>): ProcessProbe {
  return {
    platform: "linux",
    signal: () => {},
    readStat: () => "42 (sleep) S 1 42 42 0",
    ...overrides,
  };
}

describe("alive", () => {
  it("takes a bare pid, so it can be passed to every()", () => {
    expect([process.pid, process.pid].every(alive)).toBe(true);
  });

  it("is false when the signal probe finds no process", () => {
    const gone = probe({
      signal: () => {
        throw Object.assign(new Error("ESRCH"), { code: "ESRCH" });
      },
    });
    expect(aliveWith(gone, 42)).toBe(false);
  });

  it("is true for a running process on Linux", () => {
    expect(aliveWith(probe({}), 42)).toBe(true);
  });

  it("is false for a zombie on Linux", () => {
    expect(aliveWith(probe({ readStat: () => "42 (sleep) Z 1 42 42 0" }), 42)).toBe(false);
  });

  it("is false on Linux when the process is reaped between the signal and procfs reads", () => {
    const reaped = probe({
      readStat: () => {
        throw missing;
      },
    });
    expect(aliveWith(reaped, 42)).toBe(false);
  });

  it("is true on Linux when procfs cannot be read for another reason", () => {
    const unreadable = probe({
      readStat: () => {
        throw denied;
      },
    });
    expect(aliveWith(unreadable, 42)).toBe(true);
  });

  it.each(["darwin", "freebsd"] as const)(
    "is true on %s, where procfs is absent, while the signal succeeds",
    (platform) => {
      const noProcfs = probe({
        platform,
        readStat: () => {
          throw missing;
        },
      });
      expect(aliveWith(noProcfs, 42)).toBe(true);
    },
  );

  it("does not read procfs off Linux", () => {
    let reads = 0;
    aliveWith(probe({ platform: "darwin", readStat: () => (reads++, "") }), 42);
    expect(reads).toBe(0);
  });
});
