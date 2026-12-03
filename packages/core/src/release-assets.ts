/**
 * Shipped asset paths (`${ORCA_RELEASE}` in a config's `templates:` and `workflows:`), resolved
 * against the concrete managed release the process runs from. One implementation for every
 * reader: the CLI's bootstrap and commands load with it, and the daemon's template catalog reads
 * with it (#1235).
 */
import { realpath } from "node:fs/promises";
import type { OrcaConfig } from "./config.js";

/** Resolve shipped paths once; a running process never follows the moving release pointer. */
export async function releaseAssets(
  config: Pick<OrcaConfig, "templates" | "workflows">,
): Promise<Pick<OrcaConfig, "templates" | "workflows">> {
  const release = process.env.ORCA_RELEASE ? await realpath(process.env.ORCA_RELEASE) : undefined;
  const paths = (items: string[]) =>
    items.map((path) => {
      if (!path.includes("${ORCA_RELEASE}")) return path;
      if (!release) throw new Error("ORCA_RELEASE must name a concrete managed release");
      return path.replaceAll("${ORCA_RELEASE}", release);
    });
  return { templates: paths(config.templates), workflows: paths(config.workflows) };
}
