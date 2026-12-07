/**
 * The native, directory-bound creation of a new file on macOS and Windows (#1034), where Node has
 * no `openat`/`mkdirat` and no handle-relative create. The desktop app ships the addon
 * (`packages/app/native/diagnostics/owned-fs.c`) and names it to the daemon it starts
 * (`ORRERY_OWNED_FS_ADDON`, read once by the CLI at startup). Without it, nothing changes: a new
 * file on those platforms stays on the best-effort compatibility path, recorded as such.
 */
import { createRequire } from "node:module";
import { isAbsolute } from "node:path";

/** What the addon's `create` settles with: 0 created, 1 not dispatched, 2 failed without effect, 3 effect unknown. */
export interface OwnedFsNativeResult {
  code: 0 | 1 | 2 | 3;
  message: string;
}

export interface OwnedFsNativeAddon {
  /**
   * Open `anchor` and check it is the directory `identity` (`dev:ino`, as Node's bigint stat
   * reports it) on the open handle; make each of `names` through the open directory above it;
   * create `file` exclusively through the last one and write all of `content`.
   */
  create(
    anchor: string,
    identity: string,
    names: string[],
    file: string,
    content: Buffer,
  ): Promise<OwnedFsNativeResult>;
}

let addon: OwnedFsNativeAddon | undefined;

/** Platforms where the addon replaces the compatibility path. Linux binds in JavaScript. */
export function ownedFsNativePlatform(platform: NodeJS.Platform = process.platform): boolean {
  return platform === "darwin" || platform === "win32";
}

/**
 * Load the addon at `path` (absolute) for this process. Returns whether it is in use: a wrong
 * platform, a path that is not absolute, a file that does not load or does not have the
 * expected shape leaves the compatibility path in place.
 */
export function loadOwnedFsNativeAddon(path: string): boolean {
  if (!ownedFsNativePlatform() || !isAbsolute(path)) return false;
  try {
    const loaded = createRequire(import.meta.url)(path) as { create?: unknown; ownedFsVersion?: unknown };
    if (typeof loaded.create !== "function" || loaded.ownedFsVersion !== 1) return false;
    addon = loaded as OwnedFsNativeAddon;
    return true;
  } catch {
    return false;
  }
}

/** The loaded addon, when this platform uses one. */
export function ownedFsNativeAddon(): OwnedFsNativeAddon | undefined {
  return ownedFsNativePlatform() ? addon : undefined;
}

/** For tests: use `value` (or none) as the loaded addon. */
export function setOwnedFsNativeAddonForTest(value: OwnedFsNativeAddon | undefined): void {
  addon = value;
}
