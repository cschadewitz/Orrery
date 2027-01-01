/** Hold ios-testflight.yml's split and gate, and prove archive-check.py on synthetic archives. */
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(new URL("../../.github/workflows/ios-testflight.yml", import.meta.url), "utf8"));
const script = fileURLToPath(new URL("../../apps/ios/scripts/archive-check.py", import.meta.url));
const exportOptions = readFileSync(new URL("../../apps/ios/ExportOptions.plist", import.meta.url), "utf8");

describe("ios-testflight.yml", () => {
  const { validate, upload } = workflow.jobs;
  const names = (job) => job.steps.map(({ name, uses }) => name ?? uses);
  const index = (job, name) => names(job).indexOf(name);

  it("has no schedule, and validates pull requests and pushes without secrets", () => {
    expect(Object.keys(workflow.on).sort()).toEqual(["pull_request", "push", "workflow_dispatch"]);
    expect(workflow.on.push.branches).toEqual(["main", "feature/**"]);
    expect(validate.environment).toBeUndefined();
    expect(JSON.stringify(validate)).not.toContain("secrets.");
    expect(validate["runs-on"]).toBe("macos-15");
    expect(validate.strategy.matrix.xcode).toContain("16.4");
    expect(validate.strategy.matrix.xcode).toContain(workflow.env.UPLOAD_XCODE_VERSION);
    const archive = validate.steps.find(({ name }) => name === "Archive without signing");
    expect(archive.run).toContain("CODE_SIGNING_ALLOWED=NO");
    const check = validate.steps.find(({ name }) => name === "Check archive metadata and entitlements");
    expect(check.run).toContain("--mode unsigned");
    const report = validate.steps.find(({ uses }) => uses?.startsWith("actions/upload-artifact@"));
    expect(report.if).toBe("${{ always() }}");
  });

  it("uploads only from main, by hand or on push while IOS_TESTFLIGHT_AUTO_UPLOAD is true", () => {
    expect(upload.needs).toBe("validate");
    expect(upload.environment).toBe("ios-testflight");
    const gate = upload.if.replace(/\s+/g, " ").trim();
    expect(gate).toBe(
      "github.ref == 'refs/heads/main' && (github.event_name == 'workflow_dispatch' || " +
        "(github.event_name == 'push' && vars.IOS_TESTFLIGHT_AUTO_UPLOAD == 'true'))",
    );
    expect(upload.concurrency).toEqual({ group: "ios-testflight-upload", "cancel-in-progress": false });
  });

  it("builds the SHA validate checked, never a branch name", () => {
    const checkout = (job) => job.steps.find(({ uses }) => uses?.startsWith("actions/checkout@"));
    expect(checkout(validate).with.ref).toBe("${{ github.sha }}");
    expect(validate.outputs.sha).toBe("${{ steps.sha.outputs.sha }}");
    expect(checkout(upload).with.ref).toBe("${{ needs.validate.outputs.sha }}");
    const confirm = upload.steps.find(({ name }) => name === "Confirm the commit is the validated one");
    expect(confirm.run).toContain('"$sha" != "$VALIDATED_SHA"');
    expect(confirm.run).toContain('"$sha" != "$GITHUB_SHA"');
    expect(JSON.stringify(workflow)).not.toMatch(/ls-remote|FEATURE_BRANCH/);
  });

  it("checks the signed archive and the exported .ipa before the upload step", () => {
    const up = index(upload, "Upload to TestFlight");
    expect(up).toBeGreaterThan(-1);
    expect(index(upload, "Check the signed archive")).toBeGreaterThan(index(upload, "Archive signed"));
    expect(index(upload, "Check the signed archive")).toBeLessThan(up);
    expect(index(upload, "Check the App Store export")).toBeGreaterThan(index(upload, "Export for App Store Connect"));
    expect(index(upload, "Check the App Store export")).toBeLessThan(up);
    const signed = upload.steps[index(upload, "Check the signed archive")];
    expect(signed.run).toContain("--mode signed");
    const dist = upload.steps[index(upload, "Check the App Store export")];
    expect(dist.run).toContain("--mode distribution");
    for (const step of [signed, dist]) expect(step.run).toContain("--watch-entitlements");
    expect(upload.steps[up].run).toContain('--file "$IPA_PATH"');
    // The export writes the .ipa and sends nothing; only the checked file is uploaded.
    expect(exportOptions).toMatch(/<key>destination<\/key>\s*<string>export<\/string>/);
    expect(exportOptions).toMatch(/<key>testFlightInternalTestingOnly<\/key>\s*<true\/>/);
  });

  it("skips with a notice when a secret is missing, and always deletes the key", () => {
    const first = upload.steps[0];
    expect(first.id).toBe("secrets");
    expect(first.run).toContain("::notice title=TestFlight upload skipped::");
    for (const step of upload.steps.slice(1)) {
      if (step.name === "Delete the API key") expect(step.if).toBe("${{ always() }}");
      else expect(step.if).toContain("steps.secrets.outputs.ready == 'true'");
    }
  });
});

