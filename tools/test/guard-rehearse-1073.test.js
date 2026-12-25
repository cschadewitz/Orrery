/**
 * The rehearsal guard-receipts.yml makes before it signs (#1073): the same edit the proposal
 * makes, on unsigned receipts, so what a required check would refuse fails first. Also how the
 * recording pull request is opened, and what the release gate refuses and reports.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { attestedRunId } from "../guard-qualification/attestation.js";
import { REPO_ROOT, loadMatrix, releaseReport } from "../guard-qualification/check-support-matrix.js";
import { recordStaged, rehearse } from "../guard-qualification/record-receipts.js";
import { stage } from "../guard-qualification/stage-receipts.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const RECEIPTS = "tools/guard-qualification/receipts";
const MATRIX = "tools/guard-qualification/support-matrix.json";
const NAMES = ["claude-claude-native-hook.json", "claude-sdk-claude-sdk-hook.json"];
const build = "0123456789abcdef0123456789abcdef01234567";
const temp = () => mkdtempSync(join(tmpdir(), "guard-rehearse-"));
const readJson = (...p) => JSON.parse(readFileSync(join(...p), "utf8"));

/** A checkout holding only what recording reads and writes. */
function checkout() {
  const root = temp();
  for (const f of [".prettierignore", ".prettierrc.json", MATRIX, RECEIPTS])
    cpSync(join(REPO_ROOT, f), join(root, f), { recursive: true });
  return root;
}

/** The committed receipts as another build would produce them, staged; `change` edits each one. */
function staged(change = (r) => r) {
  const made = temp();
  for (const name of NAMES) {
    const receipt = change({ ...readJson(REPO_ROOT, RECEIPTS, name), build });
    writeFileSync(join(made, name), `${JSON.stringify(receipt, null, 2)}\n`);
  }
  const out = join(temp(), "staged");
  stage(
    out,
    NAMES.map((n) => join(made, n)),
    build,
  );
  return out;
}

describe("rehearsing the recording", () => {
  it("records this build's receipts as the proposal would, and finds nothing wrong", async () => {
    const root = checkout();
    expect(await rehearse(staged(), "4242", root)).toEqual({ problems: [], outOfScope: [] });
    for (const id of ["claude", "claude-sdk"]) {
      const row = readJson(root, MATRIX).agents.find((a) => a.id === id);
      expect(row.pin.build).toBe(build);
      expect(row.scoped.pin).toEqual(row.pin);
      expect(row.tuple).toContain(`guard-receipts.yml run 4242 at build ${build}`);
    }
  });

  it("gives each receipt a bundle that names the run and carries no signature", async () => {
    const root = checkout();
    await rehearse(staged(), "4242", root);
    const file = `${RECEIPTS}/${NAMES[0]}`;
    expect(attestedRunId(root, file)).toBe("4242");
    expect(Object.keys(readJson(root, `${file}.sigstore.json`))).toEqual(["verificationMaterial"]);
  });

  it("fails when a recorded file would fail the format check, as the first signed run's did", async () => {
    const root = checkout();
    const ignore = join(root, ".prettierignore");
    writeFileSync(ignore, readFileSync(ignore, "utf8").replace(`${RECEIPTS}/`, ""));
    await expect(rehearse(staged(), "1", root)).rejects.toThrow(`would fail the format check: ${RECEIPTS}/${NAMES[0]}`);
  });

  it("reports a receipt the checker would refuse for the row's claim", async () => {
    const failed = staged((r) => ({
      ...r,
      cases: r.cases.map((c) => (c.id === "L01" ? { ...c, result: "fail" } : c)),
    }));
    const { problems } = await rehearse(failed, "1", checkout());
    expect(problems.join("\n")).toMatch(/agent claude: scoped: .*L01/);
  });

  it("reports a claim for another agent version and checks the rest; the proposal refuses it", async () => {
    const moved = (r) => (r.agent === "claude" ? { ...r, agentVersion: "9.9.9" } : r);
    const { outOfScope } = await rehearse(staged(moved), "1", checkout());
    expect(outOfScope).toEqual([expect.stringContaining("claim on claude-native-hook pins another agentVersion;")]);

    const signed = staged(moved);
    for (const n of NAMES) writeFileSync(join(signed, `${n}.sigstore.json`), "{}\n");
    await expect(recordStaged(signed, checkout())).rejects.toThrow("re-scope it in a reviewed change");
  });

  it("drops the receipts no row lists any more, with their bundles", async () => {
    const root = checkout();
    for (const f of ["old.json", "old.json.sigstore.json"]) writeFileSync(join(root, RECEIPTS, f), "{}\n");
    await rehearse(staged(), "1", root);
    const kept = execFileSync("ls", [join(root, RECEIPTS)], { encoding: "utf8" });
    expect(kept.trim().split("\n")).toEqual(NAMES.flatMap((n) => [n, `${n}.sigstore.json`]));
  });
});

const workflow = (name) => parse(readFileSync(join(REPO_ROOT, ".github/workflows", name), "utf8"));

