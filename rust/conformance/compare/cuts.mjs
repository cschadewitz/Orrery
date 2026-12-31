/** Where the scenarios cut a line that a kill left half written. This imports nothing, so that its test needs no build. */

/** The first part of an event of a journal, to the middle of its type: how long a line is depends on what it measured. */
export const half = (line) => line.slice(0, line.indexOf('"type"') + 12);
