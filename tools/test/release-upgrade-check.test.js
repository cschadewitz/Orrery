/** release-upgrade-check.yml (#566): the native Windows upgrade check that gates a final. */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const text = (name) => readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), "utf8");
const workflow = (name) => parse(text(name));
const STAGE = "Stage native addons for all requested Windows architectures";

const check = workflow("release-upgrade-check.yml");
const step = (job, name) => check.jobs[job].steps.find((s) => s.name === name);

it("stages native addons for the rehearsal exactly as desktop.yml does", () => {
  const desktop = workflow("desktop.yml").jobs.package.steps.find((s) => s.name === STAGE);
  expect(step("rehearse", STAGE).run).toBe(desktop.run);
});

it("is read-only except for reading drafts and writing the record, and holds no secret", () => {
  expect(check.permissions).toEqual({ contents: "read" });
  expect(check.jobs.target.permissions).toEqual({ contents: "write" });
  expect(check.jobs.record.permissions).toEqual({ contents: "write" });
  expect(check.jobs.check.permissions).toBeUndefined();
  expect(check.jobs.rehearse.permissions).toBeUndefined();
  expect(text("release-upgrade-check.yml")).not.toContain("secrets.");
  for (const job of ["check", "rehearse"]) expect(check.jobs[job]["runs-on"]).toBe("windows-latest");
});

it("runs only this revision's tooling where it can write", () => {
  for (const job of ["target", "record"]) {
    const checkout = check.jobs[job].steps[0];
    expect(checkout.with).toEqual({ ref: "${{ github.sha }}", "persist-credentials": false });
    const scripts = check.jobs[job].steps.filter((s) => s.run).map((s) => s.run);
    expect(scripts.join("\n")).not.toMatch(/pnpm|node /);
  }
  expect(check.jobs.target.if).toContain("github.ref == 'refs/heads/main'");
  expect(check.jobs.record.needs).toEqual(["target", "check"]);
  expect(check.jobs.record.concurrency).toEqual({
    group: "release-draft-writes",
    "cancel-in-progress": false,
    queue: "max",
  });
});

it("checks the installers' signatures before installing either, then runs the upgrade spec", () => {
  const names = check.jobs.check.steps.map((s) => s.name);
  const verify = names.indexOf("Both installers are the expected bytes, validly signed by the publisher");
  const run = names.indexOf("Install the previous release, then the candidate over it");
  expect(verify).toBeGreaterThan(0);
  expect(run).toBeGreaterThan(verify);
  expect(check.jobs.check.steps[run].run).toBe("pnpm run app:windows-store-upgrade");
  expect(step("rehearse", "Install the previous release, then the candidate over it").run).toBe(
    "pnpm run app:windows-store-upgrade",
  );
});

it("is dispatched by the attach for the draft it attached to", () => {
  const attach = workflow("release-attach-signed.yml");
  const job = attach.jobs["upgrade-check"];
  expect(job.needs).toBe("attach");
  expect(job.permissions).toEqual({ actions: "write" });
  expect(job.steps.every((s) => !s.uses)).toBe(true);
  expect(job.steps[0].run).toContain(
    'gh workflow run release-upgrade-check.yml --repo "$GITHUB_REPOSITORY" --ref main -f release_id="$ID"',
  );
  expect(attach.jobs.attach.outputs).toEqual({ id: "${{ steps.attached.outputs.id }}" });
});

it("names its record job as the receipt release-attach.sh publish requires", () => {
  const o = (key) => `\${{ needs.target.outputs.${key} }}`;
  expect(check.jobs.record.name).toBe(
    `upgrade check receipt: release ${o("id")} v${o("version")} ${o("sha")} ${o("exe")} ` +
      `from release ${o("from_id")} v${o("from")} ${o("from_sha")} ${o("from_exe")}`,
  );
  const script = readFileSync(new URL("../deploy/release-attach.sh", import.meta.url), "utf8");
  expect(script).toContain('echo "upgrade check receipt: release $1 v$2 $3 $4 from release $5 v$6 $7 $8"');
});

