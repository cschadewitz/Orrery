/** The one-time carry of settings from the pre-rename userData folder (src/main/legacy-user-data.ts). */
import { afterEach, beforeEach, expect, test } from "vitest";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  CARRY_MARKER,
  carryLegacyUserData,
  LEGACY_USER_DATA_NAME,
  STAGING_PREFIX,
} from "../src/main/legacy-user-data.js";

let appData: string;
let legacy: string;
let userData: string;
beforeEach(() => {
  appData = mkdtempSync(join(tmpdir(), "legacy-user-data-"));
  legacy = join(appData, LEGACY_USER_DATA_NAME);
  userData = join(appData, "Orrery");
  mkdirSync(join(legacy, "remote-daemons", "credentials"), { recursive: true });
  writeFileSync(join(legacy, "preferences.json"), '{"theme":"dark"}\n');
  writeFileSync(join(legacy, "remote-daemons", "profiles.json"), '{"version":1,"profiles":[]}\n');
  writeFileSync(join(legacy, "remote-daemons", "credentials", "p1.credential"), "sealed");
  mkdirSync(join(legacy, "first-run"));
  writeFileSync(join(legacy, "first-run", "selection.json"), '{"version":1}\n');
  writeFileSync(join(legacy, "admission-intents.enc"), "sealed with the old name's key");
  mkdirSync(join(legacy, "Cache"));
});
afterEach(() => rmSync(appData, { recursive: true, force: true }));

const read = (...parts: string[]) => readFileSync(join(...parts), "utf8");

test("copies preferences, remote daemons and the first-run receipt into a new, empty folder and leaves the old one", () => {
  expect(carryLegacyUserData(userData)).toBe("copied");
  expect(read(userData, "preferences.json")).toBe('{"theme":"dark"}\n');
  expect(read(userData, "remote-daemons", "profiles.json")).toBe('{"version":1,"profiles":[]}\n');
  expect(read(userData, "remote-daemons", "credentials", "p1.credential")).toBe("sealed");
  expect(read(userData, "first-run", "selection.json")).toBe('{"version":1}\n');
  // Nothing else comes across, and nothing leaves the old folder.
  expect(existsSync(join(userData, "admission-intents.enc"))).toBe(false);
  expect(existsSync(join(userData, "Cache"))).toBe(false);
  expect(read(legacy, "preferences.json")).toBe('{"theme":"dark"}\n');
  expect(existsSync(join(legacy, "remote-daemons", "profiles.json"))).toBe(true);
});

test("counts a folder Chromium already made, with none of the carried items, as empty", () => {
  mkdirSync(join(userData, "GPUCache"), { recursive: true });
  expect(carryLegacyUserData(userData)).toBe("copied");
  expect(existsSync(join(userData, "preferences.json"))).toBe(true);
});

test("runs once: a later launch never copies again, even after the settings are reset", () => {
  expect(carryLegacyUserData(userData)).toBe("copied");
  rmSync(join(userData, "preferences.json"));
  rmSync(join(userData, "remote-daemons"), { recursive: true });
  rmSync(join(userData, "first-run"), { recursive: true });
  expect(carryLegacyUserData(userData)).toBe("already-set-up");
  expect(existsSync(join(userData, "preferences.json"))).toBe(false);
  expect(existsSync(join(userData, CARRY_MARKER))).toBe(true);
});

test("never overwrites settings the new folder already has", () => {
  mkdirSync(userData);
  writeFileSync(join(userData, "preferences.json"), '{"theme":"light"}\n');
  expect(carryLegacyUserData(userData)).toBe("already-set-up");
  expect(read(userData, "preferences.json")).toBe('{"theme":"light"}\n');
  expect(existsSync(join(userData, "remote-daemons"))).toBe(false);
});

test("does nothing without an old folder, or when the folder never changed name", () => {
  rmSync(legacy, { recursive: true });
  expect(carryLegacyUserData(userData)).toBe("nothing-to-copy");
  expect(existsSync(userData)).toBe(false);
  expect(carryLegacyUserData(legacy)).toBe("same-folder");
});

test("copies whichever of the items the old folder has", () => {
  rmSync(join(legacy, "remote-daemons"), { recursive: true });
  rmSync(join(legacy, "first-run"), { recursive: true });
  expect(carryLegacyUserData(userData)).toBe("copied");
  expect(existsSync(join(userData, "preferences.json"))).toBe(true);
  expect(existsSync(join(userData, "remote-daemons"))).toBe(false);
});

