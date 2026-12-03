/**
 * What `/proc` says of a process, for the memory benchmark's tests that have to see that one
 * has ended (a proxy that was killed, a helper a command left behind, the processes of the
 * work's account). Linux only: there is no `/proc` to read elsewhere.
 *
 * A test that cannot look at a process has not seen it end. So the only failures to read that
 * are taken for "not there" are the two the kernel gives for a process that does not exist;
 * any other is thrown, and the test that asked fails.
 */
import { readFileSync } from "node:fs";

/** The ways reading a file of `/proc/<pid>` fails that say there is no such process. */
export const GONE = ["ENOENT", "ESRCH"];

/**
 * The `/proc/<pid>/status` of a process, or null where there is no such process: it was never
 * there, or it went between a listing and this read. `read` is `readFileSync` where none is
 * given.
 */
export function statusOf(pid, read = readFileSync) {
  try {
    return read(`/proc/${pid}/status`, "utf8");
  } catch (error) {
    if (GONE.includes(error?.code)) return null;
    throw error;
  }
}

/**
 * Whether a process has ended: it is gone, or is left only as one that has ended and that
 * whoever inherited it has not collected yet.
 */
export function hasEnded(pid, read = readFileSync) {
  const status = statusOf(pid, read);
  return status === null || /^State:\s+[ZX]/m.test(status);
}
