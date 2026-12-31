/**
 * What is kept of two plays that did not agree, for whoever looks at them later and elsewhere: all that they did, but
 * without credentials. Each daemon draws its own, so they look like all else that is new on each run (transcript.mjs).
 * That is told by its kind and a number, `<token 1>`. The same text always has the same one, so what belongs together
 * can still be seen, and the two plays can be laid side by side.
 */
import { kindOf, pieces } from "./transcript.mjs";

/** What is new on each run and is a moment, a measure or a number, and no secret. */
const OPEN = /^(time|port|serves|pid|process|measured|tokens|seconds|call)$/;

/** `value` with its drawn texts named. `names` are those that the play has so far. */
export function nameless(value, names, key = undefined) {
  const nameOf = (kind, text) => {
    if (!names.has(text)) names.set(text, `<${kind} ${names.size + 1}>`);
    return names.get(text);
  };
  if (typeof value === "string") {
    const kind = kindOf(key, value);
    if (kind) return nameOf(kind, value);
    return pieces(value)
      .map((piece) =>
        typeof piece === "string" ? piece : OPEN.test(piece.kind) ? piece.value : nameOf(piece.kind, piece.value),
      )
      .join("");
  }
  if (Array.isArray(value)) return value.map((item) => nameless(item, names));
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.entries(value).map(([name, item]) => [nameless(name, names), nameless(item, names, name)]),
  );
}

/** Two plays, why they were not taken for the same, and where they differ. */
export function receiptOf({ why, left, right, differences }) {
  const [ofLeft, ofRight] = [new Map(), new Map()];
  return {
    why,
    left: nameless(left, ofLeft),
    right: nameless(right, ofRight),
    differences: differences.map((one) => ({
      path: nameless(one.path, ofLeft),
      left: nameless(one.left, ofLeft),
      right: nameless(one.right, ofRight),
    })),
  };
}
