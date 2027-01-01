/**
 * The `Range` header a media element sends, against a file of a known size (#2537). One range is
 * answered; a header that is not one readable `bytes` range is ignored, as RFC 9110 allows, and
 * the whole file is the answer.
 */

/** `[start, end)` of the file, or that the range asks for bytes the file does not have. */
export type ByteRange = { start: number; end: number } | "unsatisfiable" | undefined;

export function byteRange(header: string | null, size: number): ByteRange {
  const match = /^\s*bytes=\s*(\d*)-(\d*)\s*$/i.exec(header ?? "");
  if (!match) return undefined;
  const [, first, last] = match;
  if (first === "") {
    if (last === "") return undefined;
    // The last so many bytes.
    const length = Number(last);
    return length === 0 || size === 0 ? "unsatisfiable" : { start: Math.max(0, size - length), end: size };
  }
  const start = Number(first);
  if (last !== "" && Number(last) < start) return undefined;
  if (start >= size) return "unsatisfiable";
  return { start, end: last === "" ? size : Math.min(Number(last) + 1, size) };
}
