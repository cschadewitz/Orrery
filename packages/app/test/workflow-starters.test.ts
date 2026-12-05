/**
 * The starters (#1377): what the main process reads for New workflow's "Start from", and
 * that the packaged app carries the same files - copied by electron-builder's own resource
 * matchers from `electron-builder.yml`, the way diagnostics-native-package.test.js checks its
 * own resources.
 */
import { createRequire } from "node:module";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import { STARTER_IDS, loadStarters } from "../src/workflow-starters.js";

const appRoot = fileURLToPath(new URL("../", import.meta.url));
const repoRoot = join(appRoot, "..", "..");
const scratch: string[] = [];
afterEach(() => {
  for (const path of scratch.splice(0)) rmSync(path, { recursive: true, force: true });
});

describe("the starters", () => {
  it("are the standard workflows with every template they use, partials included, and their roles", async () => {
    const starters = await loadStarters(repoRoot);
    expect(starters.map((starter) => starter.id)).toEqual([...STARTER_IDS]);
    const sdlc = starters.find((starter) => starter.id === "ai-sdlc")!;
    expect(sdlc.text).toBe(readFileSync(join(repoRoot, "workflows", "ai-sdlc.yaml"), "utf8"));
    expect(sdlc.templates.map((template) => template.id).sort()).toEqual(
      [
        "partials/upstream-context",
        "partials/work-item-context",
        "sdlc/build",
        "sdlc/deploy",
        "sdlc/design",
        "sdlc/plan",
        "sdlc/review",
        "sdlc/test",
      ].sort(),
    );
    expect(sdlc.roles).toEqual(["builder", "deployer", "designer", "planner", "reviewer", "tester"]);
    const program = starters.find((starter) => starter.id === "program")!;
    expect(program.templates.map((template) => template.id)).toEqual(
      expect.arrayContaining(["program/decompose", "program/summary"]),
    );
    // plan-resume runs plugin nodes and a gate: no templates and no roles.
    expect(starters.find((starter) => starter.id === "plan-resume")).toMatchObject({ templates: [], roles: [] });
  });

  it("are in the packaged app, copied by the builder's own resource matchers", async () => {
    const appRequire = createRequire(join(appRoot, "package.json"));
    const builderRequire = createRequire(appRequire.resolve("electron-builder"));
    const libRequire = createRequire(builderRequire.resolve("app-builder-lib"));
    const { load } = libRequire("js-yaml") as { load: (text: string) => Record<string, unknown> };
    const { getFileMatchers, copyFiles } = libRequire("./fileMatcher.js") as {
      getFileMatchers: (...args: unknown[]) => { from: string; to: string }[];
      copyFiles: (...args: unknown[]) => Promise<void>;
    };
    const config = load(readFileSync(join(appRoot, "electron-builder.yml"), "utf8"));
    const resources = mkdtempSync(join(tmpdir(), "orrery-starters-package-"));
    scratch.push(resources);
    const matchers = getFileMatchers(config, "extraResources", resources, {
      defaultSrc: appRoot,
      globalOutDir: join(appRoot, "dist/release"),
      customBuildOptions: config.linux,
      macroExpander: (value: string) => value,
    }).filter((matcher) => matcher.to.startsWith(join(resources, "starters")));
    expect(matchers).toHaveLength(2);
    await copyFiles(matchers, undefined, false);
    expect(await loadStarters(join(resources, "starters"))).toEqual(await loadStarters(repoRoot));
  });
});
