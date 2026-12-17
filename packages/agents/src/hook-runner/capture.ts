/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): what
 * the runner keeps of a command hook's output.
 *
 * - stdout: every byte up to `HOOK_LIMITS.stdoutBytes`. One byte more is over the bound: the
 *   capture says so once, keeps nothing further, and the run fails without waiting for the rest.
 * - stderr: only its head, `STDERR_HEAD_BYTES`, is kept and the rest is read and dropped, so a
 *   chatty hook never blocks on a full pipe. The head is wide enough that any secret value up to
 *   8 KiB starting inside the 2,000 characters kept is seen whole by redaction (`stderrReason`).
 */
import type { Readable } from "node:stream";
import { HOOK_LIMITS, redactSecretValues } from "@orrery/core";

/** The stderr bytes read before redaction: 2,000 characters of up to 4 UTF-8 bytes, plus 8 KiB. */
export const STDERR_HEAD_BYTES = HOOK_LIMITS.stderrChars * 4 + 8 * 1024;

export interface StdoutCapture {
  /** Whether more than the bound arrived. */
  readonly over: boolean;
  /** What was kept; empty once over the bound. */
  bytes(): Buffer;
}

/** Keep `stream` up to `limit` bytes; `onOver` is called once if more arrives. */
export function captureStdout(stream: Readable, limit: number, onOver: () => void): StdoutCapture {
  const chunks: Buffer[] = [];
  let size = 0;
  let over = false;
  stream.on("data", (chunk: Buffer) => {
    if (over) return;
    size += chunk.length;
    if (size > limit) {
      over = true;
      chunks.length = 0;
      onOver();
      return;
    }
    chunks.push(chunk);
  });
  // A pipe torn down by a kill may report an error; the run's own state says why.
  stream.on("error", () => undefined);
  return {
    get over() {
      return over;
    },
    bytes: () => Buffer.concat(chunks),
  };
}

/** Keep the first `limit` bytes of `stream` and drain the rest. */
export function captureHead(stream: Readable, limit: number): { bytes(): Buffer } {
  const chunks: Buffer[] = [];
  let size = 0;
  stream.on("data", (chunk: Buffer) => {
    if (size >= limit) return;
    const kept = chunk.subarray(0, limit - size);
    chunks.push(kept);
    size += kept.length;
  });
  stream.on("error", () => undefined);
  return { bytes: () => Buffer.concat(chunks) };
}

/** Cut `text` to `max` UTF-16 units without splitting a surrogate pair. */
export function cutChars(text: string, max: number): string {
  if (text.length <= max) return text;
  const end = /[\uD800-\uDBFF]/.test(text[max - 1]!) ? max - 1 : max;
  return text.slice(0, end);
}

/** stderr as kept: decoded, every value in `redact` replaced, then cut to 2,000 characters. */
export function stderrReason(head: Buffer, redact: readonly string[]): string {
  return cutChars(redactSecretValues(head.toString("utf8"), redact), HOOK_LIMITS.stderrChars);
}
