/** windows-uninstall-entry.js: which uninstall entry Release (accept Windows arm64) accepts after each install. */
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { pickEntry } from "../deploy/windows-uninstall-entry.js";

const legacyName = "ORCA 0.8.2"; // rename-keep: the uninstall entry a 0.8.x install registers
const legacy = { DisplayName: legacyName, DisplayVersion: "0.8.2", DisplayIcon: "C:\\old\\app.exe,0" };
const current = { DisplayName: "Orrery 0.9.0", DisplayVersion: "0.9.0", DisplayIcon: "C:\\new\\Orrery.exe,0" };
const other = { DisplayName: "Some Other App", DisplayVersion: "1.0" };

describe("the uninstall entry Release (accept Windows arm64) checks", () => {
  it("accepts a pre-rename predecessor, then requires the current name for the candidate", () => {
    expect(pickEntry([other, legacy], "predecessor")).toBe(legacy);
    expect(pickEntry([current, other], "candidate")).toBe(current);
    expect(pickEntry([current], "predecessor")).toBe(current);
  });

  it("fails a candidate whose only entry still has the pre-rename name", () => {
    expect(() => pickEntry([legacy, other], "candidate")).toThrow(/candidate's uninstall entry/);
  });

  it("fails when the old entry is left beside the new one, or there is none", () => {
    for (const role of ["predecessor", "candidate"]) {
      expect(() => pickEntry([legacy, current], role)).toThrow("expected one Orrery uninstall entry, found 2");
      expect(() => pickEntry([current, { ...current }], role)).toThrow("found 2");
      expect(() => pickEntry([other], role)).toThrow("found 0");
      expect(() => pickEntry([], role)).toThrow("found 0");
    }
  });

  it("matches names case-sensitively and refuses an unknown role", () => {
    expect(() => pickEntry([{ ...legacy, DisplayName: "orca screen reader" }], "predecessor")).toThrow("found 0");
    expect(() => pickEntry([current], "previous")).toThrow("unknown role");
  });

  it("reads ConvertTo-Json's output on stdin and prints the chosen entry", () => {
    const script = fileURLToPath(new URL("../deploy/windows-uninstall-entry.js", import.meta.url));
    const ok = spawnSync(process.execPath, [script, "candidate"], { input: JSON.stringify([other, current]) });
    expect(ok.status).toBe(0);
    expect(JSON.parse(ok.stdout.toString())).toEqual(current);
    const refused = spawnSync(process.execPath, [script, "candidate"], { input: JSON.stringify([legacy]) });
    expect(refused.status).toBe(1);
    expect(refused.stderr.toString()).toContain("::error::");
  });
});
