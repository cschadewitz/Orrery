/** The flag remote files are behind (#2533), as the app's main process asks for it. */
import { expect, it } from "vitest";
import { remoteFilesEnabled } from "../src/remote-files.js";

it("is off unless ORRERY_INCUBATING names it", () => {
  expect(remoteFilesEnabled({ env: {} })).toBe(false);
  expect(remoteFilesEnabled({ env: { ORRERY_EXPERIMENTAL: "remote-files" } })).toBe(false);
  expect(remoteFilesEnabled({ env: { ORRERY_INCUBATING: "remote-files" } })).toBe(true);
  expect(remoteFilesEnabled({ env: { ORRERY_INCUBATING: "all" } })).toBe(true);
});
