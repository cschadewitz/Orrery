// .github/workflows/codeql.yml and its Swift input digest: the Mac scan is skipped only on proof.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, symlinkSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { inputsDigest, swiftInputs } from "../codeql/swift-inputs.js";
import { createGitFixture } from "./git-fixture.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(resolve(".github/workflows/codeql.yml"), "utf8"));
const { jobs } = workflow;
const step = (job, name) => jobs[job].steps.find((s) => s.name === name);
const SCAN = "needs.scope.outputs.scan != 'false'";

/** Run a step's script as the runner would; returns its status and what it wrote to its files. */
function runStep(job, name, env) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-codeql-step-"));
  try {
    const files = { GITHUB_OUTPUT: join(dir, "output"), GITHUB_STEP_SUMMARY: join(dir, "summary") };
    let status = 0;
    try {
      execFileSync("bash", ["-c", step(job, name).run], { env: { PATH: process.env.PATH, ...files, ...env } });
    } catch (error) {
      status = error.status;
    }
    const read = (file) => {
      try {
        return readFileSync(file, "utf8");
      } catch {
        return "";
      }
    };
    return { status, output: read(files.GITHUB_OUTPUT), summary: read(files.GITHUB_STEP_SUMMARY) };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

describe("the Swift scan's inputs", () => {
  let fixture;
  let base;
  const digestAfter = (change) => {
    fixture.reset(base);
    change();
    return inputsDigest(swiftInputs(fixture.directory, fixture.save()));
  };
  let unchanged;
  beforeAll(() => {
    fixture = createGitFixture({ prefix: "orrery-codeql-inputs-", message: "inputs fixture" });
    fixture.write("apps/ios/OrreryKit/Package.swift", "// package\n");
    fixture.write("apps/ios/OrreryKit/Sources/A/A.swift", "let a = 1\n");
    fixture.write("docs/guide.md", "# Guide\n");
    base = fixture.save();
    unchanged = inputsDigest(swiftInputs(fixture.directory, base));
  });
  afterAll(() => fixture.remove());

  it("stay the same when only other files change", () => {
    expect(digestAfter(() => fixture.write("docs/guide.md", "# Guide, edited\n"))).toBe(unchanged);
    expect(digestAfter(() => fixture.write("packages/core/src/a.ts", "export {};\n"))).toBe(unchanged);
  });

  it.each([
    "apps/ios/OrreryKit/Sources/A/A.swift",
    "apps/ios/project.yml",
    "apps/ios/OrreryKit/Sources/A/data.json",
    "tools/new/Main.swift",
    "Package.resolved",
    "New.xcodeproj/project.pbxproj",
    ".gitattributes",
    ".gitmodules",
    ".github/workflows/codeql.yml",
    "tools/codeql/swift-inputs.js",
  ])("change with %s", (path) => {
    expect(digestAfter(() => fixture.write(path, "changed\n"))).not.toBe(unchanged);
  });

  it("change when a source is removed or renamed", () => {
    const source = "apps/ios/OrreryKit/Sources/A/A.swift";
    expect(digestAfter(() => fixture.command("rm", "-q", source))).not.toBe(unchanged);
    expect(digestAfter(() => fixture.command("mv", source, "apps/ios/OrreryKit/Sources/A/B.swift"))).not.toBe(
      unchanged,
    );
  });

  it("are refused, never guessed, when they cannot be listed", () => {
    const link = () => symlinkSync("../../docs/guide.md", join(fixture.directory, "apps/ios/linked.swift"));
    expect(() => digestAfter(link)).toThrow("symbolic link");
    expect(() => swiftInputs(fixture.directory, "no-such-commit")).toThrow();
    const script = resolve("tools/codeql/swift-inputs.js");
    expect(() =>
      execFileSync(process.execPath, [script, "0".repeat(40)], { cwd: fixture.directory, stdio: "pipe" }),
    ).toThrow();
  });

  it("can be listed in this repository", () => {
    const paths = swiftInputs(process.cwd(), "HEAD").map(({ path }) => path);
    expect(paths).toContain("apps/ios/OrreryKit/Package.swift");
  });
});

describe("the CodeQL workflow", () => {
  const decide = (env) =>
    runStep("scope", "Decide", { EVENT: "pull_request", BASE: "main", KEY: "k", SAVED: "true", ...env }).output;

  it("reuses main's Swift results only on a pull request whose inputs main has scanned", () => {
    expect(decide({})).toMatch(/^scan=false\nreason=reused main's results/);
    expect(decide({ BASE: "feature/x" })).toMatch(/^scan=false\n/);
    for (const env of [
      { EVENT: "push" },
      { EVENT: "schedule" },
      { EVENT: "workflow_dispatch" },
      { BASE: "release/0.11" },
      { KEY: "" },
      { SAVED: "" },
      { SAVED: "false" },
    ])
      expect(decide(env), JSON.stringify(env)).toMatch(/^scan=true\nreason=scanned: /);
  });

  it("scans Swift on a Mac unless it was told not to, and fails if the saved results are gone", () => {
    expect(jobs.swift["runs-on"]).toBe("${{ needs.scope.outputs.scan == 'false' && 'ubuntu-24.04' || 'macos-26' }}");
    const scanning = jobs.swift.steps.filter((s) => /codeql-action\/(init|autobuild|analyze)@/.test(s.uses ?? ""));
    expect(scanning.map((s) => s.if)).toEqual([SCAN, SCAN, SCAN]);
    expect(step("swift", "Fetch main's results").with["fail-on-cache-miss"]).toBe(true);
  });

  it("saves only main's full Swift results", () => {
    expect(step("swift", "Save main's results for pull requests that change none of these inputs").if).toBe(
      `${SCAN} && github.ref == 'refs/heads/main' && needs.scope.outputs.key != ''`,
    );
    expect(workflow.concurrency["cancel-in-progress"]).toBe("${{ github.event_name == 'pull_request' }}");
  });

  it("scans every language default setup did, on main, release lines and feature branches", () => {
    expect(jobs.analyze.strategy.matrix.language).toEqual(["actions", "c-cpp", "javascript-typescript", "python"]);
    const branches = ["main", "release/**", "feature/**"];
    expect(workflow.on.pull_request).toEqual({ branches });
    expect(workflow.on.push).toEqual({ branches });
  });

  it("has one check that always reports, says why, and passes only when every scan did", () => {
    const gate = jobs["security-scan"];
    expect(gate).toMatchObject({ name: "security scan", if: "always()", needs: ["scope", "analyze", "swift"] });
    const name = "Every language was scanned, or its results reused";
    const passed = { SCOPE: "success", ANALYZE: "success", SWIFT: "success", REASON: "reused main's results: x" };
    const good = runStep("security-scan", name, passed);
    expect(good.status).toBe(0);
    expect(good.summary).toContain("| swift | success (reused main's results: x) |");
    for (const job of ["SCOPE", "ANALYZE", "SWIFT"])
      for (const result of ["failure", "cancelled", "skipped", ""])
        expect(runStep("security-scan", name, { ...passed, [job]: result }).status, `${job} ${result}`).not.toBe(0);
  });
});
