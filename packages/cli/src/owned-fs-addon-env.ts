/**
 * Loads the directory-bound file creation addon on macOS and Windows (#1034, `@orrery/agents`
 * `owned-fs-native.ts`): from `ORRERY_OWNED_FS_ADDON`, which the desktop app sets for the daemon it
 * starts, or from the Windows server bundle's own files. A side-effect module imported first by
 * `main.ts`, so the variable is taken out of the environment before anything could pass it to an agent.
 */
import { loadOwnedFsNativeAddon } from "@orrery/agents";
import { serverOwnedFsAddon } from "@orrery/protocol/first-run-fence";

const path = process.env.ORRERY_OWNED_FS_ADDON;
delete process.env.ORRERY_OWNED_FS_ADDON;
const own = serverOwnedFsAddon();
if (path) loadOwnedFsNativeAddon(path);
// The bundle always ships this one, so its absence is worth a line. New files are still written,
// on the best-effort path the run records as `compatibility`.
else if (own && !loadOwnedFsNativeAddon(own))
  console.error(`orrery: ${own} did not load; new files are created without the directory-bound check`);
