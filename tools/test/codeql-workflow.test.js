// .github/workflows/codeql.yml and its Swift input digest: the Mac scan is skipped only on proof.
import { execFileSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { inputsDigest, swiftInputs } from "../codeql/swift-inputs.js";
import { analyzer, artifactName, fetchSelected, find, MAX_AGE_DAYS, record } from "../codeql/swift-results.js";
import { createGitFixture } from "./git-fixture.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(resolve(".github/workflows/codeql.yml"), "utf8"));
const { jobs } = workflow;
const step = (job, name) => jobs[job].steps.find((s) => s.name === name);
const SCAN = "needs.scope.outputs.selected == ''";

/** Run a step's script as the runner would; returns its status and what it wrote to its files. */
function runStep(job, name, env) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-codeql-step-"));
  try {
    const files = { GITHUB_OUTPUT: join(dir, "output"), GITHUB_STEP_SUMMARY: join(dir, "summary") };
    let status = 0;
    try {
      execFileSync("bash", ["-c", step(job, name).run], {
        env: { PATH: process.env.PATH, ...files, ...env },
        stdio: "pipe",
      });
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

describe("reusing main's Swift results", () => {
  const now = Date.parse("2026-12-25T12:00:00Z");
  const digest = "d".repeat(64);
  const using = { codeql: "2.27.7", queries: "1.4.2" };
  const sarif = Buffer.from(JSON.stringify({ runs: [{ tool: { driver: { name: "CodeQL" } }, results: [] }] }));
  /** A run on main that scanned these inputs, `days` ago, and its artifact. */
  const scan = (id, days, over = {}) => {
    const created_at = new Date(now - days * 24 * 60 * 60 * 1000).toISOString();
    const head_sha = String(id).padStart(40, "0");
    const env = { GITHUB_SHA: head_sha, GITHUB_RUN_ID: String(id) };
    return {
      artifact: {
        id: id * 10,
        name: artifactName(digest),
        expired: false,
        created_at,
        workflow_run: { id },
        ...over.artifact,
      },
      run: {
        id,
        head_sha,
        created_at,
        path: ".github/workflows/codeql.yml",
        head_branch: "main",
        event: "push",
        status: "completed",
        conclusion: "success",
        repository: { id: 1 },
        head_repository: { id: 1 },
        ...over.run,
      },
      files: { sarif, evidence: { ...record({ sarif, digest, using, env, xcode: "Xcode 26" }), ...over.evidence } },
    };
  };
  const look = (...scans) => {
    const of = (id) => scans.find((s) => s.run.id === id);
    const source = {
      artifacts: () => scans.map((s) => s.artifact),
      run: (id) => of(id).run,
      files: (id) => of(id / 10).files,
    };
    return find({ digest, using, source, now });
  };

  it("takes a fresh, successful run of main for the same inputs and CodeQL", () => {
    expect(look(scan(7, 1)).selected).toMatchObject({ artifact: 70, run: 7, commit: "7".padStart(40, "0"), using });
    expect(look(scan(7, 1, { run: { event: "schedule" } })).selected?.run).toBe(7);
  });

  it("takes the newest run, so a weekly rescan supersedes older results for the same inputs", () => {
    expect(look(scan(1, 6), scan(3, 0.5), scan(2, 3)).selected.run).toBe(3);
  });

  it.each([
    ["a pull request's run", { run: { event: "pull_request" } }],
    ["another branch's run", { run: { head_branch: "claude/x" } }],
    ["a fork's run", { run: { head_repository: { id: 2 } } }],
    ["another workflow's run", { run: { path: ".github/workflows/ci.yml" } }],
    ["a failed run", { run: { conclusion: "failure" } }],
    ["a run still going", { run: { status: "in_progress", conclusion: null } }],
    ["a run with no date", { run: { created_at: undefined } }],
    ["an expired artifact", { artifact: { expired: true } }],
    ["another artifact", { artifact: { name: "codeql-swift-other" } }],
    ["other inputs", { evidence: { digest: "e".repeat(64) } }],
    ["another CodeQL", { evidence: { analyzer: { ...using, codeql: "2.27.6" } } }],
    ["other queries", { evidence: { analyzer: { ...using, queries: "1.4.1" } } }],
    ["no analyzer", { evidence: { analyzer: undefined } }],
    ["changed results", { evidence: { sarif: "0".repeat(64) } }],
    ["another run's evidence", { evidence: { run: 8 } }],
    ["another commit's evidence", { evidence: { commit: "f".repeat(40) } }],
  ])("refuses %s, and falls back to an older run that qualifies", (_, over) => {
    expect(look(scan(7, 1, over)).selected).toBeUndefined();
    expect(look(scan(7, 1, over), scan(5, 2)).selected.run).toBe(5);
  });

  it("refuses results older than the limit", () => {
    expect(look(scan(7, MAX_AGE_DAYS - 0.1)).selected?.run).toBe(7);
    expect(look(scan(7, MAX_AGE_DAYS + 0.1))).toEqual({ refused: ["run 7: it is not from the last 7 days"] });
  });

  it("refuses a run it cannot read, and results that are not CodeQL's", () => {
    const unread = scan(7, 1);
    unread.files = undefined;
    expect(look(unread)).toEqual({ refused: ["run 7: its evidence could not be read"] });
    expect(() => record({ sarif: '{"runs":[]}', digest, using, env: {}, xcode: "" })).toThrow("not a CodeQL result");
  });

  it("reports only the artifact it chose, checked again after the download", () => {
    const chosen = scan(7, 1);
    const { selected } = look(chosen);
    const fetched = (files, over = {}) =>
      fetchSelected({ selected: { ...selected, ...over }, digest, source: { files: () => files } });
    expect(fetched(chosen.files)).toEqual(sarif);
    const other = Buffer.from(JSON.stringify({ runs: [{ tool: { driver: { name: "CodeQL" } }, results: [{}] }] }));
    const swapped = { sarif: other, evidence: { ...chosen.files.evidence } };
    expect(() => fetched(swapped)).toThrow("not the ones it recorded");
    // Consistent with itself, but not what was chosen.
    const env = { GITHUB_SHA: selected.commit, GITHUB_RUN_ID: "7" };
    const consistent = { sarif: other, evidence: record({ sarif: other, digest, using, env, xcode: "" }) };
    expect(() => fetched(consistent)).toThrow("not the ones chosen");
    expect(() => fetched(scan(5, 1).files)).toThrow("not its own");
    expect(() => fetched(chosen.files, { sarif: undefined })).toThrow("does not name");
    expect(() => fetchSelected({ selected, digest: "e".repeat(64), source: { files: () => chosen.files } })).toThrow(
      "other inputs",
    );
  });

  it("reads the version of CodeQL and of its bundled Swift queries, or refuses", () => {
    const codeql = (packs) => (_, args) => JSON.stringify(args[0] === "version" ? { version: "2.27.7" } : packs);
    const at = "/opt/codeql/qlpacks/codeql/swift-queries/1.4.2";
    expect(analyzer("codeql", codeql({ "codeql/swift-queries": [at] }))).toEqual(using);
    expect(() => analyzer("codeql", codeql({}))).toThrow("does not say");
  });
});

describe("the CodeQL workflow", () => {
  /** The Decide step, with `gh` and `codeql` replaced by scripts that answer from files. */
  const decide = (env, gh = "exit 1") => {
    const bin = mkdtempSync(join(tmpdir(), "orrery-codeql-bin-"));
    try {
      const script = (name, body) => {
        writeFileSync(join(bin, name), `#!/bin/bash\n${body}\n`);
        chmodSync(join(bin, name), 0o755);
      };
      script("gh", gh);
      script(
        "codeql",
        `[ "$1" = version ] && echo '{"version":"2.27.7"}' || echo '{"codeql/swift-queries":["/q/swift-queries/1.4.2"]}'`,
      );
      return runStep("scope", "Decide", {
        PATH: `${bin}:${process.env.PATH}`,
        EVENT: "pull_request",
        BASE: "main",
        DIGEST: "d".repeat(64),
        CODEQL: join(bin, "codeql"),
        GITHUB_REPOSITORY: "o/r",
        ...env,
      }).output;
    } finally {
      rmSync(bin, { recursive: true, force: true });
    }
  };

  it("scans on every push, schedule and dispatch, into release lines, and when a fact is missing", () => {
    const found = `echo '{"artifacts":[]}'`;
    for (const [env, reason] of [
      [{ EVENT: "push" }, "every push run"],
      [{ EVENT: "schedule" }, "every schedule run"],
      [{ EVENT: "workflow_dispatch" }, "every workflow_dispatch run"],
      [{ BASE: "release/0.11" }, "into a release line"],
      [{ DIGEST: "" }, "could not be listed"],
      [{ CODEQL: "" }, "CodeQL could not be read"],
      [{ CODEQL: "/no/such/codeql" }, "could not be looked up"],
      [{}, "none saved"],
    ]) {
      const output = decide(env, found);
      expect(output, JSON.stringify(env)).toMatch(/^reason=scanned: [^\n]*\n$/);
      expect(output).toContain(reason);
    }
    expect(decide({}, "exit 1")).toContain("could not be looked up");
  });

  it("follows one artifact from the decision to the report, and fails when the download is not it", () => {
    const dir = mkdtempSync(join(tmpdir(), "orrery-codeql-artifact-"));
    try {
      const digest = "d".repeat(64);
      const commit = "a".repeat(40);
      const zip = (name, results) => {
        const sarif = JSON.stringify({ runs: [{ tool: { driver: { name: "CodeQL" } }, results }] });
        const using = { codeql: "2.27.7", queries: "1.4.2" };
        const env = { GITHUB_SHA: commit, GITHUB_RUN_ID: "7" };
        writeFileSync(join(dir, "swift.sarif"), sarif);
        writeFileSync(join(dir, "evidence.json"), JSON.stringify(record({ sarif, digest, using, env, xcode: "" })));
        execFileSync("zip", ["-q", name, "swift.sarif", "evidence.json"], { cwd: dir });
        return join(dir, name);
      };
      const created_at = new Date(Date.now() - 60_000).toISOString();
      const run = {
        id: 7,
        head_sha: commit,
        created_at,
        path: ".github/workflows/codeql.yml",
        head_branch: "main",
        event: "push",
        status: "completed",
        conclusion: "success",
        repository: { id: 1 },
        head_repository: { id: 1 },
      };
      const artifact = { id: 70, name: artifactName(digest), expired: false, created_at, workflow_run: { id: 7 } };
      const gh = (file) => `case "$2" in
        */artifacts/70/zip) cat '${file}' ;;
        */runs/7) echo '${JSON.stringify(run)}' ;;
        */artifacts?*) echo '${JSON.stringify({ artifacts: [artifact] })}' ;;
        *) exit 1 ;;
      esac`;
      const good = zip("good.zip", []);
      const output = decide({}, gh(good));
      expect(output).toMatch(/reason=reused main's results from run 7 at a{40} /);
      const selected = /^selected=(.*)$/m.exec(output)[1];
      const script = resolve("tools/codeql/swift-results.js");
      const fetched = (file) => {
        writeFileSync(join(dir, "gh"), `#!/bin/bash\n${gh(file)}\n`);
        chmodSync(join(dir, "gh"), 0o755);
        execFileSync(process.execPath, [script, "fetch", join(dir, "out"), digest, selected], {
          env: { PATH: `${dir}:${process.env.PATH}`, GITHUB_REPOSITORY: "o/r" },
          stdio: "pipe",
        });
        return readFileSync(join(dir, "out/swift.sarif"), "utf8");
      };
      expect(JSON.parse(fetched(good)).runs[0].results).toEqual([]);
      rmSync(join(dir, "out"), { recursive: true });
      expect(() => fetched(zip("other.zip", [{ ruleId: "swift/other" }]))).toThrow("not the ones chosen");
      expect(() => fetched("/no/such.zip")).toThrow();
      expect(() => readFileSync(join(dir, "out/swift.sarif"))).toThrow();
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("scans Swift on a Mac unless the scope job named a run to reuse", () => {
    expect(jobs.swift["runs-on"]).toBe("${{ needs.scope.outputs.selected != '' && 'ubuntu-24.04' || 'macos-26' }}");
    const scanning = jobs.swift.steps.filter((s) => /codeql-action\/(init|autobuild|analyze)@/.test(s.uses ?? ""));
    expect(scanning.map((s) => s.if)).toEqual([SCAN, SCAN, SCAN]);
    for (const name of ["Fetch main's results and check them again", "Report main's results for this commit"]) {
      expect(step("swift", name).if).toBe("needs.scope.outputs.selected != ''");
      expect(step("swift", name)["continue-on-error"]).toBeUndefined();
    }
  });

  it("keeps only main's full Swift results, for longer than they may be reused", () => {
    expect(step("swift", "Record what main's results were made from").if).toBe(
      `${SCAN} && github.ref == 'refs/heads/main' && needs.scope.outputs.digest != ''`,
    );
    const keep = step("swift", "Keep main's results for pull requests");
    expect(keep.with["retention-days"]).toBeGreaterThan(MAX_AGE_DAYS);
    expect(keep.with.name).toBe(artifactName("${{ needs.scope.outputs.digest }}"));
    expect(workflow.concurrency["cancel-in-progress"]).toBe("${{ github.event_name == 'pull_request' }}");
  });

  it("scans every language default setup did, on pull requests, main and release lines", () => {
    expect(jobs.analyze.strategy.matrix.language).toEqual(["actions", "c-cpp", "javascript-typescript", "python"]);
    expect(workflow.on.pull_request).toEqual({ branches: ["main", "release/**", "feature/**"] });
    expect(workflow.on.push).toEqual({ branches: ["main", "release/**"] });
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
