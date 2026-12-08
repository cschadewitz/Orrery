/** Private HTTPS feed credentials are read only in main, from an operator-provisioned file. */
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import electronUpdater from "electron-updater";
import { feedInstalledIdentity } from "@orrery/protocol/update-go-back";
import type { UpdateDriver } from "./updates.js";
import type { VerifiedDownload } from "./update-provenance.js";
/**
 * Release candidates are offered only to installs that opt in with ORRERY_UPDATE_PRERELEASE=1
 * (internal and preview testers). Everyone else ignores a prerelease even if a feed offers
 * one; the feed's stable ring never does. Downgrades stay refused either way.
 */
export function acceptsVersion(version: string, env: NodeJS.ProcessEnv = process.env): boolean {
  return !version.includes("-") || env.ORRERY_UPDATE_PRERELEASE === "1";
}

/**
 * Where the feed credential is read from, in order. `ORRERY_UPDATE_TOKEN_FILE` when it is set,
 * and nothing else then. Without it, `%LOCALAPPDATA%\\Orrery\\feed-token.txt`, then the same
 * file in the folder the app had before the rename, for v0.9.0 only.
 */
export function feedTokenFiles(env: NodeJS.ProcessEnv = process.env): string[] {
  if (env.ORRERY_UPDATE_TOKEN_FILE) return [env.ORRERY_UPDATE_TOKEN_FILE];
  if (!env.LOCALAPPDATA) return [];
  const current = join(env.LOCALAPPDATA, "Orrery", "feed-token.txt");
  const legacy = join(env.LOCALAPPDATA, "ORCA", "feed-token.txt"); // rename-keep: the pre-rename folder
  return current === legacy ? [current] : [current, legacy];
}

