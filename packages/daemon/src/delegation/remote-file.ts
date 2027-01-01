/**
 * One file from another daemon, whole (#2543, incubating flag `remote-files`): `files.stat`, then
 * `files.read` a piece at a time.
 *
 * - **One version.** Every piece is asked for by the hash the file was described with. The bytes
 *   are hashed as they come, and the last piece is given out only when size and hash are the ones
 *   described: whoever publishes at the last piece never publishes anything else. A file that
 *   changes meanwhile ends in `RemoteFileChanged`; it is for the caller to describe it again.
 * - **Resumed, not started again.** A call that got no answer is repeated for the same bytes. The
 *   `call` it is given proves each new connection to be to the same daemon before it carries one
 *   (`RemoteDaemonClient.onProvenConnections`). Pieces that came are not asked for twice. After a lost
 *   piece the next ones are smaller, so a slow link still gets one through within a call's limit.
 * - **Bounded.** One piece is held in memory. It ends when `signal` aborts, at `deadline`, and when
 *   the other daemon has sent nothing new for `stallMs`.
 */
import { createHash } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { isDeepStrictEqual } from "node:util";
import {
  FILE_MAX_BYTES,
  FILE_PIECE_MAX_BYTES,
  FilesReadResultSchema,
  FilesStatResultSchema,
  type FileRef,
  type FilesStatResult,
  type FileView,
} from "@orrery/protocol";
import { RemoteFault, RemoteUnreachable, type ConnectionCall } from "./remote-client.js";

/** The other daemon has not answered for as long as this file was given. */
export class RemoteFileStalled extends Error {
  override readonly name = "RemoteFileStalled";
}

/** The other daemon does not send the version it described any more. */
export class RemoteFileChanged extends Error {
  override readonly name = "RemoteFileChanged";
}

/** What came is not what was described, or not an answer to what was asked. */
export class RemoteFileInvalid extends Error {
  override readonly name = "RemoteFileInvalid";
}

export interface RemoteFileLimits {
  signal?: AbortSignal | undefined;
  /** When it must be over, as `Date.now()` gives it. */
  deadline?: number;
  /** The longest without anything new from the other daemon. */
  stallMs: number;
  /** The longest for one call. */
  callMs: number;
  /** The first wait after a call without an answer; each further one is twice as long, up to 5 s. */
  retryMs: number;
  /** Whether a lost connection can never be made again. */
  lost?: () => boolean;
}

const SMALLEST_PIECE = 64 * 1024;

/**
 * Calls `call` until it is answered or the limits end it. `params` is asked before each try, with
 * how many went unanswered.
 */
async function answered(
  call: ConnectionCall,
  method: string,
  params: (unanswered: number) => unknown,
  { signal, deadline = Number.POSITIVE_INFINITY, stallMs, callMs, retryMs, lost }: RemoteFileLimits,
): Promise<unknown> {
  const until = Math.min(deadline, Date.now() + stallMs);
  for (let unanswered = 0; ; unanswered++) {
    signal?.throwIfAborted();
    const left = until - Date.now();
    if (left <= 0) throw new RemoteFileStalled(`${method} was not answered in time`);
    try {
      return await call(method, params(unanswered), { timeoutMs: Math.min(callMs, left), signal });
    } catch (error) {
      signal?.throwIfAborted();
      if (!(error instanceof RemoteUnreachable) || lost?.()) throw error;
    }
    const wait = Math.min(retryMs * 2 ** Math.min(unanswered, 10), 5_000, Math.max(0, until - Date.now()));
    await delay(wait, undefined, { signal }).catch(() => signal?.throwIfAborted());
  }
}

/** What the other daemon says the file is, or why it does not send it. */
export async function describeRemoteFile(
  call: ConnectionCall,
  ref: FileRef,
  limits: RemoteFileLimits,
): Promise<FilesStatResult> {
  const answer = FilesStatResultSchema.safeParse(await answered(call, "files.stat", () => ({ ref }), limits));
  if (!answer.success) throw new RemoteFileInvalid("the file was not described");
  // Every piece is asked for by this ref, so it is the one that was named here and no other.
  if (answer.data.file && !isDeepStrictEqual(answer.data.file.ref, ref))
    throw new RemoteFileInvalid("another file was described than the one asked for");
  if (answer.data.file && answer.data.file.size > FILE_MAX_BYTES)
    throw new RemoteFileInvalid("the file is larger than any daemon sends");
  return answer.data;
}

/** The bytes of the version `view` describes, in order, the last piece only once all of them are right. */
export async function* remoteFilePieces(
  call: ConnectionCall,
  { ref, size, contentHash }: Pick<FileView, "ref" | "size" | "contentHash">,
  limits: RemoteFileLimits,
): AsyncGenerator<Buffer, void, undefined> {
  const hash = createHash("sha256");
  let largest = FILE_PIECE_MAX_BYTES;
  let offset = 0;
  while (offset < size) {
    let asked = 0;
    const params = (unanswered: number) => {
      if (unanswered > 0) largest = Math.max(SMALLEST_PIECE, largest / 2);
      asked = Math.min(largest, size - offset);
      return { ref, contentHash, offset, length: asked };
    };
    const answer = FilesReadResultSchema.safeParse(
      await answered(call, "files.read", params, limits).catch((error: unknown) => {
        if (error instanceof RemoteFault && error.code === "FILE_CHANGED")
          throw new RemoteFileChanged("the file changed while it was read");
        throw error;
      }),
    );
    if (!answer.success) throw new RemoteFileInvalid("a piece of the file was not one");
    const piece = Buffer.from(answer.data.data, "base64");
    if (
      answer.data.contentHash !== contentHash ||
      answer.data.offset !== offset ||
      answer.data.size !== size ||
      piece.length !== asked
    )
      throw new RemoteFileInvalid("a piece of the file was not the one asked for");
    hash.update(piece);
    offset += piece.length;
    if (offset === size && hash.copy().digest("hex") !== contentHash)
      throw new RemoteFileInvalid("the file is not the one described");
    yield piece;
  }
  if (size === 0 && hash.digest("hex") !== contentHash)
    throw new RemoteFileInvalid("the file is not the one described");
}
