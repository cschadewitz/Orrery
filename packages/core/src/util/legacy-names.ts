/**
 * The names from before the rename to Orrery (0.9). 0.9 read them beside the new ones; since 0.10
 * nothing reads them. What is left here keeps that from failing silently: a variable that is no
 * longer read is named on stderr, and a workspace file whose loss would go unnoticed is moved to
 * its new name once.
 *
 * The old names are marked `rename-keep` so the rename audit allows them.
 */
import { existsSync, linkSync, renameSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { OrreryError } from "../errors.js";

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
 * Move `legacyName` in `dir` to `name`, once: when only the old one is there. Never replaces a
 * file already under the new name. A file that cannot be moved is `CONFIG_INVALID`, since going
 * on would run without what it says. The caller makes sure no older Orrery is using it.
 */
export function moveLegacyFile(
  dir: string,
  name: string,
  legacyName: string,
  warn: (message: string) => void = stderrWarn,
): void {
  const path = join(dir, name);
  const legacy = join(dir, legacyName);
  if (existsSync(path) || !existsSync(legacy)) return;
  try {
    try {
      // A link fails when the new name appeared meanwhile, where a rename would replace it.
      linkSync(legacy, path);
      unlinkSync(legacy);
    } catch (error) {
      if (existsSync(path)) return;
      if (["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EMLINK"].includes((error as NodeJS.ErrnoException).code ?? ""))
        renameSync(legacy, path); // a file system without hard links
      else throw error;
    }
  } catch (error) {
    throw new OrreryError(
      "CONFIG_INVALID",
      `${legacy} is named as before the rename to Orrery and could not be moved to ${name}: ${(error as Error).message}. Rename it, then start again.`,
      { path: legacy },
      { cause: error },
    );
  }
  warn(`moved ${legacy} to ${path}`);
}