// rename-keep-start: the 0.8 releases' package-named settings folder
// A packaged 0.8 release kept its settings in `<appData>/@orca/app`, named after the app's package,
// and a 0.9 one keeps them in `<appData>/@orrery/app` (#2134: the Windows upgrade check found 0.9
// looking only beside its own folder).
const package08 = () => join(appData, "@orca", "app");
// rename-keep-end
test("finds a 0.8 release's package-named folder from a package-named new folder", () => {
  const packaged = join(appData, "@orrery", "app");
  const old = package08();
  mkdirSync(join(old, "first-run"), { recursive: true });
  writeFileSync(join(old, "preferences.json"), '{"theme":"dark"}\n');
  writeFileSync(join(old, "first-run", "selection.json"), '{"version":1}\n');
  rmSync(legacy, { recursive: true });
  expect(carryLegacyUserData(packaged)).toBe("copied");
  expect(read(packaged, "preferences.json")).toBe('{"theme":"dark"}\n');
  expect(read(packaged, "first-run", "selection.json")).toBe('{"version":1}\n');
  expect(JSON.parse(read(packaged, CARRY_MARKER)).from).toBe(old);
  expect(existsSync(join(old, "preferences.json"))).toBe(true);
});

test("tries the 0.8 package-named folder before the product-named one", () => {
  const packaged = join(appData, "@orrery", "app");
  mkdirSync(package08(), { recursive: true });
  writeFileSync(join(package08(), "preferences.json"), '{"theme":"light"}\n');
  expect(carryLegacyUserData(packaged)).toBe("copied");
  expect(read(packaged, "preferences.json")).toBe('{"theme":"light"}\n');
  expect(existsSync(join(packaged, "remote-daemons"))).toBe(false);
});

test("hands the first-run receipt to writeReceipt instead of copying the folder", () => {
  writeFileSync(join(legacy, "first-run", "other.json"), "not carried");
  const written: [string, string][] = [];
  const result = carryLegacyUserData(userData, {
    from: [legacy],
    writeReceipt: (target, text) => {
      written.push([target, text]);
      mkdirSync(join(userData, "first-run"));
      writeFileSync(target, text);
    },
  });
  expect(result).toBe("copied");
  expect(written).toEqual([[join(userData, "first-run", "selection.json"), '{"version":1}\n']]);
  expect(existsSync(join(userData, "first-run", "other.json"))).toBe(false);
  expect(read(userData, "remote-daemons", "profiles.json")).toBe('{"version":1,"profiles":[]}\n');
});

test("an interrupted receipt write is retried on the next launch, after the folder was made", () => {
  let fail = true;
  const writeReceipt = (target: string, text: string) => {
    // As the Windows writer: the private folder first, then the file.
    if (!existsSync(join(userData, "first-run"))) mkdirSync(join(userData, "first-run"), { recursive: true });
    if (fail) throw new Error("interrupted");
    writeFileSync(target, text, { flag: "wx" });
  };
  expect(() => carryLegacyUserData(userData, { from: [legacy], writeReceipt })).toThrow("interrupted");
  // The receipt went first, so nothing else came across, and the record says the carry started.
  expect(existsSync(join(userData, "preferences.json"))).toBe(false);
  expect(JSON.parse(read(userData, CARRY_MARKER)).state).toBe("started");
  fail = false;
  expect(carryLegacyUserData(userData, { from: [legacy], writeReceipt })).toBe("copied");
  expect(read(userData, "first-run", "selection.json")).toBe('{"version":1}\n');
  expect(read(userData, "preferences.json")).toBe('{"theme":"dark"}\n');
  expect(JSON.parse(read(userData, CARRY_MARKER)).state).toBe("done");
  expect(carryLegacyUserData(userData, { from: [legacy], writeReceipt })).toBe("already-set-up");
});

test("resuming never replaces a receipt, profile or preference written since the interrupted attempt", () => {
  mkdirSync(userData);
  writeFileSync(join(userData, CARRY_MARKER), JSON.stringify({ state: "started", from: legacy, items: [] }));
  // The app started with defaults after the failure and the person set things up again.
  writeFileSync(join(userData, "preferences.json"), '{"theme":"light"}\n');
  mkdirSync(join(userData, "first-run"));
  writeFileSync(join(userData, "first-run", "selection.json"), '{"version":1,"new":true}\n');
  mkdirSync(join(userData, "remote-daemons"));
  writeFileSync(join(userData, "remote-daemons", "profiles.json"), '{"version":1,"profiles":["new"]}\n');
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "preferences.json")).toBe('{"theme":"light"}\n');
  expect(read(userData, "first-run", "selection.json")).toBe('{"version":1,"new":true}\n');
  expect(read(userData, "remote-daemons", "profiles.json")).toBe('{"version":1,"profiles":["new"]}\n');
  // An item is placed whole or not at all: the person's own remote-daemons folder is left as it is.
  expect(existsSync(join(userData, "remote-daemons", "credentials"))).toBe(false);
  expect(JSON.parse(read(userData, CARRY_MARKER)).state).toBe("done");
});

