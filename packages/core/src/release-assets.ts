/**
 * Shipped asset paths (`${ORRERY_RELEASE}` in a config's `templates:` and `workflows:`), resolved
 * against the concrete managed release the process runs from. One implementation for every
 * reader: the CLI's bootstrap and commands load with it, and the daemon's template catalog reads
 * with it (#1235).
 */
import { realpath } from "node:fs/promises";
import type { OrreryConfig } from "./config.js";

/** Resolve shipped paths once; a running process never follows the moving release pointer. */
export async function releaseAssets(
  config: Pick<OrreryConfig, "templates" | "workflows">,
): Promise<Pick<OrreryConfig, "templates" | "workflows">> {
  const release = process.env.ORRERY_RELEASE ? await realpath(process.env.ORRERY_RELEASE) : undefined;
  const paths = (items: string[]) =>
    items.map((path) => {
      if (!path.includes("${ORRERY_RELEASE}")) return path;
      if (!release) throw new Error("ORRERY_RELEASE must name a concrete managed release");
      return path.replaceAll("${ORRERY_RELEASE}", release);
    });
  return { templates: paths(config.templates), workflows: paths(config.workflows) };
}
