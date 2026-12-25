/** What a scenario needs that not every system has. */

/** A scenario that cannot be played here. `compare.mjs` names it and goes on with the next. */
export class Left extends Error {}

/** Say that the scenario cannot be played on macOS, and why. */
export function needsOtherThanMac(why) {
  if (process.platform === "darwin") throw new Left(why);
}

/** Say that the scenario cannot be played on Windows, and why: no shell, no named pipes, no file modes. */
export function needsPosix(why) {
  if (process.platform === "win32") throw new Left(why);
}

/** Say that the scenario is about something that Orrery has on Linux alone. */
export function needsLinux(why) {
  if (process.platform !== "linux") throw new Left(why);
}
