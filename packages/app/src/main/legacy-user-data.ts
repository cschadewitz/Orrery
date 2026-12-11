/**
 * rename-keep-start: this paragraph names the old folders
 * The ORCA -> Orrery rename moved the app's settings folder. Electron names it after the
 * packaged app's name: a 0.8 release kept it in `@orca/app` (`%APPDATA%`, `~/Library/Application
 * Support`, `~/.config`), and a folder named after the product, `ORCA`, sits beside the new one
 * where a build used that name. On the first launch under the new name this copies the saved
 * preferences and remote daemon profiles across, once, from the first old folder that has any,
 * and leaves the old folder where it is.
 * rename-keep-end
 *
 * Those two, and the first-run selection receipt (`first-run/selection.json`), so a workspace
 * set up before the rename reopens without being chosen again. Everything else in the folder
 * is either Chromium's own cache or sealed with a key the new name does not hold. A profile's
 * sealed credential comes across with its profile and is read, or refused and asked for
 * again, exactly as `RemoteProfiles` does today. On Windows the receipt is only trusted when it
 * is private to this user, so the caller passes `writeReceipt` to write it that way; a plain
 * copy would take the new folder's inherited permissions.
 *
 * Compatibility for v0.9.0 only; v0.10.0 removes it with the other old-name reads.
 */
import { cpSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";

/** The product-named folder before the rename. */
export const LEGACY_USER_DATA_NAME = "ORCA"; // rename-keep: the pre-rename settings folder
/** What is carried across. */
export const CARRIED_ITEMS = ["preferences.json", "remote-daemons", "first-run"] as const;
/** The first-run selection receipt, inside `first-run`. */
export const RECEIPT_NAME = "selection.json";
/** Written once the carry has run, so it never runs a second time. */
export const CARRY_MARKER = "legacy-user-data.json";

export type CarryResult = "copied" | "nothing-to-copy" | "already-set-up" | "same-folder";

// rename-keep-start: the 0.8 releases' package-named settings folder
/**
 * The old settings folders for `userData`, in the order they are tried: the 0.8 releases'
 * package-named folder (`<appData>/@orca/app`), then the product-named one beside `userData`.
 */
export function legacyUserDataFolders(userData: string): string[] {
  return [join(dirname(dirname(userData)), "@orca", "app"), join(dirname(userData), LEGACY_USER_DATA_NAME)];
}
// rename-keep-end

export interface CarryOptions {
  /** Old folders to try, first match wins. Default {@link legacyUserDataFolders}. */
  from?: string[];
  /**
   * Writes the first-run receipt's text to `target`, which does not exist; its `first-run`
   * folder may already exist from an interrupted attempt. Default: a plain copy. Windows passes
   * a private, exclusive write.
   */
  writeReceipt?: (target: string, text: string) => void;
}

/** The carry's record: `started` before anything is copied, `done` once everything is. */
interface CarryRecord {
  state?: "started" | "done";
  from: string;
  items?: string[];
}

function readRecord(path: string): CarryRecord | undefined {
  if (!existsSync(path)) return undefined;
  try {
    return JSON.parse(readFileSync(path, "utf8")) as CarryRecord;
  } catch {
    // An unreadable record is treated as finished: never copy over whatever is there.
    return { state: "done", from: "" };
  }
}

/** Settings this folder holds of its own; an empty `first-run` folder holds none. */
function hasOwnSettings(userData: string): boolean {
  return (
    existsSync(join(userData, "preferences.json")) ||
    existsSync(join(userData, "remote-daemons")) ||
    existsSync(join(userData, "first-run", RECEIPT_NAME))
  );
}

/**
 * Copies the old folder's settings into `userData` once.
 *
 * A record is written before anything is copied and marked done after. A launch that finds
 * a `started` record resumes the interrupted attempt and copies only what is still missing,
 * so it never replaces a receipt, profile or preference written since. Without any record,
 * a folder with settings of its own is left alone (`already-set-up`). This includes an rc
 * build that started once before this fix: to carry from 0.8 then, quit Orrery and move
 * `preferences.json`, `remote-daemons` and `first-run` out of the new folder.
 */
export function carryLegacyUserData(userData: string, options: CarryOptions = {}): CarryResult {
  const folders = (options.from ?? legacyUserDataFolders(userData)).filter((folder) => folder !== userData);
  if (folders.length === 0 || basename(userData) === LEGACY_USER_DATA_NAME) return "same-folder";
  const markerPath = join(userData, CARRY_MARKER);
  const record = readRecord(markerPath);
  if (record && record.state !== "started") return "already-set-up";
  if (!record && hasOwnSettings(userData)) return "already-set-up";
  const legacy =
    record?.from && folders.includes(record.from)
      ? record.from
      : folders.find((folder) => CARRIED_ITEMS.some((item) => existsSync(join(folder, item))));
  if (!legacy) return "nothing-to-copy";
  // The receipt goes first, so a receipt that cannot be written privately copies nothing else.
  const items = CARRIED_ITEMS.filter((item) => existsSync(join(legacy, item))).sort(
    (a, b) => Number(b === "first-run") - Number(a === "first-run"),
  );
  mkdirSync(userData, { recursive: true });
  writeFileSync(markerPath, `${JSON.stringify({ state: "started", from: legacy, items }, null, 2)}\n`);
  for (const item of items) {
    if (item === "first-run") {
      // Only the receipt matters in this folder; it is written the way this platform trusts it,
      // and never over a receipt the folder already has.
      const source = join(legacy, item, RECEIPT_NAME);
      const target = join(userData, item, RECEIPT_NAME);
      if (!existsSync(source) || existsSync(target)) continue;
      if (options.writeReceipt) options.writeReceipt(target, readFileSync(source, "utf8"));
      else cpSync(source, target, { errorOnExist: true, force: false });
      continue;
    }
    // Copies what is missing and keeps whatever is already there.
    cpSync(join(legacy, item), join(userData, item), { recursive: true, errorOnExist: false, force: false });
  }
  writeFileSync(markerPath, `${JSON.stringify({ state: "done", from: legacy, items }, null, 2)}\n`);
  return "copied";
}
