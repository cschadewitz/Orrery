/**
 * Hooks (#1936, experimental flag `hooks`; docs/hooks.md): keeping an envelope within its size
 * bound (`HOOK_LIMITS.envelopeBytes`, or `envelopeFullBytes` under `payload: full`), in UTF-8
 * bytes of the exact document the hook receives.
 *
 * An envelope over its bound is never cut mid-value. Values are left out whole, one at a time, in
 * a fixed order, until it fits, and each is named in `limits.truncated`, as hook telemetry leaves
 * an oversized report out whole and says so (#1145):
 *
 * 1. content text (`payload: full` only), largest first: `payload.prompt.text` is listed, and the
 *    content's length and digest remain;
 * 2. the trailing items of lists, the largest list first, keeping the longest prefix that fits:
 *    `payload.paths[3:57]` says items 3 up to 57 (the list's original length) were left out;
 * 3. the text of text fields, largest first: the text becomes empty, its length remains, and the
 *    field's path is listed (once, if its text was already cut).
 *
 * Lists come before text fields because a list is what grows without bound; a text field is
 * already cut to `HOOK_LIMITS.textChars`, and is left out only if the lists alone were not enough.
 *
 * What is left after that (ids, the run and step context, the daemon) is never left out. An
 * envelope that still does not fit is not sent at all; the caller decides what that means for
 * the hook (`buildHookEnvelope` returns `too-large`).
 */
import type { Omissible } from "./envelope-fields.js";

/**
 * Leave values out of `truncated`'s envelope until `measure()` is at most `bound`. Mutates the
 * values the omissibles hold and `truncated`. Returns the size it ended at.
 */
export function boundEnvelope(
  omissible: readonly Omissible[],
  truncated: string[],
  bound: number,
  measure: () => number,
): number {
  let size = measure();
  if (size <= bound) return size;

  for (const candidate of largestFirst(omissible, "content")) {
    delete candidate.holder.text;
    truncated.push(`${candidate.path}.text`);
    if ((size = measure()) <= bound) return size;
  }

  for (const candidate of largestFirst(omissible, "list")) {
    const { list, items, path } = candidate;
    const total = items.length;
    if (total === 0) continue;
    const marker = truncated.push("") - 1;
    const keep = (count: number) => {
      list.length = count;
      for (let index = 0; index < count; index++) list[index] = items[index];
      truncated[marker] = `${path}[${count}:${total}]`;
      return measure();
    };
    // An item the contract allows takes at least two bytes and its comma, and keeping one more
    // adds at most one digit to the marker, so the size grows with the count kept: the longest
    // prefix that fits is found by halving.
    let low = 0;
    let high = total - 1;
    let best = -1;
    while (low <= high) {
      const mid = (low + high) >>> 1;
      if (keep(mid) <= bound) {
        best = mid;
        low = mid + 1;
      } else high = mid - 1;
    }
    size = keep(Math.max(best, 0));
    if (best >= 0) return size;
  }

  for (const candidate of largestFirst(omissible, "text")) {
    candidate.holder.text = "";
    if (!truncated.includes(candidate.path)) truncated.push(candidate.path);
    if ((size = measure()) <= bound) return size;
  }

  return size;
}

/** The omissibles of one kind, the one holding the most bytes first; ties keep document order. */
function largestFirst<K extends Omissible["kind"]>(
  omissible: readonly Omissible[],
  kind: K,
): Extract<Omissible, { kind: K }>[] {
  const weigh = (candidate: Omissible): number =>
    Buffer.byteLength(JSON.stringify(candidate.kind === "list" ? candidate.items : (candidate.holder.text ?? "")));
  return omissible
    .filter((candidate): candidate is Extract<Omissible, { kind: K }> => candidate.kind === kind)
    .map((candidate) => ({ candidate, weight: weigh(candidate) }))
    .sort((a, b) => b.weight - a.weight)
    .map(({ candidate }) => candidate);
}
