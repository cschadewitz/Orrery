/** What a scenario needs that not every system has. */

/** A scenario that cannot be played here. `compare.mjs` names it and goes on with the next. */
export class Left extends Error {}

/** Say that the scenario cannot be played on Windows, and why: no shell, no named pipes, no file modes. */
export function needsPosix(why) {
  if (process.platform === "win32") throw new Left(why);
}