/** The first of `files` that exists, trimmed; a missing file moves on to the next. */
export function readFeedToken(files: string[]): string {
  for (const file of files) {
    let text: string;
    try {
      text = readFileSync(file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
    return text.trim();
  }
  return "";
}

/** The one installer an update's metadata names, the way electron-updater's NSIS updater picks it. */
export function installerEntry(info: {
  files?: readonly { url: string; sha512: string }[];
}): { url: string; sha512: string } | undefined {
  const installers = (info.files ?? []).filter((file) => {
    try {
      return new URL(file.url, "https://feed.invalid/").pathname.toLowerCase().endsWith(".exe");
    } catch {
      return false;
    }
  });
  // More than one installer is ambiguous: record nothing rather than guess which was verified.
  return installers.length === 1 ? installers[0] : undefined;
}

export interface UpdateDriverOptions {
  /**
   * Called after electron-updater downloaded and verified an installer against the feed's
   * authenticated metadata (#995): the provenance a later go-back binds the predecessor to.
   * Never called for a download that failed or whose metadata named no single installer. Its
   * failure never fails the download.
   */
  onVerifiedDownload?: (download: VerifiedDownload) => Promise<unknown>;
  /**
   * Called with the verified installer right before it is launched (#995): the launch receipt.
   * Bounded and best effort: a failure or a slow call never stops the install. Only a call that
   * resolves `"recorded"` before {@link BEFORE_LAUNCH_MS} is accepted: then, and only then, the
   * driver hands `launchId` to the installer it launches ({@link UPDATE_LAUNCH_ID_ENV}). A call
   * still running at the deadline is aborted through `signal`; if its write lands anyway, it
   * names a launch id no installer was ever given, so nothing can bind to it.
   */
  beforeLaunch?: (launch: {
    appVersion: string;
    arch: string;
    file: string;
    /** Fresh for each launch; the receipt is written under it and never replaces another. */
    launchId: string;
    /** The go-back record prepared in time for this install (#995), if any. */
    goBackRecordId?: string;
    signal: AbortSignal;
  }) => Promise<unknown>;
  /**
   * Hands an accepted launch to the update supervisor instead of electron-updater's own
   * detached spawn (#995): `update-supervisor.ts`, which observes the installer's exit and is
   * the only producer of installation completion records. Called only for a launch whose
   * receipt was accepted before {@link BEFORE_LAUNCH_MS}. The handoff has one owner at a time:
   *
   * - `launched` (the supervisor acknowledged that the installer runs): the driver quits the app;
   * - `refused` (nothing was launched): the driver installs the ordinary way, unproven;
   * - `unknown`, or a failure after the spawn was issued: the installer may be running, so the
   *   driver reports the outcome as unknown and never starts a second installer.
   *
   * If the call has not issued its spawn by {@link BEFORE_LAUNCH_MS}, the driver aborts `signal`
   * (checked synchronously right before the spawn, so no supervisor can start afterwards) and
   * falls back. Once `onSpawned` was called, the driver waits for the answer, which the
   * supervisor module bounds itself.
   */
  supervise?: (launch: {
    launchId: string;
    appVersion: string;
    arch: string;
    file: string;
    /** electron-updater's own NSIS arguments for a silent install. */
    arguments: string[];
    signal: AbortSignal;
    onSpawned: () => void;
  }) => Promise<"launched" | "refused" | "unknown">;
  /** Quits the app once the supervisor owns the install; required with `supervise`. */
  quit?: () => void;
}

/** How long `beforeLaunch` may take before the install goes ahead without it. */
export const BEFORE_LAUNCH_MS = 30_000;

/**
 * The environment variable that carries the accepted launch id to the installer (#995).
 * electron-updater spawns the installer with this process's environment, so it is set, with no
 * I/O, right before `quitAndInstall`, and only for a receipt committed and accepted in time.
 * A later completion record must name this id; a receipt under any other id is not eligible.
 */
export const UPDATE_LAUNCH_ID_ENV = "ORRERY_UPDATE_LAUNCH_ID";

export function updateDriver(
  packaged: boolean,
  platform: string,
  arch: string,
  driverOptions: UpdateDriverOptions = {},
): UpdateDriver | undefined {
  if (!packaged || platform !== "win32" || !["x64", "arm64"].includes(arch)) return undefined;
  let updater: InstanceType<typeof electronUpdater.NsisUpdater> | undefined;
  let feedUrl = "";
  let offered: { version: string; files?: readonly { url: string; sha512: string }[] } | undefined;
  let downloaded: { appVersion: string; file: string } | undefined;
  const get = () => {
    if (updater) return updater;
    const url = new URL(process.env.ORRERY_UPDATE_URL ?? "https://updates.invalid/");
    if (url.protocol !== "https:" || url.username || url.password || url.search || url.hash)
      throw new Error("Invalid update feed");
    feedUrl = url.href;
    const token = readFeedToken(feedTokenFiles());
    if (!token || /[\r\n]/.test(token)) throw new Error("Missing feed credential");
    updater = new electronUpdater.NsisUpdater({
      provider: "generic",
      url: url.href,
      channel: `latest-${arch}`,
      requestHeaders: { Authorization: `Bearer ${token}` },
    });
    updater.autoDownload = false;
    updater.autoInstallOnAppQuit = false;
    updater.allowPrerelease = false;
    updater.allowDowngrade = false;
    updater.logger = null;
    // Check/download promises carry errors into Updates; consume the EventEmitter error too.
    updater.on("error", () => undefined);
    return updater;
  };
  return {
    async check() {
      // Re-read rotated credentials on each retry/check.
      updater = undefined;
      offered = undefined;
      downloaded = undefined;
      const result = await get().checkForUpdates();
      if (!result || !acceptsVersion(result.updateInfo.version)) return undefined;
      if (!result.isUpdateAvailable) return undefined;
      offered = result.updateInfo;
      return result.updateInfo.version;
    },
    async download(progress) {
      const instance = get();
      const listener = (p: { percent: number }) => progress(p.percent);
      instance.on("download-progress", listener);
      let files: string[];
      try {
        files = await instance.downloadUpdate();
      } finally {
        instance.off("download-progress", listener);
      }
      // electron-updater resolved only after it checked the file's SHA-512 against `offered`.
      const entry = offered && installerEntry(offered);
      const file = (files ?? []).filter((path) => path.toLowerCase().endsWith(".exe"));
      if (offered && entry && file.length === 1) downloaded = { appVersion: offered.version, file: file[0]! };
      if (driverOptions.onVerifiedDownload && offered && entry && file.length === 1)
        await driverOptions
          .onVerifiedDownload({
            appVersion: offered.version,
            arch,
            sha512: entry.sha512,
            // The channel file's extra keys ride along on electron-updater's parsed UpdateInfo.
            installedIdentity: feedInstalledIdentity(offered as unknown as Record<string, unknown>),
            feedUrl,
            file: file[0]!,
          })
          .catch(() => undefined);
    },
    async install(options = {}) {
      let instance: InstanceType<typeof electronUpdater.NsisUpdater>;
      try {
        instance = get();
      } catch {
        // Positive proof: quitAndInstall was never invoked.
        return "not-launched";
      }
      // Never let an earlier launch's id reach this installer.
      delete process.env[UPDATE_LAUNCH_ID_ENV];
      if (driverOptions.beforeLaunch && downloaded) {
        const controller = new AbortController();
        const launch = {
          ...downloaded,
          arch,
          launchId: randomUUID(),
          ...(options.goBackRecordId ? { goBackRecordId: options.goBackRecordId } : {}),
          signal: controller.signal,
        };
        const deadline = Symbol("deadline");
        let timer: ReturnType<typeof setTimeout> | undefined;
        const result = await Promise.race([
          driverOptions.beforeLaunch(launch).catch(() => undefined),
          new Promise<typeof deadline>((resolve) => (timer = setTimeout(() => resolve(deadline), BEFORE_LAUNCH_MS))),
        ]);
        clearTimeout(timer);
        // Accepted only from the result received before the deadline; anything else is inert.
        if (result === "recorded") {
          process.env[UPDATE_LAUNCH_ID_ENV] = launch.launchId;
          if (driverOptions.supervise && driverOptions.quit) {
            const quit = driverOptions.quit;
            // The arguments electron-updater's NsisUpdater.doInstall passes for a silent install.
            const args = ["--updated", "/S", ...(options.relaunch !== false ? ["--force-run"] : [])];
            const handoff = new AbortController();
            let spawned = false;
            const pending = driverOptions
              .supervise({
                launchId: launch.launchId,
                appVersion: launch.appVersion,
                arch,
                file: launch.file,
                arguments: args,
                signal: handoff.signal,
                onSpawned: () => (spawned = true),
              })
              // A failure before the spawn launched nothing; after it, nobody can tell.
              .catch(() => (spawned ? "unknown" : "refused"));
            const late = Symbol("late");
            let supervisorTimer: ReturnType<typeof setTimeout> | undefined;
            let outcome = await Promise.race([
              pending,
              new Promise<typeof late>(
                (resolve) => (supervisorTimer = setTimeout(() => resolve(late), BEFORE_LAUNCH_MS)),
              ),
            ]);
            clearTimeout(supervisorTimer);
            if (outcome === late) {
              // Revoke first: after this no supervisor can start. One already started owns the
              // handoff until it answers.
              handoff.abort();
              outcome = spawned ? await pending : "refused";
            }
            if (outcome === "launched") {
              // The supervisor owns the installer now; this app only has to get out of its way.
              setImmediate(quit);
              return "launched";
            }
            if (outcome !== "refused") throw new Error("Installer outcome is unknown");
          }
        } else controller.abort();
      }
      return new Promise<"launched">((_resolve, reject) => {
        let settled = false;
        const failed = () => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          instance.off("error", failed);
          reject(new Error("Installer outcome is unknown"));
        };
        // Electron-updater errors and timeout do not prove the installer never launched.
        const timer = setTimeout(failed, 10000);
        instance.once("error", failed);
        try {
          // Silent, then relaunch the updated app: "Restart to update" asks nothing more. The
          // installer's interactive pages would stop on the per-user/per-machine choice, and
          // "all users" elevates into a second, per-machine install beside this one.
          // An install on quit (#566) does not start the app again: the person closed it.
          instance.quitAndInstall(true, options.relaunch !== false);
        } catch {
          failed();
        }
      });
    },
  };
}
