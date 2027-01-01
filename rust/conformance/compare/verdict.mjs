/** When two plays are the same. This imports nothing, so that its test needs no build. */

/** How many decisions of a play its daemon could not note, by the daemon's own log: the run had stopped. */
export function notedLate({ transcript }) {
  const late = ({ line, fields }) =>
    line?.endsWith("WARN  permission audit append failed") && fields?.error?.code === "RUN_STATE";
  return transcript.flatMap(({ value }) => value?.stderr ?? []).filter(late).length;
}

/**
 * Whether the two plays are as they should be, with `differences` between them. A decision that is not in its run's
 * log is a fault of either daemon, even where both lost the same and nothing differs.
 */
export const isSame = (left, right, differences) =>
  differences.length === 0 && right.troubles.length === 0 && notedLate(left) === 0 && notedLate(right) === 0;
