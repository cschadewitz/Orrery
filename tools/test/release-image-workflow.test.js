// Release (server image), .github/workflows/release-image.yml (#1865): minimal permissions per
// job, OIDC only where something is signed, the signer identity pinned the same in the workflow,
// orrery-release.py, the docs and release-image.sh's job names, and the hand-offs from Release
// (server bundle) and Release (publish final).
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const workflow = (name) => parse(read(`.github/workflows/${name}`));
const wf = workflow("release-image.yml");
const text = read(".github/workflows/release-image.yml");
const script = read("tools/deploy/release-image.sh");
const SIGNER = "https://github.com/cschadewitz/Orrery/.github/workflows/release-image.yml@refs/heads/main";

describe("release-image.yml", () => {
  it("runs from main on dispatch for one version and commit, and reconciles every 6 hours", () => {
    expect(Object.keys(wf.on.workflow_dispatch.inputs).sort()).toEqual(["dry_run", "source_sha", "version"]);
    expect(wf.on.schedule).toEqual([{ cron: "53 */6 * * *" }]);
    expect(wf["run-name"]).toBe("Release (server image) v${{ inputs.version }} at ${{ inputs.source_sha }}");
    expect(wf.jobs.resolve.if).toBe("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'");
    expect(wf.jobs.reconcile.if).toBe("github.event_name == 'schedule' && github.ref == 'refs/heads/main'");
    expect(wf.permissions).toEqual({ contents: "read" });
  });

  it("gives each job only what it needs", () => {
    const permissions = Object.fromEntries(Object.entries(wf.jobs).map(([id, job]) => [id, job.permissions]));
    expect(permissions).toEqual({
      resolve: { contents: "write" },
      build: { contents: "read" },
      push: { contents: "read", packages: "write" },
      sign: { "id-token": "write", packages: "write" },
      attest: { contents: "read", "id-token": "write", attestations: "write", packages: "write" },
      verify: { contents: "read", attestations: "read" },
      record: { contents: "write", packages: "read" },
      accept: { actions: "write" },
      tag: { contents: "read", packages: "write" },
      reconcile: { contents: "write", actions: "write" },
    });
  });

  it("hands a final's recorded image to its acceptance, without holding the receipt (#1869)", () => {
    const accept = wf.jobs.accept;
    expect(accept.needs).toEqual(["resolve", "record"]);
    expect(accept["continue-on-error"]).toBe(true);
    expect(accept.if).toContain("needs.resolve.outputs.kind == 'final'");
    expect(accept.if).toContain("needs.record.result == 'success'");
    expect(accept.steps.map((s) => s.run).join("\n")).toContain(
      'gh workflow run release-accept-image.yml --repo "$GITHUB_REPOSITORY" --ref main -f release_id="$ID"',
    );
  });

  it("signs in a job that runs nothing from the release commit", () => {
    const sign = wf.jobs.sign;
    expect(sign.steps.some((s) => s.uses?.startsWith("actions/checkout@"))).toBe(false);
    expect(sign.steps.filter((s) => s.uses)).toEqual([]);
    const install = sign.steps.find((s) => s.name === "Install the pinned cosign").run;
    expect(install).toContain("sha256sum -c -");
    expect(wf.env.COSIGN_SHA256_AMD64).toMatch(/^[0-9a-f]{64}$/);
  });

  it("builds from the signed bundles through the image CI, read-only, before anything is pushed", () => {
    expect(wf.jobs.build.uses).toBe("./.github/workflows/docker-image.yml");
    expect(wf.jobs.build.with).toMatchObject({ ref: "${{ inputs.source_sha }}", bundles: "release-bundles" });
    expect(wf.jobs.push.needs).toEqual(["resolve", "build"]);
    expect(wf.jobs.push.if).toContain("!inputs.dry_run");
    expect(text).not.toMatch(/uses:\s*docker\//);
  });

  it("pins one signer identity: workflow, adapter, docs", () => {
    expect(wf.env.SIGNER).toBe(SIGNER);
    expect(wf.env.ISSUER).toBe("https://token.actions.githubusercontent.com");
    const adapter = read("tools/deploy/orrery-release.py");
    expect(adapter).toContain('IMAGE_NAME = "ghcr.io/cschadewitz/orrery-server"');
    expect(adapter).toContain(
      'IMAGE_SIGNER = f"https://github.com/{BUNDLE_REPOSITORY}/.github/workflows/release-image.yml@refs/heads/main"',
    );
    expect(adapter).toContain('BUNDLE_REPOSITORY = "cschadewitz/Orrery"');
    const docs = read("docs/RELEASING.md");
    expect(docs).toContain(`--certificate-identity ${SIGNER}`);
    expect(docs).toContain("gh attestation verify oci://ghcr.io/cschadewitz/orrery-server@sha256:");
  });

  it("verifies on clean runners of both architectures, as the record's check expects by name", () => {
    expect(wf.jobs.verify.name).toBe("verify on a clean runner (linux/${{ matrix.arch }})");
    expect(wf.jobs.verify.strategy.matrix.include).toEqual([
      { arch: "amd64", runner: "ubuntu-24.04" },
      { arch: "arm64", runner: "ubuntu-24.04-arm" },
    ]);
    for (const arch of ["amd64", "arm64"]) expect(script).toContain(`"verify on a clean runner (linux/${arch})"`);
    expect(script).toContain(`SIGN_JOB="${wf.jobs.sign.name}"`);
    const verify = wf.jobs.verify.steps.map((s) => s.run ?? "").join("\n");
    expect(verify).toContain("docker logout ghcr.io");
    expect(verify).toContain("refs/pull/1/merge");
    expect(verify).toContain("--predicate-type https://spdx.dev/Document/v2.3");
    expect(verify).toContain("check-image-bundle.py");
  });

  it("names the record job as the receipt release-image.sh check requires", () => {
    expect(wf.jobs.record.name).toBe(
      "server image receipt: release ${{ needs.resolve.outputs.id }} v${{ inputs.version }} ${{ inputs.source_sha }} ${{ needs.push.outputs.receipt }}",
    );
    expect(script).toContain('receipt_job() { echo "server image receipt: release $1 v$2 $3 $(receipt_hash "$@")"; }');
    expect(wf.jobs.record.needs).toEqual(["resolve", "push", "sign", "attest", "verify"]);
    expect(wf.jobs.record.concurrency).toEqual({
      group: "release-draft-writes",
      "cancel-in-progress": false,
      queue: "max",
    });
  });

  it("records and tags only inside GHCR retention's delete window boundary, an image still in the registry (#1867)", () => {
    const queue = { group: "release-draft-writes", "cancel-in-progress": false, queue: "max" };
    expect(wf.jobs.tag.concurrency).toEqual(queue);
    const steps = wf.jobs.record.steps;
    const present = steps.findIndex((s) => s.name === "The image is still in the registry");
    expect(steps[present].run).toBe('node tools/docker/ghcr-retention.mjs present --image "$IMAGE" --digest "$INDEX"');
    expect(present).toBeLessThan(steps.findIndex((s) => s.name === "Record the image"));
  });

  it("tags only a published release, never moving a tag", () => {
    expect(wf.jobs.tag.if).toContain("needs.resolve.outputs.published == 'true'");
    const run = wf.jobs.tag.steps.map((s) => s.run ?? "").join("\n");
    expect(run).toContain('registry.mjs tag --image "$IMAGE" --digest "$INDEX" --tag "$VERSION"');
    expect(run).not.toContain("--floating");
  });
});

describe("hand-offs", () => {
  it("Release (server bundle) dispatches the image after both attach jobs, never failing its own run", () => {
    const job = workflow("release-server-bundle.yml").jobs.image;
    expect(job.needs).toEqual(["resolve", "attach-arm64"]);
    expect(job["continue-on-error"]).toBe(true);
    expect(job.permissions).toEqual({ actions: "write" });
    expect(job.steps[0].run).toContain("gh workflow run release-image.yml");
  });

  it("Release (publish final) dispatches the final's tag after publishing", () => {
    const job = workflow("release-publish-final.yml").jobs.image;
    expect(job.needs).toBe("publish");
    expect(job["continue-on-error"]).toBe(true);
    expect(job.steps[0].run).toContain("gh workflow run release-image.yml");
  });
});
