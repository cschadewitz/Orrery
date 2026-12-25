/** `--share 2/4`: one machine's part of the work, when several do it together. */

/**
 * The items of `share` (`"2/4"` is the second of four), or all of them without one. The heaviest are
 * dealt out first, so that the shares take about as long as each other. The order stays as it was.
 */
export function shareOf(items, share, weight = () => 1) {
  if (!share) return items;
  const [, own, of] = /^([1-9]\d*)\/([1-9]\d*)$/.exec(share)?.map(Number) ?? [];
  if (!own || own > of) throw new Error(`--share is a part and a number of parts, as in 2/4: ${share}`);
  const parts = Array.from({ length: of }, () => ({ load: 0, items: new Set() }));
  for (const item of [...items].sort((a, b) => weight(b) - weight(a))) {
    const lightest = parts.reduce((least, part) => (part.load < least.load ? part : least));
    lightest.items.add(item);
    lightest.load += weight(item);
  }
  return items.filter((item) => parts[own - 1].items.has(item));
}
