/** The names from before the rename to Orrery: no longer read, and never dropped in silence. */
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentTypeSchema, moveLegacyFile, warnIgnoredLegacyEnv } from "@orrery/core";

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

describe("moving a file from its old name", () => {
  let dir: string;
  const quiet = () => {};
  beforeEach(() => void (dir = mkdtempSync(join(tmpdir(), "legacy-names-"))));
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  it("moves it once, and never over a file already under the new name", () => {
    const [path, legacy] = [join(dir, "new.json"), join(dir, "old.json")];
    moveLegacyFile(dir, "new.json", "old.json", quiet);
    expect(existsSync(path)).toBe(false);
    writeFileSync(legacy, "old");
    const said: string[] = [];
    moveLegacyFile(dir, "new.json", "old.json", (m) => said.push(m));
    expect(readFileSync(path, "utf8")).toBe("old");
    expect(existsSync(legacy)).toBe(false);
    expect(said).toEqual([`moved ${legacy} to ${path}`]);
    writeFileSync(legacy, "later");
    moveLegacyFile(dir, "new.json", "old.json", quiet);
    expect(readFileSync(path, "utf8")).toBe("old");
    expect(readFileSync(legacy, "utf8")).toBe("later");
  });

  it("refuses to go on when the file cannot be moved", () => {
    writeFileSync(join(dir, "old.json"), "old");
    expect(() => moveLegacyFile(dir, join("missing", "new.json"), "old.json", quiet)).toThrow(
      expect.objectContaining({ code: "CONFIG_INVALID", message: expect.stringContaining("Rename it") }),
    );
  });
});

it("refuses the remote daemon agent type from before the rename", () => {
  expect(AgentTypeSchema.parse("orrery-daemon")).toBe("orrery-daemon");
  expect(AgentTypeSchema.safeParse("orca-daemon").success).toBe(false); // rename-keep: the type before the rename
});
