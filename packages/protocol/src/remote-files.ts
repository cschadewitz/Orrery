/**
 * Node-only. The flag check of remote files (#2533) for the desktop app's main process, which may
 * import only `@orrery/protocol` and so asks the one registry (packages/core/src/features.ts)
 * through here. The shapes on the wire are in `files.ts`, in the ordinary barrel.
 */
import { featureEnabled, type FeatureContext } from "@orrery/core";

/** The workstream's flag. */
export const REMOTE_FILES_FLAG = "remote-files";

/** Whether remote files are on in this process. Off unless `ORRERY_INCUBATING` names them. */
export function remoteFilesEnabled(features?: FeatureContext): boolean {
  return featureEnabled(REMOTE_FILES_FLAG, features);
}
