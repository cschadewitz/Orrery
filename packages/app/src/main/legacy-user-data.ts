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
 * Kept after v0.10.0 dropped the other old names: a 0.8 app may update straight to this one.
 */
import { randomUUID } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";

/** The product-named folder before the rename. */
export const LEGACY_USER_DATA_NAME = "ORCA"; // rename-keep: the pre-rename settings folder
/** What is carried across. */
export const CARRIED_ITEMS = ["preferences.json", "remote-daemons", "first-run"] as const;
/** The first-run selection receipt, inside `first-run`. */
export const RECEIPT_NAME = "selection.json";
/** Written once the carry has run, so it never runs a second time. */
export const CARRY_MARKER = "legacy-user-data.json";
/** Staging folders for an item on its way into place, inside the new folder. */
export const STAGING_PREFIX = ".legacy-carry-";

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
    const record = JSON.parse(readFileSync(path, "utf8")) as CarryRecord;
    return record && typeof record === "object" ? record : { state: "started", from: "" };
  } catch {
    // Records are replaced atomically, so this is damage, not a finished carry. Resuming is
    // safe: it only places what is missing and never replaces anything already there.
    return { state: "started", from: "" };
  }
}

/** Replaces the record in one step, so a launch never reads half of one. */
function writeRecord(path: string, record: CarryRecord): void {
  const temporary = `${path}.${randomUUID()}.tmp`;
  writeFileSync(temporary, `${JSON.stringify(record, null, 2)}\n`, { flag: "wx" });
  renameSync(temporary, path);
}

/** Settings this folder holds of its own; an empty `first-run` folder holds none. */
function hasOwnSettings(userData: string): boolean {
  return (
    existsSync(join(userData, "preferences.json")) ||
    existsSync(join(userData, "remote-daemons")) ||
    existsSync(join(userData, "first-run", RECEIPT_NAME))
  );
}

/** Scratch left by an interrupted carry: staged copies and unplaced records. */
function removeScratch(userData: string): void {
  for (const name of readdirSync(userData))
    if (name.startsWith(STAGING_PREFIX) || (name.startsWith(`${CARRY_MARKER}.`) && name.endsWith(".tmp")))
      rmSync(join(userData, name), { recursive: true, force: true });
}

/**
 * Copies the old folder's settings into `userData` once.
 *
 * A record is placed (atomically) before anything is copied and replaced by a done record
 * after. Each item is copied whole into a staging folder inside `userData` and then renamed
 * into place, and only where nothing is there yet, so an item is either absent or complete.
 * A launch that finds a started (or damaged) record resumes: it clears the interrupted
 * attempt's staging and places only what is still missing, so a receipt, profile or
 * preference saved since is never replaced. Without any record, a folder with settings of its
 * own is left alone (`already-set-up`). That includes an rc build that started once before
 * this fix: to carry from 0.8 then, quit Orrery and move `preferences.json`, `remote-daemons`
 * and `first-run` from the new folder to a backup folder (do not delete them), then start it.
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
  removeScratch(userData);
  writeRecord(markerPath, { state: "started", from: legacy, items });
  for (const item of items) {
    if (item === "first-run") {
      // Only the receipt matters in this folder; it is written the way this platform trusts it,
      // and never over a receipt the folder already has.
      const source = join(legacy, item, RECEIPT_NAME);
      const target = join(userData, item, RECEIPT_NAME);
      if (!existsSync(source) || existsSync(target)) continue;
      if (options.writeReceipt) options.writeReceipt(target, readFileSync(source, "utf8"));
      else place(userData, source, target);
      continue;
    }
    const target = join(userData, item);
    if (!existsSync(target)) place(userData, join(legacy, item), target);
  }
  writeRecord(markerPath, { state: "done", from: legacy, items });
  return "copied";
}

/** Copies `source` whole into a private staging folder, then renames it to `target`. */
function place(userData: string, source: string, target: string): void {
  const stage = join(userData, `${STAGING_PREFIX}${randomUUID()}`);
  mkdirSync(stage, { mode: 0o700 });
  try {
    const staged = join(stage, basename(target));
    cpSync(source, staged, { recursive: true, errorOnExist: true, force: false });
    mkdirSync(dirname(target), { recursive: true, mode: 0o700 });
    if (!existsSync(target)) renameSync(staged, target);
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
}
