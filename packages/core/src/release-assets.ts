/**
 * Shipped asset paths (`${ORRERY_RELEASE}` in a config's `templates:` and `workflows:`), resolved
 * against the concrete managed release the process runs from. One implementation for every
 * reader: the CLI's bootstrap and commands load with it, and the daemon's template catalog reads
 * with it (#1235).
 */
import { realpath } from "node:fs/promises";
import type { OrreryConfig } from "./config.js";
import { OrreryError } from "./errors.js";

/** The placeholder a config writes for the managed release's directory. */
export const RELEASE_PLACEHOLDER = "${ORRERY_RELEASE}";
/**
 * The placeholder before the rename, which servers set up on 0.8 have in their configs. Refused
 * since 0.10: left as it is, it matches no file, and the server would run without the shipped
 * workflows it names (#1824). A managed update validates the config first, so the server stays
 * on the release it runs until the config is changed.
 */
const LEGACY_RELEASE_PLACEHOLDER = "${ORCA_RELEASE}"; // rename-keep: the 0.8 config placeholder, refused by name

/** Whether `path` names the managed release. */
export function hasReleasePlaceholder(path: string): boolean {
  return path.includes(RELEASE_PLACEHOLDER);
}

/** `path` with every release placeholder removed. */
export function withoutReleasePlaceholders(path: string): string {
  return path.replaceAll(RELEASE_PLACEHOLDER, "");
}

/** Resolve shipped paths once; a running process never follows the moving release pointer. */
export async function releaseAssets(
  config: Pick<OrreryConfig, "templates" | "workflows">,
): Promise<Pick<OrreryConfig, "templates" | "workflows">> {
  const release = process.env.ORRERY_RELEASE ? await realpath(process.env.ORRERY_RELEASE) : undefined;
  const paths = (items: string[]) =>
    items.map((path) => {
      if (path.includes(LEGACY_RELEASE_PLACEHOLDER))
        throw new OrreryError(
          "CONFIG_INVALID",
          `${path}: write ${RELEASE_PLACEHOLDER} instead of ${LEGACY_RELEASE_PLACEHOLDER} in the config's workflows and templates (the old name is not read since 0.10)`,
        );
      if (!hasReleasePlaceholder(path)) return path;
      if (!release) throw new Error("ORRERY_RELEASE must name a concrete managed release");
      // A callback returns the directory literally: no `$&`/`$$` replacement patterns apply to it.
      return path.replaceAll(RELEASE_PLACEHOLDER, () => release);
    });
  return { templates: paths(config.templates), workflows: paths(config.workflows) };
}
