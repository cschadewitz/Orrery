/** The one-time carry of settings from the pre-rename userData folder (src/main/legacy-user-data.ts). */
import { afterEach, beforeEach, expect, test } from "vitest";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CARRY_MARKER, carryLegacyUserData, LEGACY_USER_DATA_NAME } from "../src/main/legacy-user-data.js";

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
  // What was still missing comes across.
  expect(read(userData, "remote-daemons", "credentials", "p1.credential")).toBe("sealed");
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
