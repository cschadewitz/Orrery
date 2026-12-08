/**
 * Loads the desktop app's directory-bound file creation addon on macOS and Windows (#1034,
 * `@orrery/agents` `owned-fs-native.ts`), from `ORRERY_OWNED_FS_ADDON`, which the app sets for the
 * daemon it starts. A side-effect module imported first by `main.ts`, so the variable is taken
 * out of the environment before anything could pass it to an agent.
 */
import { loadOwnedFsNativeAddon } from "@orrery/agents";

const path = process.env.ORRERY_OWNED_FS_ADDON;
delete process.env.ORRERY_OWNED_FS_ADDON;
if (path) loadOwnedFsNativeAddon(path);
