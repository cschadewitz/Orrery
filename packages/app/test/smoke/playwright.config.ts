/**
 * Playwright's config for the Electron smoke, type and native acceptance specs.
 *
 * It lives here rather than at the repo root so that the root TypeScript project, whose
 * `include` already reaches every package's test folder, typechecks and lints it along
 * with the specs it configures.
 *
 * Only the Electron driver is used, so no browser project is declared and nothing needs
 * `playwright install`: the binary under test is the workspace's own `electron`
 * dependency. One worker, because there is one app, one daemon and one X display.
 *
 * ## Separate projects for independent checks
 *
 * - **`smoke`** (`pnpm run app:smoke`) launches the *built* app against a real daemon and
 *   audits every surface. It runs on Linux only: what it is about is the app coming up at
 *   all, and three runners would be paying three times for one answer. `views.spec.ts` is the
 *   same for the surfaces only a flag turns on, against a daemon of its own with the flags set.
 *   `remote-files.spec.ts` shows a picture and a video of a run in the same window (#2537), from a small daemon;
 *   `remote-files-daemon.spec.ts` shows a finished run's files in the artifact panel (#2533),
 *   from a real one; `open-file-daemon.spec.ts` opens files from where an agent named them
 *   (#2541), from a real one too; `kept-files.spec.ts` a picture whose daemon is gone (#2546);
 *   `workspace-files.spec.ts` one in a workspace that the app's sign-in could not read (#2540); and
 *   `current-files.spec.ts` files that a run goes on writing while they are on screen (#2545).
 * - **`upgrade-launch`** (`pnpm run app:upgrade-launch`) opens the built app on a store that
 *   Orrery 0.6.0 wrote, served by this commit's daemon (#863). Unlike the projects here it
 *   runs in `ci.yml` on pull requests, because it is small and an upgrade break is the kind
 *   nothing else catches before a release.
 * - **`type-proof`** (`pnpm run app:type-proof`) launches the renderer's dev server at
 *   `#type` and diffs committed per-platform screenshots. It runs on all three runners,
 *   because "do the bundled faces render the same on Linux, macOS and Windows" is a
 *   question only three machines can answer (#213).
 * - **`admission-intents`** launches the built app twice against one authenticated daemon
 *   and one disposable profile. Native safeStorage must encrypt and decrypt its retained
 *   intent across process exit. The existing macOS/Windows jobs run this independent gate.
 *
 * - **`revision-workflow`** uses real UI controls and a protected daemon for revision
 *   save/restart/CAS/review/delivery acceptance, on those same macOS/Windows runners.
 *
 * - **`linux-native`** (`pnpm run app:linux-native`) drives the *installed* `.deb` from
 *   `/opt/Orrery` in a disposable desktop session: Xvfb and headless Weston, a session bus, a
 *   locked GNOME keyring and its real unlock prompt (#857, #858). Linux only, on a
 *   GitHub-hosted runner; `packages/app/test/native-linux/README.md` has the details.
 *
 * - **`layout`** (`pnpm run app:layout`) points the built app at a daemon the demo seed filled
 *   (#1115) and measures and screenshots the 0.8.1 layout fixes (#1112, #1193, #1194, #1200),
 *   in a disposable Xvfb session with an unlocked keyring. Linux only;
 *   `packages/app/test/layout/layout.spec.ts` has the details.
 *
 * - **`windows-update`** (`pnpm run app:windows-update`) updates an *installed* Windows
 *   build from N to N+1 through a local copy of the feed Worker (#863), in
 *   `feed-update-e2e.yml` on a GitHub-hosted Windows runner.
 *
 * - **`windows-store-upgrade`** (`pnpm run app:windows-store-upgrade`) installs the previous
 *   release's signed installer, then a release candidate's over it, on a store the previous
 *   release wrote (#566), in `release-upgrade-check.yml` on a GitHub-hosted Windows runner.
 *
 * Separate projects in one config let the workflow say `--project=<name>`
 * and lets `toHaveScreenshot` put the project's name in a baseline's filename, beside the
 * platform it already puts there.
 *
 * ## Two things this file briefly said, and does not say any more
 *
 * The first Windows run of `type-proof` timed out in `beforeAll` at 180s with a log that
 * ended on Vite's `[optimizer] scanning dependencies`, and this project was given a 300s
 * budget for a cold start. It was not a cold start. With the larger budget the failure
 * renamed itself `electron.launch: Timeout 180000ms exceeded` — Playwright's own cap on the
 * launch call — and the trace had said so from the beginning: one call entered and never
 * returned, `Launch electron`, at +5.9s, with `createServer` and `listen` already resolved
 * behind it. The 300s is gone; Linux runs this hook in about 50s and macOS in about 30s, so
 * the shared budget was never the constraint.
 *
 * The second guess was that `electron.launch` was blocking on the binary download that
 * `node_modules/electron/index.js` does on first `require` — real, and worth keeping out of
 * a test hook, which is why `app-smoke.yml` now has a step for it. Also not the cause: that
 * step takes five seconds on Windows. The cause was a trailing path separator, and it is
 * written up where it lives, at the top of `type-proof.spec.ts`.
 *
 * Both are recorded because the logs will look like both again. A timeout that moves when
 * you raise it is naming a different call, not asking for a bigger number.
 */
import { defineConfig } from "@playwright/test";
import { fileURLToPath } from "node:url";

