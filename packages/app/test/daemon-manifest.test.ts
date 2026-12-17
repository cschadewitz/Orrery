/**
 * build-daemon.js writes its ESM helpers' `package.json` into whatever directory `--outfile`
 * names (daemon-manifest.js). It must never replace a manifest already there: a compatible one is
 * kept byte for byte, a conflicting one stops the build before anything is generated.
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { MODULE_MANIFEST, checkModuleManifest, placeModuleManifest } from "../scripts/daemon-manifest.js";

const script = fileURLToPath(new URL("../scripts/build-daemon.js", import.meta.url));
const scratch: string[] = [];
const temp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-daemon-manifest-"));
  scratch.push(dir);
  return dir;
};
afterEach(() => {
  for (const path of scratch.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("the daemon output directory's manifest", () => {
  it("is written where there is none", () => {
    const dir = temp();
    const decision = checkModuleManifest(dir);
    expect(decision).toBe("write");
    placeModuleManifest(dir, decision);
    expect(readFileSync(join(dir, "package.json"), "utf8")).toBe(MODULE_MANIFEST);
  });

  it("keeps an existing ESM manifest exactly as it is", () => {
    const dir = temp();
    const existing = '{\n  "name": "someone-elses",\n  "private": true,\n  "type": "module"\n}\n';
    writeFileSync(join(dir, "package.json"), existing);
    const decision = checkModuleManifest(dir);
    expect(decision).toBe("keep");
    placeModuleManifest(dir, decision);
    expect(readFileSync(join(dir, "package.json"), "utf8")).toBe(existing);
  });

  it.each([
    ["no type", '{ "name": "x" }'],
    ["commonjs", '{ "type": "commonjs" }'],
    ["not JSON", "{ nope"],
  ])("refuses a conflicting manifest (%s) and leaves it untouched", (_, text) => {
    const dir = temp();
    writeFileSync(join(dir, "package.json"), text);
    expect(() => checkModuleManifest(dir)).toThrow(/refusing to replace it/);
    expect(readFileSync(join(dir, "package.json"), "utf8")).toBe(text);
  });

  it("stops build-daemon.js before it generates anything when --outfile's directory has a conflicting manifest", () => {
    const dir = temp();
    const text = '{ "type": "commonjs", "name": "keep-me" }\n';
    writeFileSync(join(dir, "package.json"), text);
    const run = spawnSync(process.execPath, [script, "--outfile", join(dir, "orrery-daemon.mjs")], {
      encoding: "utf8",
    });
    expect(run.status).toBe(1);
    expect(run.stderr).toMatch(/build-daemon: .*package\.json does not say "type": "module"; refusing to replace it/);
    expect(readdirSync(dir)).toEqual(["package.json"]);
    expect(readFileSync(join(dir, "package.json"), "utf8")).toBe(text);
    expect(existsSync(join(dir, "native-io-worker.js"))).toBe(false);
  });
});