it("builds the baseline from its resolved commit and checks both installers' bytes before installing", () => {
  expect(check.jobs.check.steps[1].with.ref).toBe("${{ needs.target.outputs.from_sha }}");
  const verify = step("check", "Both installers are the expected bytes, validly signed by the publisher").run;
  expect(verify).toContain("$env:FROM_EXE");
  expect(verify).toContain("$env:EXE");
});

it("keeps every waiting member of the shared draft-writes queue (none replaces another)", () => {
  // Every job that reads and rewrites a release's notes, found by scanning all workflows, so a
  // new writer outside the group or with another queue policy fails here. GHCR retention's
  // delete job and the server image's tag writers share it too (#1867): their exclusion boundary.
  const members = [];
  for (const name of readdirSync(new URL("../../.github/workflows/", import.meta.url))
    .filter((n) => n.endsWith(".yml"))
    .sort()) {
    const w = workflow(name);
    if (w.concurrency?.group === "release-draft-writes") members.push([name, "(workflow)", w.concurrency]);
    for (const [job, j] of Object.entries(w.jobs))
      if (j.concurrency?.group === "release-draft-writes") members.push([name, job, j.concurrency]);
  }
  expect(members.map(([name, job]) => `${name} ${job}`)).toEqual([
    "ghcr-retention.yml delete",
    "release-accept-arm64.yml record",
    "release-accept-arm64.yml x64-only",
    "release-accept-image.yml record",
    "release-accept-image.yml drop-image",
    "release-attach-signed.yml attach",
    "release-image-tags.yml move",
    "release-image.yml record",
    "release-image.yml tag",
    "release-publish-final.yml (workflow)",
    "release-server-bundle-windows.yml attach",
    "release-server-bundle.yml attach",
    "release-server-bundle.yml attach-arm64",
    "release-upgrade-check.yml record",
  ]);
  for (const [, , c] of members)
    expect(c).toEqual({ group: "release-draft-writes", "cancel-in-progress": false, queue: "max" });
});

it("re-dispatches a missing upgrade check from the attach's reconcile", () => {
  const steps = workflow("release-attach-signed.yml").jobs.reconcile.steps;
  expect(steps.some((s) => s.run === "bash tools/deploy/release-attach.sh upgrade-reconcile")).toBe(true);
});

it("stages a Latest published before the rename under the name the Windows check opens", () => {
  // The download runs for real against a stub `gh`: the Latest's only x64 installer carries the
  // pre-rename name, and must reach the check job, through the artifact, as the bytes it verifies.
  const root = mkdtempSync(join(tmpdir(), "upgrade-handoff-"));
  try {
    const bin = join(root, "bin");
    mkdirSync(bin);
    const oldName = "ORCA-0.8.2-win-x64.exe"; // rename-keep: a v0.8 installer name
    writeFileSync(
      join(bin, "gh"),
      [
        "#!/usr/bin/env bash",
        'if [[ "$1" == api ]]; then printf "to bytes"; exit 0; fi',
        'dir=; while [[ $# -gt 0 ]]; do [[ "$1" == --dir ]] && dir=$2; shift; done',
        `printf "from bytes" > "$dir/${oldName}"`,
      ].join("\n"),
      { mode: 0o755 },
    );
    const sha = (s) => `sha256:${createHash("sha256").update(s).digest("hex")}`;
    const download = step("target", "Download both installers").run;
    const result = spawnSync("bash", ["-c", download], {
      cwd: root,
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${bin}:${process.env.PATH}`,
        REPO: "o/r",
        VERSION: "0.9.0",
        ASSET: "1",
        EXE: sha("to bytes"),
        FROM: "0.8.2",
        FROM_EXE: sha("from bytes"),
      },
    });
    expect(result.status, result.stderr).toBe(0);
    const opened = /\$from = "(installers\/from\/[^"]+)"/.exec(
      step("check", "Both installers are the expected bytes, validly signed by the publisher").run,
    )[1];
    const path = join(root, opened.replace("$($env:FROM)", "0.8.2"));
    expect(readFileSync(path, "utf8")).toBe("from bytes");
    expect(existsSync(join(root, "installers", "from", oldName))).toBe(false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
