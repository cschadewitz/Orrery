// Release (prepare) runs on every closed milestone, but only a release milestone (a version title
// or a `Release: vX.Y.Z` pin) may propose a release; a theme milestone stops at once (#1818).
// Runs the workflow's own resolve step against a fake `gh`.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");

// gh: logs every call; the milestone endpoint answers $MILESTONE, everything else nothing.
const FAKE_GH = `#!/usr/bin/env node
const fs = require("node:fs");
const args = process.argv.slice(2);
fs.appendFileSync(process.env.LOG, args.join(" ") + "\\n");
if (args[0] === "api" && /\\/milestones\\/\\d+$/.test(args[1])) process.stdout.write(process.env.MILESTONE);
`;

const workflow = parse(readFileSync(resolve(".github/workflows/release-prepare.yml"), "utf8"));
const steps = workflow.jobs.prepare.steps;
const resolveStep = steps.find((s) => s.id === "resolve");

describe("Release (prepare) on a closed milestone", () => {
  let work;
  beforeEach(() => {
    work = mkdtempSync(join(tmpdir(), "orrery-release-prepare-"));
    mkdirSync(join(work, "bin"));
    writeFileSync(join(work, "bin", "gh"), FAKE_GH, { mode: 0o755 });
  });
  afterEach(() => rmSync(work, { recursive: true, force: true }));

  const resolveFor = (milestone, env = {}) => {
    const files = { LOG: "gh.log", GITHUB_OUTPUT: "output", GITHUB_STEP_SUMMARY: "summary" };
    for (const name of Object.values(files)) writeFileSync(join(work, name), "");
    const result = spawnSync("bash", ["-c", resolveStep.run], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${join(work, "bin")}:${process.env.PATH}`,
        ...Object.fromEntries(Object.entries(files).map(([k, v]) => [k, join(work, v)])),
        RUNNER_TEMP: work,
        REPO: "o/r",
        NUMBER: "42",
        // A dry run never pushes, should a release milestone get that far.
        DRY_RUN: "true",
        MILESTONE: JSON.stringify({ title: "", open_issues: 0, description: "", ...milestone }),
        ...env,
      },
    });
    const read = (name) => readFileSync(join(work, name), "utf8");
    return { status: result.status, calls: read("gh.log"), output: read("output"), summary: read("summary") };
  };

  it("stops on a theme milestone without reading its issues, even with open issues and no dry run", () => {
    for (const title of ["Docker images", "CI and tooling", "v0.5.1 — UI refinement", "0.9"]) {
      const run = resolveFor({ title, open_issues: 3 }, { DRY_RUN: "false" });
      expect(run.status, title).toBe(0);
      expect(run.output).toContain("skip=true");
      expect(run.summary).toContain("is not a release milestone");
      expect(run.calls).not.toMatch(/issues\?milestone=/);
    }
  });

  it("does not take a pin mentioned inside prose", () => {
    for (const description of [
      "Docker work. Not a release: v0.11.0 is planned elsewhere.",
      "Ships with Release: v0.11.0 later",
      "See `Release: v0.11.0`",
    ]) {
      const run = resolveFor({ title: "Docker images", description, open_issues: 2 }, { DRY_RUN: "false" });
      expect(run.status, description).toBe(0);
      expect(run.output).toContain("skip=true");
      expect(run.calls).not.toMatch(/issues\?milestone=/);
    }
  });

  it("goes on for a version title or a pinned description", () => {
    for (const milestone of [
      { title: "0.9.1" },
      { title: " 0.10.0 " },
      { title: "0.9.0-rc.3" },
      { title: "Docker images", description: "Release: v0.11.0" },
      { title: "Docker images", description: "Intro line.\r\n  release: 0.11.0-rc.1  \r\n\r\nMore prose." },
    ]) {
      const run = resolveFor(milestone);
      expect(run.output, milestone.title).not.toContain("skip=true");
      expect(run.calls).toMatch(/issues\?milestone=42/);
    }
  });

  it("skips the changelog and pull request steps when it stopped", () => {
    for (const name of ["Bump the version and render the changelog fragments", "Open the release pull request"])
      expect(steps.find((s) => s.name === name).if).toContain("steps.resolve.outputs.skip != 'true'");
  });
});
