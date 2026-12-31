/**
 * What is still in use of the Orrery cutover (tools/rename/README.md): relink-clones.sh, and rollback.sh as far
 * as it undoes that. The scripts that renamed the repositories and services in December 2026 are kept as a
 * record, so they are only parsed here.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const SCRIPTS = resolve("tools/rename");
let dir;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "rename-cutover-"));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

function run(script, args) {
  const logFile = join(dir, "cutover-log.json");
  const result = spawnSync("bash", [join(SCRIPTS, script), ...args], {
    cwd: dir,
    encoding: "utf8",
    env: { ...process.env, CUTOVER_LOG: logFile },
  });
  const lines = existsSync(logFile) ? readFileSync(logFile, "utf8").split("\n").filter(Boolean) : [];
  return { ...result, log: lines.map((line) => JSON.parse(line)) };
}

describe.skipIf(process.platform === "win32")("cutover scripts", () => {
  it("are all executable bash that parses", () => {
    for (const name of ["preflight", "github", "cloudflare", "verify", "rollback", "relink-clones"])
      execFileSync("bash", ["-n", join(SCRIPTS, `${name}.sh`)]);
  });

  describe("relink-clones.sh", () => {
    it("points old remotes at the new names, leaves others, logs it, and rollback puts them back", () => {
      const clone = join(dir, "clone");
      const git = (...args) => execFileSync("git", ["-C", clone, ...args], { encoding: "utf8" }).trim();
      // The stored URL, as relink-clones.sh reads it (not rewritten by any url.insteadOf).
      const url = (remote) => git("config", "--get", `remote.${remote}.url`);
      execFileSync("git", ["init", "-q", clone]);
      git("remote", "add", "origin", "https://github.com/cschadewitz/Project_Orca.git");
      git("remote", "add", "infra", "git@github.com:cschadewitz/Project_Orca_Infra");
      git("remote", "add", "fork", "https://github.com/someone/Project_Orca_Fork.git");
      const dry = run("relink-clones.sh", ["--dry-run", clone]);
      expect(dry.stdout).toContain("would point origin at https://github.com/cschadewitz/Orrery.git");
      expect(url("origin")).toBe("https://github.com/cschadewitz/Project_Orca.git");
      const r = run("relink-clones.sh", [clone]);
      expect(r.status, r.stderr + r.stdout).toBe(0);
      expect(url("origin")).toBe("https://github.com/cschadewitz/Orrery.git");
      expect(url("infra")).toBe("git@github.com:cschadewitz/Orrery-Infra");
      expect(url("fork")).toBe("https://github.com/someone/Project_Orca_Fork.git");
      expect(r.log.map((e) => e.remote)).toEqual(["fork", "infra", "origin"].filter((n) => n !== "fork").sort());
      expect(run("relink-clones.sh", [clone]).log).toHaveLength(2);
      run("rollback.sh", []);
      expect(url("origin")).toBe("https://github.com/cschadewitz/Project_Orca.git");
      expect(url("infra")).toBe("git@github.com:cschadewitz/Project_Orca_Infra");
    });
  });
});
