/**
 * The memory benchmark's tests' own reading of whether a process has ended
 * (memory-benchmark-processes.js), tried with a function in place of the read so that every
 * way the read can go is one this file makes, and once against `/proc` itself on Linux.
 */
import { spawnSync } from "node:child_process";

import { describe, expect, it } from "vitest";

import { GONE, hasEnded, statusOf } from "./memory-benchmark-processes.js";

/** A status as the kernel writes one, with that state. */
const status = (state) => `Name:\tnode\nUmask:\t0022\nState:\t${state}\nTgid:\t4242\nUid:\t1001\t1001\t1001\t1001\n`;
const says = (text) => () => text;
const fails = (code) => () => {
  throw Object.assign(new Error(`a read that failed with ${code}`), code === undefined ? {} : { code });
};

describe("memory benchmark tests: whether a process has ended", () => {
  it("reads the status of that process and of no other", () => {
    const asked = [];
    const read = (...given) => {
      asked.push(given);
      return status("S (sleeping)");
    };
    expect(statusOf(4242, read)).toBe(status("S (sleeping)"));
    expect(hasEnded(4242, read)).toBe(false);
    expect(asked).toEqual([
      ["/proc/4242/status", "utf8"],
      ["/proc/4242/status", "utf8"],
    ]);
  });

  it("has ended where it is gone or is left only as one that has ended, and not while it runs", () => {
    expect(GONE).toEqual(["ENOENT", "ESRCH"]);
    for (const code of GONE)
      expect([code, statusOf(7, fails(code)), hasEnded(7, fails(code))]).toEqual([code, null, true]);
    for (const state of ["Z (zombie)", "X (dead)"])
      expect([state, hasEnded(7, says(status(state)))]).toEqual([state, true]);
    for (const state of [
      "R (running)",
      "S (sleeping)",
      "D (disk sleep)",
      "T (stopped)",
      "t (tracing stop)",
      "I (idle)",
    ])
      expect([state, hasEnded(7, says(status(state)))]).toEqual([state, false]);
    // The state is the status's own line, not a word somewhere in it.
    expect(hasEnded(7, says("Name:\tState: Z\nState:\tS (sleeping)\n"))).toBe(false);
  });

  it("has not seen a process end that it could not look at", () => {
    for (const code of ["EACCES", "EPERM", "EIO", "EMFILE", "ENOTDIR", "ENOENT ", "enoent", undefined]) {
      expect(() => statusOf(7, fails(code)), String(code)).toThrow(`a read that failed with ${code}`);
      expect(() => hasEnded(7, fails(code)), String(code)).toThrow(`a read that failed with ${code}`);
    }
    // What is thrown that is no error is thrown on as well, and is itself what is thrown.
    for (const thrown of [null, undefined, "ENOENT", { code: undefined }]) {
      let caught = "nothing";
      try {
        hasEnded(7, () => {
          throw thrown;
        });
      } catch (error) {
        caught = error;
      }
      expect(caught).toBe(thrown);
    }
  });

  it.runIf(process.platform === "linux")(
    "says so of this process, and of one that has ended and been collected",
    () => {
      expect(hasEnded(process.pid)).toBe(false);
      const child = spawnSync(process.execPath, ["-e", ""]);
      expect([child.status, hasEnded(child.pid)]).toEqual([0, true]);
    },
  );
});
