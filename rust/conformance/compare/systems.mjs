/** What a scenario needs that not every system has. */
import { networkInterfaces } from "node:os";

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

/**
 * Say that the scenario needs these addresses of the loopback interface beside 127.0.0.1, as clients that come from
 * elsewhere. Linux and Windows have all of 127.0.0.0/8, and macOS those that somebody added.
 */
export function needsAddresses(...addresses) {
  if (process.platform !== "darwin") return;
  const own = Object.values(networkInterfaces()).flatMap((all) => all.map(({ address }) => address));
  const missing = addresses.filter((address) => !own.includes(address));
  if (missing.length > 0)
    throw new Left(`it needs \`sudo ifconfig lo0 alias ${missing[0]}\`, and so for ${missing.length} addresses`);
}

/** Whether a run can have a checkout of its own (`workspace.isolateRoots`). Elsewhere every start is refused with it. */
export const OWN_CHECKOUTS = process.platform === "linux";
