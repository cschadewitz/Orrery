/**
 * Reads a file another program wrote, as bytes, and takes no more of it than a limit (#1392).
 *
 * The programs of the memory benchmark that judge a job's files (qualify.js) read files they
 * did not write. A file is read only where its name is an ordinary file itself: no link is
 * followed, and a directory, a pipe or a device is not a file. And it is read only up to a
 * limit, which is held **while it is read**. The size a file is said to have is not asked: a
 * file can grow after it was asked, and some files say a size they do not have. So the read
 * itself stops: at most one byte past the limit is ever taken from a file, which is the byte
 * that shows it is too large.
 *
 * This file stands alone and imports only Node's own.
 */
import { closeSync, constants, openSync, fstatSync, readSync } from "node:fs";

/** The most that is asked of a file at once. */
const CHUNK = 1024 * 1024;

const limitOf = (limit) => {
  if (!Number.isSafeInteger(limit) || limit < 0) throw new TypeError("a limit is a whole number of bytes");
  return limit;
};

/**
 * The bytes of the open file `fd` from where it stands to its end, where those are at most
 * `limit` bytes, and `null` where there are more. At most `limit + 1` bytes are taken from
 * the file either way.
 */
export function atMost(fd, limit) {
  limitOf(limit);
  const chunks = [];
  let taken = 0;
  for (;;) {
    const chunk = Buffer.allocUnsafe(Math.min(limit + 1 - taken, CHUNK));
    const got = readSync(fd, chunk, 0, chunk.length, null);
    if (got === 0) return Buffer.concat(chunks, taken);
    taken += got;
    if (taken > limit) return null;
    chunks.push(chunk.subarray(0, got));
  }
}

/**
 * The bytes of the file at `path`, where it is an ordinary file itself (no link is followed)
 * of at most `limit` bytes. Throws with a code where it is not: the system's where it could
 * not be opened or read, `EINVAL` where it is not an ordinary file, and `FAILED` where it
 * holds more than `limit` bytes.
 */
export function ordinaryFile(path, limit) {
  limitOf(limit);
  let fd;
  try {
    fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    if (!fstatSync(fd).isFile()) throw Object.assign(new Error("not an ordinary file"), { code: "EINVAL" });
    const bytes = atMost(fd, limit);
    if (bytes === null) throw Object.assign(new Error("too large"), { code: "FAILED" });
    return bytes;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}
