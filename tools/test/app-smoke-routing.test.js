/** Hold app-smoke's runner routing and checks; native prerequisites still require runner proof. */
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(new URL("../../.github/workflows/app-smoke.yml", import.meta.url), "utf8"));
const proof = workflow.jobs["type-proof"];
const matrix = proof.strategy.matrix.include;
const linux = matrix.find((entry) => entry.os === "ubuntu-latest");
const picked = "${{ fromJSON(needs.runner.outputs.runner) }}";

it("routes the heavy Linux jobs to the runner the picker chose, from the workflow's own commit", () => {
  expect(workflow.jobs.smoke["runs-on"]).toBe(picked);
  expect(workflow.jobs.smoke.needs).toBe("runner");
  expect(linux.runner).toBe(picked);
  expect(workflow.jobs.changes["runs-on"]).toBe("ubuntu-24.04");
  const runner = workflow.jobs.runner;
  expect(runner["runs-on"]).toBe("ubuntu-24.04");
  expect(runner.outputs.runner).toBe("${{ steps.pick.outputs.runner }}");
  const checkout = runner.steps.find(({ uses }) => uses?.startsWith("actions/checkout@"));
  expect(checkout.with.ref).toBeUndefined();
  const pick = runner.steps.find(({ id }) => id === "pick");
  expect(pick.run).toBe("node tools/linux-runner.js");
  expect(pick.env).toEqual({
    FORCE_HOSTED: "${{ inputs.hosted_only && 'true' || vars.CI_FORCE_HOSTED }}",
    HEALTH_URL: "${{ secrets.CI_RUNNER_HEALTH_URL }}",
  });
  expect(Object.keys(workflow.on.workflow_call.secrets)).toEqual(["CI_RUNNER_HEALTH_URL"]);
});

it("on GitHub-hosted Linux, grants user namespaces to the launched Electron only", () => {
  for (const [job, electronStep] of [
    [workflow.jobs.smoke, "electron"],
    [proof, "native-electron"],
  ]) {
    const names = job.steps.map(({ name }) => name);
    const prep = job.steps.find(({ name }) => name === "Prepare a GitHub-hosted Linux runner");
    const check = job.steps.find(({ name }) => name === "Check the Linux display and sandbox prerequisites");
    // The generic self-hosted check never runs on a hosted VM; the scoped one never runs elsewhere.
    expect(check.if).toContain("runner.environment != 'github-hosted'");
    expect(prep.if).toContain("runner.environment == 'github-hosted'");
    // After the Electron binary is on disk, and for the path that step resolved.
    const put = job.steps.findIndex(({ id }) => id === electronStep);
    expect(put).toBeGreaterThan(-1);
    expect(names.indexOf("Prepare a GitHub-hosted Linux runner")).toBeGreaterThan(put);
    expect(prep.env.ELECTRON_EXE).toBe(`\${{ steps.${electronStep}.outputs.path }}`);
    expect(job.steps[put].run).toContain(`>> "$GITHUB_OUTPUT"`);
    // A profile for that one executable; the VM-wide restriction stays on and is checked.
    expect(prep.run).toContain('readlink -f "$ELECTRON_EXE"');
    expect(prep.run).toContain("flags=(unconfined)");
    expect(prep.run).toContain("userns,");
    expect(prep.run).toContain("apparmor_parser -r");
    expect(prep.run).toContain("kernel.apparmor_restrict_unprivileged_userns=1");
    expect(prep.run).not.toMatch(/apparmor_restrict_unprivileged_userns=0/);
    expect(prep.run).toMatch(/if unshare --user --map-root-user true[^\n]*; then\s*\n\s*echo "::error::/);
  }
});

it("keeps release-call inputs, exact test checkouts and both native hosted legs", () => {
  expect(Object.keys(workflow.on.workflow_dispatch.inputs)).toEqual(["ref"]);
  expect(Object.keys(workflow.on.workflow_call.inputs)).toEqual([
    "ref",
    "hosted_only",
    "caches",
    "upgrade_launch_required",
  ]);
  expect(workflow.on.workflow_call.inputs.hosted_only).toMatchObject({ type: "boolean", default: false });
  expect(workflow.on.workflow_call.inputs.upgrade_launch_required).toMatchObject({ type: "boolean", default: true });
  expect(matrix.map(({ os }) => os)).toEqual(["ubuntu-latest", "macos-latest", "windows-latest"]);
  for (const entry of matrix.filter(({ os }) => os !== "ubuntu-latest")) expect(entry.runner).toBe(entry.os);
  expect(proof["runs-on"]).toBe("${{ matrix.runner }}");
  expect(proof.needs).toEqual(["changes", "runner"]);
  expect(proof.strategy["fail-fast"]).toBe(false);
  expect(workflow.permissions).toEqual({ contents: "read" });
  for (const job of Object.values(workflow.jobs).filter((job) => job !== workflow.jobs.runner))
    for (const step of job.steps.filter(({ uses }) => uses?.startsWith("actions/checkout@")))
      expect(step.with.ref).toBe("${{ inputs.ref || github.sha }}");
});

it("retains Linux prerequisite refusals, smoke/type proof and native restart acceptance", () => {
  for (const job of [workflow.jobs.smoke, proof]) {
    const check = job.steps.find(({ name }) => name === "Check the Linux display and sandbox prerequisites");
    expect(check.run).toContain("command -v xvfb-run");
    expect(check.run).toContain("unshare --user --map-root-user true");
    expect(check.run).toContain("exit 1");
    const commands = job.steps.map(({ run }) => run ?? "").join("\n");
    expect(commands).not.toMatch(/--no-sandbox|ORRERY_SMOKE_NO_SANDBOX/);
  }
  expect(workflow.jobs.smoke.steps.some(({ run }) => run === "xvfb-run -a pnpm run app:smoke")).toBe(true);
  for (const command of [
    "xvfb-run -a pnpm run app:type-proof",
    "pnpm run app:type-proof",
    "pnpm run app:admission-intents",
    "pnpm run app:revision-workflow",
  ])
    expect(proof.steps.some(({ run }) => run === command)).toBe(true);
});

it("runs the layout check on a GitHub-hosted runner only, so its installs never touch a persistent host", () => {
  const layout = workflow.jobs.layout;
  expect(layout["runs-on"]).toBe("ubuntu-24.04");
  expect(layout.needs).toBeUndefined();
  const run = layout.steps.find(({ name }) => name === "Layout check").run;
  expect(run).toContain("sudo apt-get install");
  expect(run).toContain("pnpm run app:layout");
  // The Chromium sandbox stays on: a scoped userns exception, never --no-sandbox.
  expect(layout.steps.some(({ name }) => name === "Prepare a GitHub-hosted Linux runner")).toBe(true);
  expect(JSON.stringify(layout)).not.toContain("ORRERY_SMOKE_NO_SANDBOX");
  // And nothing in the self-hosted-capable smoke job runs it or installs for it.
  expect(JSON.stringify(workflow.jobs.smoke)).not.toContain("app:layout");
});

it("runs the Windows layout check on a fresh GitHub-hosted Windows VM, never a persistent host (#1112)", () => {
  const layout = workflow.jobs["layout-windows"];
  expect(layout["runs-on"]).toBe("windows-latest");
  expect(layout.needs).toBeUndefined();
  expect(layout.steps.find(({ name }) => name === "Layout check").run).toContain("pnpm run app:layout");
  expect(JSON.stringify(layout)).not.toContain("ORRERY_SMOKE_NO_SANDBOX");
});
