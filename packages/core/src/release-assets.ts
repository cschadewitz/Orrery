/**
 * Shipped asset paths (`${ORRERY_RELEASE}` in a config's `templates:` and `workflows:`), resolved
 * against the concrete managed release the process runs from. One implementation for every
 * reader: the CLI's bootstrap and commands load with it, and the daemon's template catalog reads
 * with it (#1235).
 */
import { realpath } from "node:fs/promises";
import type { OrreryConfig } from "./config.js";
import { warnLegacyName } from "./util/legacy-names.js";

/** The placeholder a config writes for the managed release's directory. */
export const RELEASE_PLACEHOLDER = "${ORRERY_RELEASE}";
/**
 * The placeholder before the rename. Servers set up on 0.8 have it in their configs, so it is
 * read as {@link RELEASE_PLACEHOLDER}, with a warning, until 0.10; nothing writes it (#1824).
 */
export const LEGACY_RELEASE_PLACEHOLDER = "${ORCA_RELEASE}"; // rename-keep: the 0.8 config placeholder, read until 0.10

/** Both spellings, matched in one pass so an inserted directory is never scanned again. */
const RELEASE_PLACEHOLDERS = /\$\{(?:ORRERY|ORCA)_RELEASE\}/g; // rename-keep: the 0.8 placeholder, read until 0.10

/** Whether `path` names the managed release, under the new or the old placeholder. */
export function hasReleasePlaceholder(path: string): boolean {
  return path.includes(RELEASE_PLACEHOLDER) || path.includes(LEGACY_RELEASE_PLACEHOLDER);
}

/** `path` with every release placeholder, new or old, removed. */
export function withoutReleasePlaceholders(path: string): string {
  return path.replaceAll(RELEASE_PLACEHOLDER, "").replaceAll(LEGACY_RELEASE_PLACEHOLDER, "");
}

/** Resolve shipped paths once; a running process never follows the moving release pointer. */
export async function releaseAssets(
  config: Pick<OrreryConfig, "templates" | "workflows">,
  warn?: (message: string) => void,
): Promise<Pick<OrreryConfig, "templates" | "workflows">> {
  const release = process.env.ORRERY_RELEASE ? await realpath(process.env.ORRERY_RELEASE) : undefined;
  const paths = (items: string[]) =>
    items.map((path) => {
      if (!hasReleasePlaceholder(path)) return path;
      if (!release) throw new Error("ORRERY_RELEASE must name a concrete managed release");
      if (path.includes(LEGACY_RELEASE_PLACEHOLDER))
        warnLegacyName(
          `placeholder:${LEGACY_RELEASE_PLACEHOLDER}`,
          `warning: ${LEGACY_RELEASE_PLACEHOLDER} in the config's workflows/templates is deprecated, write ${RELEASE_PLACEHOLDER} instead (read until 0.10)`,
          warn,
        );
      // A callback returns the directory literally: no `$&`/`$$` replacement patterns apply to it.
      return path.replace(RELEASE_PLACEHOLDERS, () => release);
    });
  return { templates: paths(config.templates), workflows: paths(config.workflows) };
}
