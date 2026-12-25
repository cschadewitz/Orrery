/**
 * Whose value wins for one field of a tracker item (#348): the three owners of the ownership
 * matrix (`TrackerFieldOwner`), as one decision over what was last agreed, what the tracker says
 * now and what Orrery wants.
 */
import type { TrackerFieldOwner } from "../model/trackers.js";

/**
 * - `none`: both sides already agree.
 * - `take`: the tracker's value is the one to keep.
 * - `write`: Orrery's value goes to the tracker, guarded by the revision that was read. `replaces`
 *   is true when that undoes an edit someone made there, which must be shown.
 * - `conflict`: both sides changed it. Nothing is written until a person chooses.
 */
export type FieldDecision =
  { action: "none" } | { action: "take" } | { action: "write"; replaces: boolean } | { action: "conflict" };

/** Equality of JSON values. A list of plain strings is a set: its order means nothing. */
export function sameFieldValue(a: unknown, b: unknown): boolean {
  return JSON.stringify(canonical(a)) === JSON.stringify(canonical(b));
}

function canonical(value: unknown): unknown {
  if (Array.isArray(value)) {
    const items = value.map(canonical);
    return items.map((item) => JSON.stringify(item)).sort();
  }
  if (value !== null && typeof value === "object")
    return Object.entries(value)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
      .map(([k, v]) => [k, canonical(v)]);
  return value;
}

export function decideField(
  owner: TrackerFieldOwner,
  values: { agreed: unknown; tracker: unknown; orrery: unknown },
): FieldDecision {
  if (sameFieldValue(values.tracker, values.orrery)) return { action: "none" };
  const trackerChanged = !sameFieldValue(values.tracker, values.agreed);
  const orreryChanged = !sameFieldValue(values.orrery, values.agreed);
  switch (owner) {
    case "human":
      return { action: "take" };
    case "orrery":
      return { action: "write", replaces: trackerChanged };
    case "reconciled":
      if (trackerChanged && orreryChanged) return { action: "conflict" };
      return trackerChanged ? { action: "take" } : { action: "write", replaces: false };
  }
}
