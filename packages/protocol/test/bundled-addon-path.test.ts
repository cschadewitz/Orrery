/** Where a bundled daemon looks for its Windows addons (#2413): never outside the server's release directory. */
import { pathToFileURL } from "node:url";
import { join, resolve } from "node:path";
import { expect, it } from "vitest";
import { bundledAddonPath, serverOwnedFsAddon } from "../src/first-run-windows.js";

const root = resolve("release");

it("looks inside the server bundle's own directory", () => {
  const bundle = pathToFileURL(join(root, "orrery-daemon.mjs")).href;
  expect(bundledAddonPath("first_run_windows", bundle, true, "x64")).toBe(
    join(root, "native", "diagnostics", "win32-x64", "first_run_windows.node"),
  );
});

it("looks beside the desktop app's daemon directory", () => {
  const bundle = pathToFileURL(join(root, "daemon", "orrery-daemon.mjs")).href;
  expect(bundledAddonPath("first_run_windows", bundle, false, "arm64")).toBe(
    join(root, "native", "diagnostics", "win32-arm64", "first_run_windows.node"),
  );
});

it("names no owned-fs addon outside the server bundle", () => {
  expect(serverOwnedFsAddon()).toBeUndefined();
});
