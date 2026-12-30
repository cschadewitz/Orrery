/**
 * What a launcher tells the daemon it starts through the environment, once: the desktop app's update
 * attempt, its launch token, and its addon for new files. `update-bootstrap.ts` and `owned-fs-addon-env.ts`
 * take them out of `process.env` while they load, so that nothing this process starts inherits them. The Rust daemon that takes this process's place
 * (`rust-daemon.ts`) needs them, so `main.ts` imports this first, and they are kept for that one use:
 * by `orrery serve` with `ORRERY_DAEMON_IMPL=rust`, until they are handed on or dropped. Any other
 * command and the TypeScript daemon keep nothing.
 */
const ONE_TIME = [
  "ORRERY_UPDATE_ATTEMPT",
  "ORRERY_UPDATE_LAUNCH",
  "ORRERY_MANAGED_UPDATE_CONTROL",
  "ORRERY_MANAGED_UPDATE_ADDON",
  "ORRERY_OWNED_FS_ADDON",
] as const;

let kept: NodeJS.ProcessEnv = {};
if (process.env.ORRERY_DAEMON_IMPL === "rust" && process.argv.includes("serve"))
  for (const name of ONE_TIME) if (process.env[name] !== undefined) kept[name] = process.env[name];

/** Those values, for the caller alone: they are not kept here any more. */
export function takeOneTimeEnv(): NodeJS.ProcessEnv {
  const taken = kept;
  kept = {};
  return taken;
}
