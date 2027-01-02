/** When two plays are the same. This imports nothing, so that its test needs no build. */

/** How many decisions of a play its daemon could not note, by the daemon's own log: the run had stopped. */
export function notedLate({ transcript }) {
  const late = ({ line, fields }) =>
    line?.endsWith("WARN  permission audit append failed") && fields?.error?.code === "RUN_STATE";
  return transcript.flatMap(({ value }) => value?.stderr ?? []).filter(late).length;
}

/** Whether an answer says that its daemon stopped at a time limit, and so holds only what it had by then. */
export const ranOutOfTime = ({ body }) => body?.result?.truncated === "deadline";

/** How many answers of a play are such parts still, after they were asked for again. */
export const cutShort = ({ transcript }) =>
  transcript.filter(({ value }) => typeof value === "object" && value !== null && ranOutOfTime(value)).length;

/** What a play waited for and never saw, by the steps that waited. It has only what was there by then. */
export const neverCame = ({ transcript }) => transcript.filter(({ value }) => value?.timedOut).map(({ step }) => step);

/**
 * Whether the two plays are as they should be, with `differences` between them. A decision that is not in its run's
 * log is a fault of either daemon, even where both lost the same and nothing differs. Where both answered with a
 * part or never came to what was waited for, even the same, the whole was never compared.
 */
export const isSame = (left, right, differences) =>
  differences.length === 0 &&
  right.troubles.length === 0 &&
  [left, right].every((play) => notedLate(play) === 0 && cutShort(play) === 0 && neverCame(play).length === 0);
