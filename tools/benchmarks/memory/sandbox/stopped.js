/**
 * What a program of the memory benchmark says of an error that stopped it (#1392): the stage it
 * stopped at and a code, each one of a fixed list, and nothing of the error itself.
 *
 * An error's message can hold what a command wrote, a path, or a value the program was given,
 * and its stack holds the message. The programs here write reports that a job keeps and lines
 * that a job's log keeps, so neither gets an error's text, in whole or in part. Text that is
 * cut to a length, or that is held to the characters or the shape of a code, is still that
 * text.
 *
 * This file stands alone and imports nothing.
 */

/**
 * The codes that are kept of how something failed: the system's names for the errors a step
 * can end with, and `FAILED` for a failure that has none. A code is kept because it is one of
 * these, and not for its shape.
 */
export const CODES = Object.freeze([
  ...["EACCES", "EPERM", "ENOENT", "ENOTDIR", "EISDIR", "EEXIST", "ENOTEMPTY", "EROFS", "ELOOP", "ENAMETOOLONG"],
  ...["ENOSPC", "EIO", "EBUSY", "EINVAL", "EMFILE", "ENFILE", "EAGAIN", "ENOMEM", "EPIPE"],
  ...["EADDRINUSE", "EADDRNOTAVAIL", "ECONNREFUSED", "ECONNRESET", "ENETUNREACH", "EHOSTUNREACH", "ETIMEDOUT"],
  "FAILED",
]);

/** `value` when it is one of `CODES`, and `OTHER` when it is anything else. */
export const code = (value) => (CODES.includes(value) ? value : "OTHER");

/**
 * What is said of an error that stopped a program: `{ stage, code }`. The stage is `stage`
 * when it is one of `stages`, the program's own list, and `unknown` otherwise. The code is the
 * error's when that is one of `CODES`, and `OTHER` otherwise. Nothing else of the error is
 * taken. A report's `error` is read back the same way, whoever wrote it:
 * `stoppedAt(stages, report.error?.stage, report.error)`.
 */
export function stoppedAt(stages, stage, error) {
  let thrown;
  try {
    thrown = error?.code;
  } catch {
    // What cannot be asked for its code has none.
  }
  return { stage: stages.includes(stage) ? stage : "unknown", code: code(thrown) };
}

/** `stoppedAt` as words: `"<stage>" (<code>)`. */
export const where = ({ stage, code: stopped }) => `"${stage}" (${stopped})`;

/**
 * An error that says where a program stopped, and nothing else of what stopped it: `stopped`
 * is `stoppedAt`'s, and the message says the same.
 */
export class Stopped extends Error {
  constructor(stages, stage, error) {
    const at = stoppedAt(stages, stage, error);
    super(`stopped at ${where(at)}`);
    this.name = "Stopped";
    this.stopped = at;
  }
}
