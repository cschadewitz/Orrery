// The server image's CI (#1864, .github/workflows/docker-image.yml): which changes start it,
// native runners for both architectures, no docker/* action, every downloaded tool pinned by
// version and SHA-256, a read-only token, the call release-image.yml makes (#1865), and the helper
// tests run on the commit itself.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { matchesGlob } from "node:path";
import { describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const text = readFileSync(new URL("../../.github/workflows/docker-image.yml", import.meta.url), "utf8");
const workflow = parse(text);

/** GitHub's path filter: the last pattern that matches a path decides, `!` excludes. */
function starts(paths, file) {
  let included = false;
  for (const pattern of paths) {
    const negated = pattern.startsWith("!");
    if (matchesGlob(file, negated ? pattern.slice(1) : pattern)) included = !negated;
  }
  return included;
}

describe("docker-image.yml", () => {
  const paths = workflow.on.pull_request.paths;

  it("runs on pull requests and pushes to main with the same path filter, weekly and when called", () => {
    expect(workflow.on.push.branches).toEqual(["main"]);
    expect(workflow.on.push.paths).toEqual(paths);
    expect(workflow.on.schedule).toHaveLength(1);
    expect(Object.keys(workflow.on.workflow_call.inputs).sort()).toEqual(["bundles", "image", "platforms", "ref"]);
  });

  it("starts for the image, its tools and what the bundle is built from", () => {
    for (const file of [
      "docker/server/Dockerfile",
      "docker/server/compose.yaml",
      "tools/docker/smoke.mjs",
      "tools/deploy/server-bundle.py",
      "packages/cli/src/main.ts",
      "packages/daemon/src/server.ts",
      "packages/testing/src/scripted-agent/main.ts",
      "packages/core/package.json",
      "packages/app/scripts/build-daemon.js",
      "workflows/ai-sdlc.yaml",
      "pnpm-lock.yaml",
      ".github/workflows/docker-image.yml",
    ])
      expect(starts(paths, file), file).toBe(true);
  });

  it("starts no image job for changes that cannot change the image", () => {
    for (const file of [
      "docs/RELEASING.md",
      "README.md",
      "packages/app/renderer/src/main.tsx",
      "packages/app/src/main.ts",
      "packages/design/tokens.json",
      "packages/cli/test/cli.test.ts",
      ".github/workflows/ci.yml",
    ])
      expect(starts(paths, file), file).toBe(false);
  });

  it("runs the Docker workflow helper tests on the commit itself, and starts for each of them", () => {
    const job = workflow.jobs.helpers;
    expect(job.name).toBe("Docker workflow helper tests");
    // Not in the release's call, the weekly scan or a manual published-image scan.
    expect(job.if).toBe(workflow.jobs.lint.if);
    // The pull request's head commit itself, not its merge with the base.
    expect(job.steps[0].with.ref).toBe("${{ github.event.pull_request.head.sha || github.sha }}");
    const install = job.steps.find((s) => s.run?.startsWith("pnpm install"));
    expect(install.run).toBe("pnpm install --frozen-lockfile");
    expect(job.steps.find((s) => s.uses?.startsWith("actions/setup-node@")).with["node-version"]).toBe(24);
    const patterns = job.env.HELPER_TESTS.split(/\s+/).filter(Boolean);
    const python = job.env.HELPER_PYTHON.split(/\s+/).filter(Boolean);
    expect(patterns).toEqual(
      expect.arrayContaining(["tools/test/docker-*.test.js", "tools/test/release-image*.test.js"]),
    );
    expect(python).toContain("tools/deploy/test_docker_image.py");
    // A named file exists (a pattern may match nothing yet on a lower branch), and a change to any
    // selected file starts this workflow.
    const tests = readdirSync(new URL("./", import.meta.url)).map((name) => `tools/test/${name}`);
    for (const pattern of patterns) {
      const matched = tests.filter((file) => matchesGlob(file, pattern));
      if (!pattern.includes("*")) expect(matched, pattern).toEqual([pattern]);
      for (const file of matched) expect(starts(paths, file), file).toBe(true);
    }
    expect(tests.filter((file) => file.startsWith("tools/test/docker-")).length).toBeGreaterThan(0);
    for (const file of python) {
      expect(existsSync(new URL(`../../${file}`, import.meta.url)), file).toBe(true);
      expect(starts(paths, file), file).toBe(true);
    }
    // Each file must report and pass; a file that runs no test fails the job.
    const vitest = job.steps.find((s) => s.name === "Vitest");
    expect(vitest.run).toContain('git ls-files -- "${patterns[@]}"');
    expect(vitest.run).toContain("did not run");
    expect(vitest.run).toContain("GITHUB_STEP_SUMMARY");
  });

  it("builds each architecture natively, with no emulation", () => {
    const commands = Object.values(workflow.jobs).flatMap((job) =>
      (job.steps ?? []).map((s) => `${s.uses ?? ""} ${s.run ?? ""}`),
    );
    for (const command of commands) expect(command).not.toMatch(/qemu|binfmt/i);
    expect(text).toContain('{"arch":"amd64","runner":"ubuntu-24.04"}');
    expect(text).toContain('{"arch":"arm64","runner":"ubuntu-24.04-arm"}');
    expect(workflow.jobs.image["runs-on"]).toBe("${{ matrix.runner }}");
  });

  // v0.10.0-rc.1's image build failed on an output build-image.sh refuses, which only a release
  // asked for: both builds ask for the same outputs, each one the script passes.
  it("asks for the release's outputs on a pull request too, and build-image.sh passes them", () => {
    const steps = workflow.jobs.image.steps;
    const builds = steps.filter((s) => s.name?.startsWith("Build the image from"));
    expect(builds.map((s) => s.if)).toEqual(["env.SIGNED != 'true'", "env.SIGNED == 'true'"]);
    const outputs = builds.map((s) => [...s.run.matchAll(/--output "([^"]+)"/g)].map((m) => m[1]));
    expect(outputs[0]).toEqual(outputs[1]);
    expect(outputs[1]).toEqual([
      "type=docker,name=$TAG,rewrite-timestamp=true",
      "type=docker,dest=$RUNNER_TEMP/oci/image-${{ matrix.arch }}.tar,rewrite-timestamp=true",
    ]);
    // The archive the release pushes is read and compared with the tested image on every run.
    const check = steps.findIndex((s) => s.name === "The archive holds the image tested here");
    expect(steps[check].if).toBeUndefined();
    expect(check).toBeGreaterThan(steps.indexOf(builds[1]));
    expect(check).toBeLessThan(steps.findIndex((s) => s.name === "Smoke test"));
  });

  it("uses the docker CLI, never a docker/* action", () => {
    const actions = [...text.matchAll(/uses:\s*(\S+)/g)].map((m) => m[1]);
    expect(actions.filter((a) => a.startsWith("docker/"))).toEqual([]);
  });

  it("checks every downloaded tool against a pinned SHA-256", () => {
    for (const name of ["HADOLINT", "SYFT", "GRYPE"]) {
      const versions = Object.keys(workflow.env).filter((k) => k.startsWith(`${name}_VERSION`));
      expect(versions, name).toHaveLength(1);
      const digests = Object.entries(workflow.env).filter(([k]) => k.startsWith(`${name}_SHA256`));
      expect(digests.length, name).toBeGreaterThan(0);
      for (const [, digest] of digests) expect(digest).toMatch(/^[0-9a-f]{64}$/);
    }
    // Every curl download is followed by a sha256sum check in the same step.
    for (const job of Object.values(workflow.jobs))
      for (const step of job.steps ?? [])
        if (/curl [^\n]*-o/.test(step.run ?? "") && !/ghcr\.io/.test(step.run))
          expect(step.run, step.name).toMatch(/sha256sum -c -/);
  });

  it("holds a read-only token: no OIDC, no packages, no secrets", () => {
    expect(workflow.permissions).toEqual({ contents: "read" });
    for (const job of Object.values(workflow.jobs)) expect(job.permissions).toBeUndefined();
    expect(text).not.toMatch(/secrets\./);
    expect(text).not.toMatch(/id-token|packages:\s*write/);
  });

  it("gates the scan with the reviewed exceptions file, and keeps logs and the SBOM", () => {
    expect(text).toContain("--fail-on high");
    expect(text).toContain("--fail-on critical");
    expect(text).toContain("--exceptions docker/server/vulnerability-exceptions.json");
    const uploads = workflow.jobs.image.steps.filter((s) => s.uses?.startsWith("actions/upload-artifact@"));
    expect(uploads.some((s) => s.if === "always()" && /logs/.test(s.with.path) && /sbom/.test(s.with.path))).toBe(true);
  });

  it("builds only from an unsigned checkout bundle on its own, and from signed bundles when called", () => {
    expect(text).toContain("build-image.sh --unsigned-dev --from-checkout");
    expect(text).toContain('build-image.sh --signed "$RUNNER_TEMP/signed"');
    expect(text).not.toMatch(/--push|type=registry|push=true/);
  });

  it("fails when the --no-cache rebuild gives another image id: reproducibility is required, not advisory", () => {
    const rebuild = workflow.jobs.image.steps.find((s) => s.name === "Rebuild and compare (reproducibility)");
    expect(rebuild.run).toContain("--no-cache");
    expect(rebuild.run).toMatch(/::error::two builds from the same commit differ[^\n]*\n\s*exit 1/);
    expect(rebuild.run).not.toMatch(/::warning::/);
    expect(rebuild["continue-on-error"]).toBeUndefined();
  });

  it("weekly: reads every release page in the lookup, fails when it cannot check, and pins one digest for both scans", () => {
    const steps = workflow.jobs.published.steps;
    const newest = steps.find((s) => s.name === "The newest published image");
    // The lookup pages through the whole release list itself (docker-published-image.test.js);
    // no one-page `gh api ...releases?per_page=N` window decides absence here.
    expect(newest.run).toContain('node tools/docker/published-image.mjs --image "$PUBLISHED_IMAGE" --repo "$REPO"');
    expect(newest.env.GH_TOKEN).toBe("${{ github.token }}");
    expect(newest.run).not.toMatch(/gh api|releases\?per_page/);
    expect(newest.run).toContain("set -euo pipefail");
    expect(newest.run).toMatch(
      /if ! node tools\/docker\/published-image\.mjs[^\n]*\n[^\n]*::error::could not check[\s\S]*?exit 1/,
    );
    const scan = steps.find((s) => s.name === "Scan both architectures");
    expect(scan.if).toBe("steps.newest.outputs.digest != ''");
    expect(scan.env.IMAGE).toBe("${{ steps.newest.outputs.image }}@${{ steps.newest.outputs.digest }}");
    expect(scan.run).toContain('grype "registry:$IMAGE" --platform "linux/$arch"');
  });

  it("requires the Caddy route where docker-hardening.yml's end-to-end job does, and skips it when stacked", () => {
    const hardened = workflow.jobs.image.steps.find((s) => s.name === "The hardened compose file");
    expect(hardened.run).toContain('--caddy "$CADDY"');
    const hardening = parse(
      readFileSync(new URL("../../.github/workflows/docker-hardening.yml", import.meta.url), "utf8"),
    );
    expect(hardened.env.CADDY).toBe(
      `\${{ (${hardening.jobs["end-to-end"].if.slice(4, -3)}) && 'required' || 'skip' }}`,
    );
  });
});
