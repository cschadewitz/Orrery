/**
 * Which file on disk holds a stored body now (#2534), without reading it: for a reader that keeps a
 * body it has checked and must know whether the store still has that same file. Undefined when there
 * is none. A file that was replaced, written to or touched has another identity, so the reader reads
 * and checks it again. It says nothing about whether the bytes are right: reading them does.
 */
import { stat } from "node:fs/promises";

export async function bodyIdentity(file: string): Promise<string | undefined> {
  const found = await stat(file, { bigint: true }).catch((error: unknown) => {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  });
  return found?.isFile()
    ? [found.dev, found.ino, found.size, found.mtimeNs, found.ctimeNs].map(String).join(":")
    : undefined;
}
