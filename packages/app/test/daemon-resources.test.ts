/**
 * The daemon's files in the packaged app, copied by electron-builder's own resource matchers from
 * `electron-builder.yml` (as workflow-starters.test.ts checks its starters). The daemon starts its
 * host-resources telemetry worker from `./native-io-worker.js` beside its own module, and that
 * worker is ESM, so the app must carry it and the `"type": "module"` manifest beside it; without
 * them every host reading is "source-failed". Source maps stay behind.
 */
import { createRequire } from "node:module";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";

const appRoot = fileURLToPath(new URL("../", import.meta.url));
const scratch: string[] = [];
afterEach(() => {
  for (const path of scratch.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("the packaged daemon directory", () => {
  it("carries the bundle, the telemetry worker and its ESM manifest, and no source maps", async () => {
    const appRequire = createRequire(join(appRoot, "package.json"));
    const builderRequire = createRequire(appRequire.resolve("electron-builder"));
    const libRequire = createRequire(builderRequire.resolve("app-builder-lib"));
    const { load } = libRequire("js-yaml") as { load: (text: string) => Record<string, unknown> };
    const { getFileMatchers, copyFiles } = libRequire("./fileMatcher.js") as {
      getFileMatchers: (...args: unknown[]) => { from: string; to: string }[];
      copyFiles: (...args: unknown[]) => Promise<void>;
    };
    const config = load(readFileSync(join(appRoot, "electron-builder.yml"), "utf8"));
    // A stand-in app root holding what scripts/build-daemon.js writes.
    const source = mkdtempSync(join(tmpdir(), "orrery-daemon-source-"));
    const resources = mkdtempSync(join(tmpdir(), "orrery-daemon-package-"));
    scratch.push(source, resources);
    const built = join(source, "dist", "daemon");
    mkdirSync(built, { recursive: true });
    for (const name of [
      "orrery-daemon.mjs",
      "orrery-daemon.mjs.map",
      "claude-pre-tool-hook.mjs",
      "native-io-worker.js",
      "package.json",
    ])
      writeFileSync(join(built, name), "x");
    const matchers = getFileMatchers(config, "extraResources", resources, {
      defaultSrc: source,
      globalOutDir: join(source, "dist/release"),
      customBuildOptions: config.linux,
      macroExpander: (value: string) => value,
    }).filter((matcher) => matcher.to === join(resources, "daemon"));
    expect(matchers).toHaveLength(1);
    await copyFiles(matchers, undefined, false);
    expect(readdirSync(join(resources, "daemon")).sort()).toEqual([
      "claude-pre-tool-hook.mjs",
      "native-io-worker.js",
      "orrery-daemon.mjs",
      "package.json",
    ]);
  });
});
