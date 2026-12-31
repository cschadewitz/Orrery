/** When two plays are the same. This imports nothing, so that its test needs no build. */

/** How many decisions of a play its daemon noted too late, by the daemon's own log: the run had stopped. */
export function notedLate({ transcript }) {
  const late = ({ line, fields }) =>
    line?.endsWith("WARN  permission audit append failed") && fields?.error?.code === "RUN_STATE";
  return transcript.flatMap(({ value }) => value?.stderr ?? []).filter(late).length;
}

/**
 * Whether what `played` left is as it should be, which had `differences` from the first daemon. A decision noted too
 * late is a fault of the `rust` daemon even where the other one lost the same: the two are equal then.
 */
export const isSame = (played, differences, rust) =>
  differences.length === 0 && played.troubles.length === 0 && !(rust && notedLate(played) > 0);