describe("the receipts workflow", () => {
  const { jobs } = workflow("guard-receipts.yml");

  it("rehearses on every run, without a credential, and signs only after it passed", () => {
    expect(jobs.rehearse.if).toBeUndefined();
    expect(jobs.rehearse.permissions).toBeUndefined();
    expect(workflow("guard-receipts.yml").permissions).toEqual({ contents: "read" });
    expect(jobs.sign.needs).toContain("rehearse");
    expect(jobs.propose.needs).toEqual(["sign"]);
  });

  it("records signed receipts with the command it rehearsed", () => {
    const runs = (job) => job.steps.map((s) => s.run ?? "").join("\n");
    expect(runs(jobs.rehearse)).toContain("record-receipts.js --rehearse");
    expect(runs(jobs.propose)).toContain('record-receipts.js "$RUNNER_TEMP/signed"');
  });

  it("leaves opening the pull request to the main-only workflow that holds the App's key", () => {
    expect(jobs.propose.permissions).toEqual({ contents: "write", actions: "write" });
    expect(readFileSync(join(REPO_ROOT, ".github/workflows/guard-receipts.yml"), "utf8")).not.toContain(
      "RELEASE_APP_PRIVATE_KEY",
    );
    const { open } = workflow("guard-receipts-open.yml").jobs;
    expect(open.if).toBe("github.ref == 'refs/heads/main'");
    expect(open.environment).toBe("release-bot");
    expect(open.steps.some((s) => s.uses?.startsWith("actions/checkout@"))).toBe(false);
    const create = open.steps.find((s) => s.run?.includes("gh pr create"));
    expect(create.env.GH_TOKEN).toBe("${{ steps.app.outputs.token }}");
  });
});

describe.skipIf(process.platform === "win32")("what guard-receipts-open.yml agrees to open", () => {
  const { steps } = workflow("guard-receipts-open.yml").jobs.open;
  const script = steps.find((s) => s.id === "branch").run;
  const sha = "a".repeat(40);
  const head = "b".repeat(40);
  const run = {
    path: ".github/workflows/guard-receipts.yml",
    event: "workflow_dispatch",
    head_branch: "main",
    head_sha: sha,
  };
  const compare = { status: "ahead", ahead_by: 1, files: [{ filename: MATRIX }], commits: [{ sha: head }] };

  /** Runs the step with a `gh` that answers its two reads from files. */
  function readBack(runJson, compareJson) {
    const d = temp();
    mkdirSync(join(d, "bin"));
    writeFileSync(join(d, "run.json"), JSON.stringify(runJson));
    writeFileSync(join(d, "compare.json"), JSON.stringify(compareJson));
    writeFileSync(
      join(d, "bin/gh"),
      `#!/usr/bin/env bash
case "$2" in
  repos/o/r/actions/runs/7) jq -r "$4" "${d}/run.json" ;;
  repos/o/r/compare/${sha}...bot/guard-receipts-7-1) cat "${d}/compare.json" ;;
  *) echo "unexpected $*" >&2; exit 1 ;;
esac
`,
      { mode: 0o755 },
    );
    const output = join(d, "output");
    writeFileSync(output, "");
    const done = spawnSync("bash", ["-c", script], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${join(d, "bin")}:${process.env.PATH}`,
        REPO: "o/r",
        RUN_ID: "7",
        RUN_ATTEMPT: "1",
        GITHUB_OUTPUT: output,
      },
    });
    return { status: done.status, said: done.stdout + done.stderr, output: readFileSync(output, "utf8") };
  }

  it("takes one commit of recorded receipts on the commit a dispatched run signed", () => {
    for (const base of ["main", "release/0.11"])
      expect(readBack({ ...run, head_branch: base }, compare)).toMatchObject({
        status: 0,
        output: `branch=bot/guard-receipts-7-1\nbase=${base}\nsha=${sha}\nhead=${head}\n`,
      });
  });

  it("refuses another workflow, event or branch, and any other change", () => {
    for (const [r, c, why] of [
      [{ path: ".github/workflows/ci.yml" }, {}, "not a dispatched receipts run"],
      [{ event: "pull_request" }, {}, "not a dispatched receipts run"],
      [{ head_branch: "claude/x" }, {}, "not a dispatched receipts run"],
      [{}, { ahead_by: 2 }, "is not one commit"],
      [{}, { status: "diverged" }, "is not one commit"],
      [{}, { files: [] }, "is not one commit"],
      [{}, { files: [{ filename: MATRIX }, { filename: "package.json" }] }, "is not one commit"],
    ]) {
      const got = readBack({ ...run, ...r }, { ...compare, ...c });
      expect(got.status, got.said).toBe(1);
      expect(got.said).toContain(why);
      expect(got.output).toBe("");
    }
  });
});

describe("the release gate on a release line", () => {
  const stale = (_, b) => [`build ${b} is stale`];

  it("refuses a stale promoted tier, and reports a stale scoped claim", () => {
    const matrix = loadMatrix();
    const claims = matrix.agents.filter((a) => a.scoped).length;
    expect(releaseReport(matrix, REPO_ROOT, stale).refused).toEqual([]);
    expect(releaseReport(matrix, REPO_ROOT, stale).reported).toHaveLength(claims);
    const promoted = {
      agents: [{ id: "x", tier: "A", pin: { build: "1" }, scoped: { pin: { build: "2" } } }],
    };
    expect(releaseReport(promoted, REPO_ROOT, stale)).toEqual({
      refused: ["agent x: build 1 is stale"],
      reported: ["agent x: scoped: build 2 is stale"],
    });
  });

  it("runs unattended at each commit of a line, with the history staleness needs", () => {
    const { on, jobs, permissions } = workflow("guard-release-gate.yml");
    expect(on.push).toEqual({ branches: ["release/*"] });
    expect(permissions).toEqual({ contents: "read" });
    expect(jobs.gate.steps[0].with["fetch-depth"]).toBe(0);
    expect(jobs.gate.steps.at(-1).run).toContain("check-support-matrix.js --release-report");
  });
});
