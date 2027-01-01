/** The names from before the rename to Orrery: no longer read, and never dropped in silence. */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { AgentTypeSchema, pathInPlace, warnIgnoredLegacyEnv } from "@orrery/core";

describe("environment variables from before the rename", () => {
  it("are left alone and named once, without their values, unless the new name is set too", () => {
    const warnings: string[] = [];
    // rename-keep-start: the names from before the rename
    const env: NodeJS.ProcessEnv = { ORCA_A: "secret", ORCA_B: "2", ORCA_C: "3", ORRERY_C: "3", OTHER: "x" };
    const before = { ...env };
    expect(warnIgnoredLegacyEnv(env, (m) => warnings.push(m))).toEqual(["ORCA_A", "ORCA_B"]);
    expect(env).toEqual(before);
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toMatch(/^warning: ORCA_A, ORCA_B ignored/);
    // rename-keep-end
    expect(warnings[0]).not.toContain("secret");
    expect(warnIgnoredLegacyEnv({ ORRERY_A: "1" }, (m) => warnings.push(m))).toEqual([]);
    expect(warnings).toHaveLength(1);
  });
});

it("uses a workspace's own record where it is, and the current name when it has none or both", () => {
  const dir = mkdtempSync(join(tmpdir(), "legacy-names-"));
  try {
    const [path, legacy] = [join(dir, "new.json"), join(dir, "old.json")];
    expect(pathInPlace(dir, "new.json", "old.json")).toBe(path);
    writeFileSync(legacy, "old");
    expect(pathInPlace(dir, "new.json", "old.json")).toBe(legacy);
    writeFileSync(path, "new");
    expect(pathInPlace(dir, "new.json", "old.json")).toBe(path);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

it("refuses the remote daemon agent type from before the rename", () => {
  expect(AgentTypeSchema.parse("orrery-daemon")).toBe("orrery-daemon");
  expect(AgentTypeSchema.safeParse("orca-daemon").success).toBe(false); // rename-keep: the type before the rename
});
