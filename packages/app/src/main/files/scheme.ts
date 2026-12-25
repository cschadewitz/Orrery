/**
 * What an `orrery-file:` address answers (#2537): the bytes of one file, as an `img`, `audio` or
 * `video` element asks for them, and nothing a page could do more with.
 *
 * - Only image, audio and video types are served, under the type the daemon checked, with
 *   `nosniff`, `no-store` and a policy that lets the response load and run nothing.
 * - A small image is checked against its hash before any of it is answered.
 * - Anything else is answered as it arrives, so a video starts before all of it is here. **Those
 *   bytes are not yet checked against the hash**: the hash is of the whole file, so it can only be
 *   checked once every piece is here. When this answer reaches its last bytes and every piece is
 *   here, they are held back until the hash matches; if it does not, the element gets an error and
 *   nothing is kept. A video somebody only jumped around in is never all here and so is shown
 *   unchecked: as trustworthy as the connection it came over, no more.
 * - Failures carry a sentence in the body and never what the daemon said. An address that is not
 *   good for the asker gets the same empty 404 whatever the reason (`remote-files.ts`).
 */
import { FILE_PIECE_MAX_BYTES, type FileView } from "@orrery/protocol";
import { FileFailure, type FileFailureKind } from "./failure.js";
import { byteRange } from "./ranges.js";
import type { FileTransfer } from "./transfer.js";

/** Up to here an image is fetched and checked before it is answered. */
export const CHECKED_FIRST_MAX_BYTES = 4 * 1024 * 1024;

/** One chunk of a streamed answer. */
const CHUNK_BYTES = 256 * 1024;

/** How many pieces past the one being sent are fetched, so playing does not wait for each. */
const PIECES_AHEAD = 2;

const STATUS: Record<FileFailureKind, number> = {
  changed: 409,
  damaged: 502,
  refused: 403,
  unavailable: 503,
  storage: 500,
  closed: 404,
};

const GUARDS = {
  "x-content-type-options": "nosniff",
  "cache-control": "no-store",
  "content-security-policy": "default-src 'none'; sandbox",
};

export interface ShownFile {
  readonly view: FileView;
  readonly transfer: FileTransfer;
  readonly ended: AbortSignal;
}

/** Every answer that is not a file. */
export function refusal(status: number, sentence?: string, headers: Record<string, string> = {}): Response {
  return new Response(sentence ?? null, {
    status,
    headers: { ...GUARDS, ...(sentence ? { "content-type": "text/plain; charset=utf-8" } : {}), ...headers },
  });
}

/** The type a page may show, without parameters, or `undefined`. */
export function shownMediaType(mediaType: string): string | undefined {
  const essence = mediaType.split(";", 1)[0]!.trim().toLowerCase();
  return /^(image|audio|video)\/[a-z0-9][a-z0-9!#$&^_.+-]*$/.test(essence) ? essence : undefined;
}

export async function answer(request: Pick<Request, "method" | "headers">, file: ShownFile): Promise<Response> {
  const { view, transfer, ended } = file;
  if (request.method !== "GET") return refusal(405, undefined, { allow: "GET" });
  const type = shownMediaType(view.mediaType);
  if (!type) return refusal(415, "This kind of file is not shown in the page.");
  try {
    if (transfer.failure) throw transfer.failure;
    if (type.startsWith("image/") && view.size <= CHECKED_FIRST_MAX_BYTES) await transfer.whole(ended);
  } catch (error) {
    if (ended.aborted) return refusal(404);
    const failure = error instanceof FileFailure ? error : new FileFailure("storage", error);
    return refusal(STATUS[failure.kind], failure.message);
  }
  const range = byteRange(request.headers.get("range"), view.size);
  if (range === "unsatisfiable")
    return refusal(416, undefined, { "accept-ranges": "bytes", "content-range": `bytes */${view.size}` });
  const { start, end } = range ?? { start: 0, end: view.size };
  return new Response(bytes(file, start, end), {
    status: range ? 206 : 200,
    headers: {
      ...GUARDS,
      "content-type": type,
      "accept-ranges": "bytes",
      "content-length": String(end - start),
      ...(range ? { "content-range": `bytes ${start}-${end - 1}/${view.size}` } : {}),
    },
  });
}

/**
 * Bytes `[start, end)`, fetched only as the element takes them: a paused video stops asking.
 * Answered before the first piece is here, because a load the element gives up can be seen only
 * once it has its answer (Electron says so by cancelling the stream), and each jump in a video
 * gives one up.
 */
function bytes({ transfer, ended }: ShownFile, start: number, end: number): ReadableStream<Uint8Array> {
  const cancelled = new AbortController();
  const signal = AbortSignal.any([ended, cancelled.signal]);
  const lastPiece = Math.floor((end - 1) / FILE_PIECE_MAX_BYTES);
  let at = start;
  let asked = Math.floor(start / FILE_PIECE_MAX_BYTES);
  return new ReadableStream<Uint8Array>(
    {
      async pull(controller) {
        try {
          if (at < end) {
            const index = Math.floor(at / FILE_PIECE_MAX_BYTES);
            const here = transfer.piece(index, "interactive", signal);
            while (asked < Math.min(lastPiece, index + PIECES_AHEAD))
              // A piece fetched ahead that fails is asked for again when it is needed.
              transfer.piece(++asked, "background", signal).catch(() => undefined);
            await here;
            const to = Math.min(end, at + CHUNK_BYTES, (index + 1) * FILE_PIECE_MAX_BYTES);
            const chunk = await transfer.read(at, to - at);
            if (to === end && transfer.complete) await transfer.checked();
            signal.throwIfAborted();
            controller.enqueue(chunk);
            at = to;
          }
          if (at === end) controller.close();
        } catch (error) {
          cancelled.abort();
          controller.error(error);
        }
      },
      cancel() {
        cancelled.abort();
      },
    },
    { highWaterMark: 0 },
  );
}
