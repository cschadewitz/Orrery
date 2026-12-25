/** feed-update-e2e.yml (#863, item 5): build like desktop.yml, run the real update spec. */
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), "utf8"));
const STAGE = "Stage native addons for all requested Windows architectures";

const e2e = workflow("feed-update-e2e.yml");
const steps = e2e.jobs.update.steps;
const named = (name) => steps.find((step) => step.name === name);

it("stages native addons exactly as desktop.yml does", () => {
  const desktop = workflow("desktop.yml").jobs.package.steps.find((step) => step.name === STAGE);
  expect(named(STAGE).run).toBe(desktop.run);
});

it("is GitHub-hosted, read-only and secret-free", () => {
  expect(e2e.permissions).toEqual({ contents: "read" });
  expect(e2e.jobs.update["runs-on"]).toBe("${{ matrix.runner }}");
  expect(readFileSync(new URL("../../.github/workflows/feed-update-e2e.yml", import.meta.url), "utf8")).not.toContain(
    "secrets.",
  );
});

it("packages two versions, installs the older and updates through the local feed", () => {
  expect(e2e.env).toEqual({ FROM_VERSION: "99.0.0", TO_VERSION: "99.0.1" });
  const order = ["Package N and N+1", "Install N", "Trust a throwaway localhost certificate", "Lay out the local feed"];
  const positions = order.map((name) => steps.indexOf(named(name)));
  expect(positions.every((p) => p > 0)).toBe(true);
  expect([...positions].sort((a, b) => a - b)).toEqual(positions);
  const run = named("Update N to N+1 through the local feed");
  expect(run.run).toContain("node tools/deploy/feed-local.js serve");
  expect(run.run.trimEnd().split("\n").at(-1).trim()).toBe("pnpm run app:windows-update");
  expect(run.env.ORRERY_UPDATE_URL).toMatch(/^https:\/\/localhost:\d+\/$/);
});

it("runs on pull requests that touch the feed Worker or the update driver", () => {
  for (const path of ["tools/deploy/feed-worker/**", "packages/app/src/main/update-driver.ts"])
    expect(e2e.on.pull_request.paths).toContain(path);
});

it("leaves a lockfile-only change to the nightly run, but not a bump of the packaging tools (#2492)", () => {
  expect(e2e.on.pull_request.paths).not.toContain("pnpm-lock.yaml");
  expect(e2e.on.schedule).toHaveLength(1);
  // These bumps change this manifest, since it names an exact lower bound for each.
  expect(e2e.on.pull_request.paths).toContain("packages/app/package.json");
  const manifest = JSON.parse(readFileSync(new URL("../../packages/app/package.json", import.meta.url), "utf8"));
  const declared = { ...manifest.dependencies, ...manifest.devDependencies };
  for (const name of ["electron", "electron-builder", "electron-updater"])
    expect(declared[name]).toMatch(/^\^\d+\.\d+\.\d+$/);
});

it("skips the bot's sync pull requests, as the other hour-long Windows tests do (#2492)", () => {
  const skip = "${{ !startsWith(github.head_ref, 'feature-sync/') }}";
  for (const name of ["feed-update-e2e.yml", "windows-power-cut.yml", "windows-restart.yml"])
    for (const [id, job] of Object.entries(workflow(name).jobs))
      // A job that needs a skipped one is skipped with it.
      if (!job.needs) expect(job.if, `${name} ${id}`).toBe(skip);
      else expect(job.if, `${name} ${id}`).toBeUndefined();
});

it("packages into dist/release, which electron-builder.yml keeps out of the app", () => {
  // Elsewhere under dist/, N+1 would package N's installer into its own app.asar.
  expect(readFileSync(new URL("../../packages/app/electron-builder.yml", import.meta.url), "utf8")).toContain(
    '- "!dist/release"',
  );
  expect(named("Package N and N+1").run).toContain('-c.directories.output="dist/release/update-e2e/$version"');
});

it("updates every architecture the feed serves, arm64 on a native arm64 runner (#889)", async () => {
  const { SERVED_ARCHES } = await import("../deploy/feed-worker/worker.js");
  const { include } = e2e.jobs.update.strategy.matrix;
  expect(include).toEqual([
    { arch: "x64", runner: "windows-latest", mode: "manual" },
    { arch: "arm64", runner: "windows-11-arm", mode: "manual" },
    // Automatic updates (#566) on x64, one install path per job.
    { arch: "x64", runner: "windows-latest", mode: "automatic-idle" },
    { arch: "x64", runner: "windows-latest", mode: "automatic-close" },
    // The update supervisor (#995) over the real NSIS installer, no app and no feed.
    { arch: "x64", runner: "windows-latest", mode: "supervised" },
    { arch: "arm64", runner: "windows-11-arm", mode: "supervised" },
    // The application handoff (#995) on the installed app with the flag on: signed, and refused.
    { arch: "x64", runner: "windows-latest", mode: "handoff" },
    { arch: "x64", runner: "windows-latest", mode: "handoff-refused" },
  ]);
  // Every architecture the feed serves is supervised too (#995).
  expect(include.filter((entry) => entry.mode === "supervised").map((entry) => entry.arch)).toEqual(SERVED_ARCHES);
  expect(named("Update N to N+1 through the local feed").if).toBe("matrix.mode != 'supervised'");
  expect(named("Update N to N+1 through the update supervisor").if).toBe("matrix.mode == 'supervised'");
  const manual = include.filter((entry) => entry.mode === "manual");
  expect(manual.map((entry) => entry.arch)).toEqual(SERVED_ARCHES);
  expect(named("Update N to N+1 through the local feed").env.ORRERY_UPDATE_MODE).toBe("${{ matrix.mode }}");
  expect(e2e.jobs.update.strategy["fail-fast"]).toBe(false);
  expect(e2e.jobs.update.env).toEqual({ ARCH: "${{ matrix.arch }}" });
  expect(named("Package N and N+1").run).toContain('--"$ARCH"');
  expect(named("Package N and N+1").run).toContain('-c.publish.channel="latest-$ARCH"');
  expect(named("Lay out the local feed").run).toContain('"$dir/latest-$ARCH.yml"');
  expect(steps.map((step) => step.run ?? "").join("\n")).not.toMatch(/win-x64\.exe|latest-x64/);
});

it("signs only the handoff job, with a throwaway certificate it trusts itself (#995)", () => {
  const signer = named("Make a throwaway code-signing certificate");
  expect(signer.if).toBe("matrix.mode == 'handoff'");
  expect(steps.indexOf(signer)).toBeLessThan(steps.indexOf(named("Package N and N+1")));
  expect(signer.run).toContain("New-SelfSignedCertificate -Type CodeSigningCert");
  expect(signer.run).toContain("certutil -f -addstore Root");
  const pack = named("Package N and N+1").run;
  expect(pack).toContain('if [ -n "${UPDATE_TEST_SIGNER:-}" ]; then');
  expect(pack).toContain('-c.win.signtoolOptions.publisherName="$UPDATE_TEST_SIGNER"');
  expect(pack).toContain("-c.forceCodeSigning=true");
});