test("a truncated record is resumed, never read as a finished carry", () => {
  mkdirSync(userData);
  writeFileSync(join(userData, CARRY_MARKER), '{"state":"sta');
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "preferences.json")).toBe('{"theme":"dark"}\n');
  expect(read(userData, "first-run", "selection.json")).toBe('{"version":1}\n');
  expect(JSON.parse(read(userData, CARRY_MARKER))).toMatchObject({ state: "done", from: legacy });
});

test("a partly staged copy is cleared and the item placed whole on resume", () => {
  mkdirSync(userData);
  writeFileSync(join(userData, CARRY_MARKER), JSON.stringify({ state: "started", from: legacy, items: [] }));
  // An attempt cut off while copying: half a profiles file in staging, half a record beside the marker.
  const stage = join(userData, `${STAGING_PREFIX}0b1c2d3e`);
  mkdirSync(join(stage, "remote-daemons"), { recursive: true });
  writeFileSync(join(stage, "remote-daemons", "profiles.json"), '{"version":1,"prof');
  writeFileSync(join(userData, `${CARRY_MARKER}.0b1c2d3e.tmp`), '{"state":"do');
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "remote-daemons", "profiles.json")).toBe('{"version":1,"profiles":[]}\n');
  expect(read(userData, "remote-daemons", "credentials", "p1.credential")).toBe("sealed");
  expect(readdirSync(userData).filter((name) => name.startsWith(".legacy-carry-") || name.endsWith(".tmp"))).toEqual(
    [],
  );
});

test("records and items are only ever placed whole: no partial file is left in place by a failed copy", () => {
  // A copy that fails part-way leaves nothing at the item's real path, so a resume copies it again.
  rmSync(join(legacy, "first-run"), { recursive: true });
  writeFileSync(join(legacy, "remote-daemons", "credentials", "p2.credential"), "sealed too");
  chmodSync(join(legacy, "remote-daemons", "credentials", "p2.credential"), 0o000);
  const root = process.getuid?.() === 0;
  if (!root) {
    expect(() => carryLegacyUserData(userData, { from: [legacy] })).toThrow();
    expect(existsSync(join(userData, "remote-daemons"))).toBe(false);
    expect(JSON.parse(read(userData, CARRY_MARKER)).state).toBe("started");
  }
  chmodSync(join(legacy, "remote-daemons", "credentials", "p2.credential"), 0o600);
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "remote-daemons", "credentials", "p2.credential")).toBe("sealed too");
});

test("an empty first-run folder is not a setting of the new folder's own", () => {
  mkdirSync(join(userData, "first-run"), { recursive: true });
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "first-run", "selection.json")).toBe('{"version":1}\n');
});

test("an rc build that already started keeps its own settings until they are moved out", () => {
  // Before this fix the carry found nothing and wrote no record; the rc then saved its defaults.
  mkdirSync(join(userData, "first-run"), { recursive: true });
  writeFileSync(join(userData, "preferences.json"), "{}\n");
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("already-set-up");
  expect(read(userData, "preferences.json")).toBe("{}\n");
  // The documented way to carry from 0.8 then: quit, and move those items out of the new folder.
  rmSync(join(userData, "preferences.json"));
  rmSync(join(userData, "first-run"), { recursive: true });
  expect(carryLegacyUserData(userData, { from: [legacy] })).toBe("copied");
  expect(read(userData, "preferences.json")).toBe('{"theme":"dark"}\n');
});

test("startup carries only in the instance that holds the single-instance lock, before settings are read", () => {
  // Two launches at once must not both run the carry: each would clear the other's staging as
  // abandoned. The lock is taken first, the carry is guarded by it, and preferences are read after.
  const source = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  const lock = source.indexOf("const primary = app.requestSingleInstanceLock();");
  const guard = source.indexOf("if (app.isPackaged && primary) {");
  const carry = source.indexOf("carryLegacyUserData(");
  const preferences = source.indexOf("new PreferencesFile(");
  expect(lock).toBeGreaterThan(-1);
  expect(source.indexOf("requestSingleInstanceLock(")).toBe(source.lastIndexOf("requestSingleInstanceLock("));
  expect(lock).toBeLessThan(guard);
  expect(guard).toBeLessThan(carry);
  expect(carry).toBeLessThan(preferences);
});
