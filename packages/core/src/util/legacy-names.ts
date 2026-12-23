/**
 * The names from before the rename to Orrery (0.9). 0.9 read them beside the new ones; since 0.10
 * a person's settings under an old name are not read, and a variable that is ignored is named on
 * stderr. What Orrery itself recorded in a workspace under an old name is used where it is.
 *
 * The old names are marked `rename-keep` so the rename audit allows them.
 */
import { existsSync } from "node:fs";
import { join } from "node:path";

/** The prefix of every environment variable Orrery reads. */
export const ENV_PREFIX = "ORRERY_";
/** The prefix before the rename. Not read since 0.10. */
export const LEGACY_ENV_PREFIX = "ORCA_"; // rename-keep: named in the warning that it is no longer read

const stderrWarn = (message: string): void => void process.stderr.write(`${message}\n`);

/**
 * Say which variables in `env` are set only under their name from before the rename, and so are
 * ignored. One whose new name is set too is not mentioned: a server's launcher sets both, for
 * the releases on either side of the rename. Names only, never values. Returns those names.
 */
export function warnIgnoredLegacyEnv(
  env: NodeJS.ProcessEnv = process.env,
  warn: (message: string) => void = stderrWarn,
): string[] {
  const ignored = Object.keys(env).filter(
    (name) =>
      name.startsWith(LEGACY_ENV_PREFIX) && env[ENV_PREFIX + name.slice(LEGACY_ENV_PREFIX.length)] === undefined,
  );
  if (ignored.length)
    warn(
      `warning: ${ignored.join(", ")} ignored: since 0.10 only the ${ENV_PREFIX} names are read (docs/UPDATING.md, "Renaming from ORCA")`, // rename-keep: the section's title
    );
  return ignored;
}

/**
 * The file to use for `name` in `dir`: `legacyName` when only that one exists, otherwise `name`.
 * For a workspace's own records that must outlive an update that is rolled back: moved to the
 * new name, the release from before the rename that resumes would not find them. So they are read
 * and written where they are, and a workspace without one gets the current name.
 */
export function pathInPlace(dir: string, name: string, legacyName: string): string {
  const path = join(dir, name);
  const legacy = join(dir, legacyName);
  return !existsSync(path) && existsSync(legacy) ? legacy : path;
}