describe("archive-check.py", () => {
  const root = mkdtempSync(join(tmpdir(), "archive-check-"));
  afterAll(() => rmSync(root, { recursive: true, force: true }));
  const team = "ABCDE12345";
  const bundle = "com.schadewitz.orrery.companion";
  let count = 0;

  const xml = (value) => {
    if (typeof value === "boolean") return value ? "<true/>" : "<false/>";
    if (typeof value === "number") return `<integer>${value}</integer>`;
    if (Array.isArray(value)) return `<array>${value.map(xml).join("")}</array>`;
    if (typeof value === "object")
      return `<dict>${Object.entries(value)
        .map(([k, v]) => `<key>${k}</key>${xml(v)}`)
        .join("")}</dict>`;
    return `<string>${value}</string>`;
  };
  const plist = (path, value) =>
    writeFileSync(path, `<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">${xml(value)}</plist>\n`);

  const info = (extra = {}) => ({
    CFBundleIdentifier: bundle,
    CFBundleShortVersionString: "0.1.0",
    CFBundleVersion: "41.1",
    CFBundlePackageType: "APPL",
    CFBundleDisplayName: "Orrery",
    ITSAppUsesNonExemptEncryption: false,
    LSRequiresIPhoneOS: true,
    MinimumOSVersion: "18.0",
    UIDeviceFamily: [1],
    NSCameraUsageDescription: "Scans the pairing code.",
    NSFaceIDUsageDescription: "Confirms each command.",
    ...extra,
  });
  const watchBundle = `${bundle}.watchkitapp`;
  const watchInfo = (extra = {}) => ({
    CFBundleIdentifier: watchBundle,
    CFBundleShortVersionString: "0.1.0",
    CFBundleVersion: "41.1",
    CFBundlePackageType: "APPL",
    CFBundleDisplayName: "Orrery",
    ITSAppUsesNonExemptEncryption: false,
    WKApplication: true,
    WKCompanionAppBundleIdentifier: bundle,
    MinimumOSVersion: "10.0",
    UIDeviceFamily: [4],
    ...extra,
  });
  const watchEnts = (extra = {}) => ({
    "application-identifier": `${team}.${watchBundle}`,
    "com.apple.developer.team-identifier": team,
    "get-task-allow": true,
    ...extra,
  });
  const signedEnts = (extra = {}) => ({
    "application-identifier": `${team}.${bundle}`,
    "com.apple.developer.team-identifier": team,
    "aps-environment": "development",
    "get-task-allow": true,
    ...extra,
  });

  const run = (
    mode,
    { infoPlist = info(), ents, profile = mode !== "unsigned", nested = false, archive, watch = {} } = {},
  ) => {
    const dir = join(root, String(count++));
    const app = join(dir, "Orrery Companion.app");
    mkdirSync(app, { recursive: true });
    plist(join(app, "Info.plist"), infoPlist);
    if (profile) writeFileSync(join(app, "embedded.mobileprovision"), "profile");
    if (nested) mkdirSync(join(app, "PlugIns", "Widget.appex"), { recursive: true });
    plist(join(dir, "ents.plist"), ents);
    if (watch) {
      const watchApp = join(app, "Watch", "Orrery Watch.app");
      mkdirSync(watchApp, { recursive: true });
      plist(join(watchApp, "Info.plist"), watch.infoPlist ?? watchInfo());
      if (profile) writeFileSync(join(watchApp, "embedded.mobileprovision"), "profile");
      if (watch.nested) mkdirSync(join(watchApp, "PlugIns", "Complication.appex"), { recursive: true });
      if (watch.second) mkdirSync(join(app, "Watch", "Other.app"));
    }
    const args = [script, "--mode", mode, "--app", app, "--entitlements", join(dir, "ents.plist")];
    if (archive) {
      plist(join(dir, "archive.plist"), { ApplicationProperties: archive });
      args.push("--archive-info", join(dir, "archive.plist"));
    }
    if (mode !== "unsigned") {
      plist(join(dir, "watch.plist"), watch?.ents ?? watchEnts({ "get-task-allow": mode === "signed" }));
      args.push("--watch-entitlements", join(dir, "watch.plist"));
    }
    args.push("--bundle-id", bundle, "--version", "0.1.0", "--build", "41.1", "--report", join(dir, "report"));
    const env = { ...process.env, EXPECTED_TEAM_ID: mode === "unsigned" ? "" : team };
    const result = spawnSync("python3", ["-I", ...args], { encoding: "utf8", env });
    const report = JSON.parse(readFileSync(join(dir, "report", "report.json"), "utf8"));
    const md = readFileSync(join(dir, "report", "report.md"), "utf8");
    const failed = report.checks.filter(({ ok }) => !ok).map(({ check }) => check);
    return { status: result.status, report, md, failed, stdout: result.stdout };
  };

  const archiveProps = { CFBundleIdentifier: bundle, CFBundleShortVersionString: "0.1.0", CFBundleVersion: "41.1" };

  it("passes a clean unsigned archive with the source entitlements", () => {
    const r = run("unsigned", { ents: { "aps-environment": "development" }, archive: archiveProps });
    expect(r.failed).toEqual([]);
    expect(r.status).toBe(0);
    expect(r.md).toContain("passed");
  });

  it("passes a clean signed archive and a clean App Store export, and never writes the team id", () => {
    const signed = run("signed", { ents: signedEnts(), archive: archiveProps });
    expect(signed.failed).toEqual([]);
    expect(signed.status).toBe(0);
    const dist = run("distribution", {
      ents: signedEnts({ "aps-environment": "production", "get-task-allow": false, "beta-reports-active": true }),
    });
    expect(dist.failed).toEqual([]);
    expect(dist.status).toBe(0);
    for (const r of [signed, dist]) {
      expect(JSON.stringify(r.report)).not.toContain(team);
      expect(r.md).not.toContain(team);
      expect(r.stdout).not.toContain(team);
    }
  });

  it("fails on a wrong bundle id, version or build number", () => {
    const r = run("unsigned", {
      infoPlist: info({ CFBundleIdentifier: "com.example.other", CFBundleVersion: "1" }),
      ents: { "aps-environment": "development" },
      archive: { ...archiveProps, CFBundleShortVersionString: "0.2.0" },
    });
    expect(r.status).toBe(1);
    expect(r.failed).toEqual(
      expect.arrayContaining(["CFBundleIdentifier", "CFBundleVersion", "archive CFBundleShortVersionString"]),
    );
  });

  it("fails on an unexpected capability, a wrong push environment or a signing key in the source", () => {
    const extra = run("unsigned", {
      ents: { "aps-environment": "development", "com.apple.developer.healthkit": true, "get-task-allow": true },
    });
    expect(extra.status).toBe(1);
    expect(extra.failed).toEqual(
      expect.arrayContaining([
        "capabilities are exactly the expected ones",
        "the source entitlements hold no signing key",
      ]),
    );
    const missing = run("unsigned", { ents: {} });
    expect(missing.failed).toContain("entitlement aps-environment");
    const devInExport = run("distribution", { ents: signedEnts({ "get-task-allow": false }) });
    expect(devInExport.failed).toEqual(["entitlement aps-environment"]);
    const debuggable = run("distribution", { ents: signedEnts({ "aps-environment": "production" }) });
    expect(debuggable.failed).toEqual(["get-task-allow is false"]);
  });

  it("fails when signed for another team or app", () => {
    const r = run("signed", {
      ents: signedEnts({
        "application-identifier": `ZZZZZ99999.${bundle}`,
        "com.apple.developer.team-identifier": "ZZZZZ99999",
        "keychain-access-groups": ["ZZZZZ99999.*"],
      }),
    });
    expect(r.status).toBe(1);
    expect(r.failed).toHaveLength(3);
  });

  it("fails on an unexpected privacy prompt, a widening key, a nested bundle or a stray profile", () => {
    const r = run("unsigned", {
      infoPlist: info({
        NSLocationWhenInUseUsageDescription: "Where you are.",
        UIBackgroundModes: ["remote-notification"],
        NSAppTransportSecurity: { NSAllowsArbitraryLoads: true },
        CFBundleName: "$(PRODUCT_NAME)",
        ITSAppUsesNonExemptEncryption: true,
      }),
      ents: { "aps-environment": "development" },
      nested: true,
      profile: true,
    });
    expect(r.status).toBe(1);
    expect(r.failed).toEqual(
      expect.arrayContaining([
        "Info.plist privacy prompts are the expected ones",
        "Info.plist has no key that widens the app",
        "Info.plist keeps App Transport Security on",
        "Info.plist has no unresolved build setting",
        "Info.plist ITSAppUsesNonExemptEncryption",
        "no app extension or app clip in the bundle",
        "no provisioning profile in the unsigned archive",
      ]),
    );
    expect(r.stdout).toContain("::error title=Archive check (unsigned)::");
  });

  it("fails without the Watch app, or with a second one", () => {
    const ents = { "aps-environment": "development" };
    const none = run("unsigned", { ents, watch: null });
    expect(none.failed).toEqual(["the Watch folder holds exactly the expected app", "Watch app: is embedded"]);
    const two = run("unsigned", { ents, watch: { second: true } });
    expect(two.failed).toEqual(["the Watch folder holds exactly the expected app"]);
  });

  it("holds the Watch app to its own id, version, keys and no capability", () => {
    const r = run("signed", {
      ents: signedEnts(),
      watch: {
        infoPlist: watchInfo({
          CFBundleIdentifier: "com.example.watch",
          CFBundleVersion: "1",
          WKCompanionAppBundleIdentifier: "com.example.other",
          WKBackgroundModes: ["workout-processing"],
          NSMotionUsageDescription: "How you move.",
        }),
        ents: watchEnts({ "aps-environment": "development" }),
        nested: true,
      },
    });
    expect(r.status).toBe(1);
    expect([...r.failed].sort()).toEqual([
      "Watch app: CFBundleIdentifier",
      "Watch app: CFBundleVersion",
      "Watch app: Info.plist has no key that widens the app",
      "Watch app: Info.plist privacy prompts are the expected ones",
      "Watch app: WKCompanionAppBundleIdentifier",
      "Watch app: capabilities are exactly the expected ones",
      "Watch app: no app extension or app clip in the bundle",
    ]);
  });

  it("refuses a signed check without the team id", () => {
    const dir = join(root, "noteam");
    const app = join(dir, "App.app");
    mkdirSync(app, { recursive: true });
    plist(join(app, "Info.plist"), info());
    writeFileSync(join(app, "embedded.mobileprovision"), "profile");
    plist(join(dir, "e.plist"), signedEnts());
    const result = spawnSync(
      "python3",
      [
        "-I",
        script,
        "--mode",
        "signed",
        "--app",
        app,
        "--entitlements",
        join(dir, "e.plist"),
        "--bundle-id",
        bundle,
        "--version",
        "0.1.0",
        "--build",
        "41.1",
        "--report",
        join(dir, "r"),
      ],
      { encoding: "utf8", env: { ...process.env, EXPECTED_TEAM_ID: "" } },
    );
    expect(result.status).toBe(1);
    expect(result.stdout).toContain("EXPECTED_TEAM_ID is set");
  });
});