// `fileURLToPath`, never `new URL(...).pathname` — on Windows the latter yields
// `/D:/a/Orrery/...`, with a leading slash before the drive letter, which Playwright
// resolves against the cwd into `D:\D:\a\Orrery\...`. The first run of the three-OS
// type-proof job found this the only way it can be found: Linux and macOS were fine and
// Windows reported "No tests found" and an ENOENT on a doubled drive letter. `vitest.config.ts`
// already uses this helper for the same reason.
const here = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));

export default defineConfig({
  testDir: here("."),
  // Launching Electron, building a demo store and serving it is slower than a browser test;
  // the daemon's own startup has its own deadline inside `daemon.ts`, and the type proof
  // compiles main and preload and starts a Vite dev server before its first test.
  timeout: 180_000,
  expect: {
    timeout: 15_000,
    /**
     * A budget for the runner image moving under us, and nothing more.
     *
     * Antialiasing along a few edges is what a graphics driver or a Chromium point release
     * can move without anything being wrong. A face falling through to the OS changes whole
     * words and is orders of magnitude above this. When a diff does not fit here the answer
     * is a **deliberate baseline update with the reason in the commit message** — never a
     * larger number. `docs/DEVELOPMENT.md` says so at more length, because this is the line
     * that gets quietly raised.
     */
    toHaveScreenshot: { maxDiffPixelRatio: 0.002, animations: "disabled", scale: "css" },
  },
  workers: 1,
  forbidOnly: !!process.env.CI,
  retries: 0,
  // The default HTML folder is relative to the nearest package.json (packages/app),
  // while the workflow uploads the repo-root folder. Pin it so passing attachments
  // survive too; native acceptance's explicit output-directory environment still wins.
  reporter: process.env.CI
    ? [["list"], ["html", { open: "never", outputFolder: here("../../../../playwright-report") }]]
    : [["list"]],
  outputDir: here("../../../../test-results/app-smoke"),
  use: { trace: "retain-on-failure" },
  projects: [
    {
      name: "smoke",
      testMatch: [
        "app-shell.spec.ts",
        "views.spec.ts",
        "remote-files.spec.ts",
        "remote-files-daemon.spec.ts",
        "workspace-files.spec.ts",
        "open-file-daemon.spec.ts",
        "kept-files.spec.ts",
        "current-files.spec.ts",
      ],
    },
    { name: "upgrade-launch", testMatch: "upgrade-launch.spec.ts" },
    {
      name: "type-proof",
      testMatch: "type-proof.spec.ts",
    },
    {
      name: "admission-intents",
      testMatch: "admission-intents.spec.ts",
      outputDir: here("../../../../test-results/admission-intents"),
      // Only allowlisted evidence is attached. Never archive a profile, daemon store,
      // token file, protected journal, main-process arguments or network payloads.
      use: { trace: "off", screenshot: "off", video: "off" },
    },
    {
      name: "revision-workflow",
      testMatch: "revision-workflow.spec.ts",
      outputDir: here("../../../../test-results/revision-workflow"),
      // Synthetic public IDs, hashes, booleans and counts only; no protected content.
      use: { trace: "off", screenshot: "off", video: "off" },
    },
    {
      name: "windows-update",
      testDir: here("../windows-update"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/windows-update"),
      // The feed tokens are files the spec only names; never record requests or a profile.
      use: { trace: "off", video: "off", screenshot: "off" },
    },
    {
      name: "windows-store-upgrade",
      testDir: here("../windows-upgrade"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/windows-store-upgrade"),
      // Nothing to record: the store is the demo's, and the app runs on a throwaway profile.
      use: { trace: "off", video: "off", screenshot: "off" },
    },
    {
      name: "layout",
      testDir: here("../layout"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/layout"),
      // Screenshots of Orrery's own window on the demo seed's synthetic data; no profile or keyring.
      use: { trace: "off", video: "off" },
    },
    {
      // The daemon dashboard's page in Chromium with its Content-Security-Policy enforced (#2008):
      // `pnpm run dashboard:policy`. It launches the workspace's Electron as a plain browser
      // window on the page the built CLI serves; packages/dashboard/test/browser has the details.
      name: "dashboard-policy",
      testDir: here("../../../dashboard/test/browser"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/dashboard-policy"),
      // Synthetic workspaces, with no runs or one that delivers made-up files; nothing to record.
      use: { trace: "off", video: "off", screenshot: "off" },
    },
    {
      // The daemon dashboard's page following live daemons (#2252, #2013): `pnpm run dashboard:live`.
      // A run that changes, and a hub's member that stops and restarts behind a loopback sshd;
      // packages/cli/test/dashboard-live has the details.
      name: "dashboard-live",
      testDir: here("../../../cli/test/dashboard-live"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/dashboard-live"),
      // The page signs in with a credential; never record requests.
      use: { trace: "off", video: "off", screenshot: "off" },
    },
    {
      name: "linux-native",
      testDir: here("../native-linux"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/linux-native"),
      // Screenshots of Orrery's own window, and fixed start codes when it never connects; never a
      // profile, keyring or daemon store.
      use: { trace: "off", video: "off" },
    },
    {
      // The installed Mac app on a macOS runner (#388, #1838).
      name: "mac-native",
      testDir: here("../native-mac"),
      testMatch: "*.spec.ts",
      outputDir: here("../../../../test-results/mac-native"),
      // Screenshots of Orrery's own window only; never a profile, credential or daemon store.
      use: { trace: "off", video: "off" },
    },
  ],
});
