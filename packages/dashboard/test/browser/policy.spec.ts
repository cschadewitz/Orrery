/**
 * #2008: the dashboard in a real browser engine with its Content-Security-Policy enforced.
 * `pnpm run dashboard:policy`, after `pnpm run build`.
 *
 * The built CLI serves a synthetic workspace with the `daemon-dashboard` flag on and the
 * dashboard on its loopback listener; Chromium (the workspace's own Electron, so nothing needs
 * `playwright install`) opens `/dashboard/`. A preload records every `securitypolicyviolation`
 * event, and the console is read for "Refused to ..." lines. The page must render (its one
 * script ran), take its styles and fonts from the bundle (its stylesheet and `font-src` loads
 * were allowed), and record no violation. A control then inserts an inline script, which the
 * policy must block and the recorder must see, so a silent recorder cannot pass the test.
 * Then it signs in with a `viewer` credential issued by the built CLI and walks every screen at
 * phone width: each reads through the session, shows no sideways scroll and records no violation.
 * A second daemon is a hub (#2013) with one member that is not enrolled, so it is never dialed:
 * its sign-in lands on the Fleet, which is walked at phone width with that member's screen, and
 * reached by keyboard.
 *
 * This spec reaches the daemon only over HTTP and starts it as a separate program: the
 * dashboard's import boundary holds for its tests too.
 */
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repo = (relative: string) => fileURLToPath(new URL(`../../../../${relative}`, import.meta.url));
const CLI = repo("packages/cli/dist/main.js");
const EMBEDDED = repo("packages/dashboard/dist/embedded.js");
const electronPath = createRequire(repo("packages/app/package.json"))("electron") as unknown as string;
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];

/** Electron's main process: one hidden window on the URL it is given, with the recorder. */
const MAIN = `
const { app, BrowserWindow } = require("electron");
const { join } = require("node:path");
globalThis.openWindow = async () => {
  await app.whenReady();
  const window = new BrowserWindow({
    show: false,
    webPreferences: { preload: join(__dirname, "preload.cjs"), sandbox: true, contextIsolation: true },
  });
  void window.loadURL(process.argv[process.argv.length - 1]);
};
`;
/** Runs before the page's own script; the DOM is shared, so it hears the page's violations. */
const PRELOAD = `
window.addEventListener("securitypolicyviolation", (event) => {
  console.error("csp-violation " + event.effectiveDirective + " " + event.blockedURI);
}, true);
`;

/**
 * The window of `MAIN`'s program, opened once Playwright is connected. With `executablePath`, Playwright does not
 * hold the program back while it connects, and a window that it meets on its empty first document can leave
 * `electron.launch` waiting for good.
 */
async function openWindow(app: ElectronApplication): Promise<Page> {
  const opened = app.firstWindow();
  await app.evaluate(() => (globalThis as unknown as { openWindow: () => Promise<void> }).openWindow());
  return opened;
}

let dir: string;
let hubDir: string;
let hubUrl: string;
const daemons: ChildProcess[] = [];
let app: ElectronApplication | undefined;
let page: Page;
/** What one step of the set-up may take, so that a step that hangs says so before the whole set-up is over. */
const STEP_MS = 45_000;
const console_: string[] = [];

/** A hub's configuration: one member, never enrolled, so the hub never dials it. */
const HUB_CONFIG = `# Synthetic: no agents or workflows, and one member that is not enrolled.
workflows: []
templates: []
remotes:
  - id: synthetic-member
    name: Synthetic member
    destination: ops@synthetic-member.example.invalid
dashboard:
  members: [synthetic-member]
`;

/** Start the built CLI on a synthetic workspace and read its URL from its readiness line. */
async function serve(
  workspace: string,
  configText = "# Synthetic: no agents or workflows.\nworkflows: []\ntemplates: []\n",
): Promise<string> {
  const config = join(workspace, "orrery.config.yaml");
  await writeFile(config, configText);
  const daemon = spawn(
    process.execPath,
    [CLI, "serve", "--cwd", workspace, "--config", config, "--host", "127.0.0.1", "--port", "0", "--dashboard"],
    {
      cwd: workspace,
      env: {
        PATH: process.env.PATH ?? "",
        HOME: workspace,
        TMPDIR: workspace,
        ORRERY_EXPERIMENTAL: "daemon-dashboard",
      },
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  daemons.push(daemon);
  const child = daemon;
  return new Promise((resolve, reject) => {
    let out = "";
    const late = setTimeout(
      () => reject(new Error(`the daemon runs and has not said that it listens after ${STEP_MS} ms`)),
      STEP_MS,
    );
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => {
      out += chunk;
      const ready = /listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(out);
      if (!ready?.[1]) return;
      clearTimeout(late);
      resolve(ready[1]);
    });
    child.once("exit", (code) => {
      clearTimeout(late);
      reject(new Error(`the daemon exited with ${code} before it listened`));
    });
  });
}

/** A `viewer` credential issued by the built CLI in `workspace`: its token. */
async function issueViewer(workspace: string): Promise<string> {
  const issued = await new Promise<string>((resolve, reject) => {
    const child = spawn(
      process.execPath,
      [
        CLI,
        "auth",
        "issue",
        "synthetic-viewer",
        "--preset",
        "viewer",
        "--json",
        "--cwd",
        workspace,
        "--config",
        join(workspace, "orrery.config.yaml"),
      ],
      {
        cwd: workspace,
        env: {
          PATH: process.env.PATH ?? "",
          HOME: workspace,
          TMPDIR: workspace,
          ORRERY_EXPERIMENTAL: "daemon-dashboard",
        },
      },
    );
    let out = "";
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => (out += chunk));
    child.once("exit", (code) => (code === 0 ? resolve(out) : reject(new Error(`auth issue exited with ${code}`))));
  });
  return (JSON.parse(issued) as { token: string }).token;
}

test.beforeAll(async () => {
  if (!existsSync(CLI) || !existsSync(EMBEDDED)) throw new Error("run `pnpm run build` first");
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-policy-"));
  const url = await serve(dir);
  hubDir = await mkdtemp(join(tmpdir(), "orrery-dashboard-policy-hub-"));
  hubUrl = await serve(hubDir, HUB_CONFIG);
  await writeFile(join(dir, "main.cjs"), MAIN);
  await writeFile(join(dir, "preload.cjs"), PRELOAD);
  app = await electron.launch({
    timeout: STEP_MS,
    executablePath: electronPath,
    args: [...osSandboxArgs, `--user-data-dir=${join(dir, "profile")}`, join(dir, "main.cjs"), `${url}/dashboard/`],
  });
  page = await openWindow(app);
  page.on("console", (message) => console_.push(`${message.type()} ${message.text()}`));
  await page.waitForLoadState("load");
});

test.afterAll(async () => {
  await app?.close();
  for (const daemon of daemons) daemon.kill("SIGTERM");
  if (dir) await rm(dir, { recursive: true, force: true });
  if (hubDir) await rm(hubDir, { recursive: true, force: true });
});

test("the page renders under the enforced policy and records no violation", async () => {
  // Signed out (and, until #2006's session routes land on this branch, with no session route to
  // ask), every path shows the sign-in screen.
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
  await expect(page.getByRole("banner")).toContainText("Orrery");
  // The stylesheet and the bundled faces loaded: style-src and font-src allowed them.
  const fonts = await page.evaluate(async () => {
    await document.fonts.ready;
    return {
      family: getComputedStyle(document.body).fontFamily,
      plex: document.fonts.check('16px "IBM Plex Sans"'),
      loaded: [...document.fonts].filter((face) => face.status === "loaded").length,
    };
  });
  expect(fonts.family).toContain("IBM Plex Sans");
  expect(fonts.plex).toBe(true);
  expect(fonts.loaded).toBeGreaterThan(0);
  expect(console_.filter((line) => /csp-violation|Refused to|Content Security Policy/i.test(line))).toEqual([]);
});

test("at phone width the page does not scroll sideways, and the field is reached by keyboard", async () => {
  await page.setViewportSize({ width: 360, height: 740 });
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
  // The window is hidden, so the OS may never give it focus (CI reports the page as inactive);
  // emulate a focused page so Tab moves focus as it does in a visible window. Focus is left
  // where the page put it on arrival: the first Tab must reach the skip link on its own.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  // From a fresh document that has focus and has focused nothing itself, one Tab reaches the
  // skip link. A Tab sent before the emulated focus takes hold goes nowhere, so a retry starts
  // over on a freshly loaded page rather than moving focus within the old one.
  let fresh = false;
  await expect(async () => {
    if (fresh) await page.reload();
    fresh = true;
    await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
    await expect.poll(() => page.evaluate(() => document.hasFocus())).toBe(true);
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "Skip to content" })).toBeFocused({ timeout: 2000 });
  }).toPass({ timeout: 20000 });
});

test("signed in with a viewer credential, every screen renders under the policy, at phone width", async () => {
  const before = console_.length;
  const token = await issueViewer(dir);
  await page.getByLabel("Credential").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Overview");
  for (const [nav, heading] of [
    ["Runs", "Runs"],
    ["Attention", "Waiting on a person"],
    ["Agents", "Agents"],
    ["Overview", "Overview"],
  ] as const) {
    await page.getByRole("navigation", { name: "Dashboard" }).getByRole("link", { name: nav }).click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(heading);
    // Read and shown, not still reading: the daemon answered through the session's reads.
    await expect(page.getByRole("main")).not.toContainText("Reading ");
    await expect(page.getByRole("main")).not.toContainText("refused");
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    );
    expect(overflow, nav).toBeLessThanOrEqual(0);
  }
  // A run this session cannot see reads as one that is not there.
  await page.evaluate(() => {
    history.pushState(null, "", "/dashboard/runs/synthetic-run-absent");
    dispatchEvent(new PopStateEvent("popstate"));
  });
  await expect(page.getByRole("main")).toContainText("not on this daemon");
  expect(
    console_.slice(before).filter((line) => /csp-violation|Refused to|Content Security Policy/i.test(line)),
  ).toEqual([]);
  // The daemon must end the session, not only the page: a reload after sign-out shows sign-in.
  const ended = page.waitForResponse(
    (response) => response.url().endsWith("/dashboard/api/session") && response.request().method() === "DELETE",
  );
  await page.getByRole("button", { name: "Sign out" }).click();
  expect((await ended).status()).toBe(204);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
  await page.reload();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
});

test("asking the owner: the page shows a code, the CLI approves it, and the page signs in (#2018)", async () => {
  const before = console_.length;
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
  await page.getByRole("button", { name: "Ask the owner" }).click();
  // Focus moves to the control that replaced the one pressed.
  await expect(page.getByRole("button", { name: "Cancel" })).toBeFocused();
  const code = (await page.locator(".orrery-dash-signin__code").textContent())?.trim() ?? "";
  expect(code).toMatch(/^[2-9A-HJ-KM-NP-Z]{4}-[2-9A-HJ-KM-NP-Z]{4}$/);
  // Nothing about the request is in the address bar.
  expect(page.url()).not.toContain(code);
  const approved = await new Promise<string>((resolve, reject) => {
    const child = spawn(
      process.execPath,
      [CLI, "dashboard", "approve", code, "--json", "--cwd", dir, "--config", join(dir, "orrery.config.yaml")],
      {
        cwd: dir,
        env: { PATH: process.env.PATH ?? "", HOME: dir, TMPDIR: dir, ORRERY_EXPERIMENTAL: "daemon-dashboard" },
      },
    );
    let out = "";
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => (out += chunk));
    child.once("exit", (status) =>
      status === 0 ? resolve(out) : reject(new Error(`dashboard approve exited with ${status}`)),
    );
  });
  const result = JSON.parse(approved) as { approved: boolean; principal: string; token?: unknown };
  expect(result.approved).toBe(true);
  expect(result.token).toBeUndefined();
  expect(approved).not.toMatch(/orca1\./);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Overview", { timeout: 15000 });
  await expect(page.getByRole("region", { name: "This session" })).toContainText(result.principal);
  expect(
    console_.slice(before).filter((line) => /csp-violation|Refused to|Content Security Policy/i.test(line)),
  ).toEqual([]);
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
});

test("the policy blocks an inline script, and the recorder sees it", async () => {
  const before = console_.length;
  const ran = await page.evaluate(() => {
    const script = document.createElement("script");
    script.textContent = "window.__inlineRan = true;";
    document.body.append(script);
    return (window as unknown as { __inlineRan?: boolean }).__inlineRan === true;
  });
  expect(ran).toBe(false);
  await expect.poll(() => console_.slice(before).some((line) => line.includes("csp-violation script-src"))).toBe(true);
});

test("on a hub, a sign-in lands on the Fleet, which works at phone width and by keyboard", async () => {
  const before = console_.length;
  await page.setViewportSize({ width: 360, height: 740 });
  await page.goto(`${hubUrl}/dashboard/`);
  await page.getByLabel("Credential").fill(await issueViewer(hubDir));
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Fleet");
  await expect(page).toHaveURL(/\/dashboard\/fleet$/);
  const main = page.getByRole("main");
  await expect(main).not.toContainText("Reading ");
  // The hub's own card, then the member, which says in words why it is not current.
  await expect(page.getByRole("region", { name: /^Synthetic member/ })).toContainText("Sign-in refused. Enroll again.");
  await expect(page.getByRole("region", { name: "Totals" })).toContainText("Over 1 of 2");
  const sideways = () =>
    page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(await sideways()).toBeLessThanOrEqual(0);
  // A member's screen, as a link from elsewhere would open it: it says which daemon, and that it did not answer.
  await page.evaluate(() => {
    history.pushState(null, "", "/dashboard/daemons/synthetic-member/runs");
    dispatchEvent(new PopStateEvent("popstate"));
  });
  await expect(page.getByRole("navigation", { name: "Daemon" })).toContainText("synthetic-member");
  await expect(main).not.toContainText("Reading ");
  await expect(main).toContainText("Unavailable");
  expect(await sideways()).toBeLessThanOrEqual(0);
  await page.getByRole("navigation", { name: "Dashboard" }).getByRole("link", { name: "Fleet" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Fleet");

  // By keyboard, from a freshly loaded Fleet each try: the first Tab reaches the skip link, and
  // following it puts focus on the screen's content. Focus is never moved by script or blurred.
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await expect(async () => {
    await page.reload();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Fleet");
    await expect.poll(() => page.evaluate(() => document.hasFocus())).toBe(true);
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "Skip to content" })).toBeFocused({ timeout: 2000 });
    await page.keyboard.press("Enter");
    await expect(main).toBeFocused({ timeout: 2000 });
  }).toPass({ timeout: 20000 });
  // The same from the hub's root with the saved session: the page's own move to the Fleet is
  // part of loading it, so it takes no focus and the first Tab still reaches the skip link.
  await expect(async () => {
    await page.goto(`${hubUrl}/dashboard/`);
    await expect(page).toHaveURL(/\/dashboard\/fleet$/);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Fleet");
    await expect.poll(() => page.evaluate(() => document.hasFocus())).toBe(true);
    expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "Skip to content" })).toBeFocused({ timeout: 2000 });
  }).toPass({ timeout: 20000 });
  expect(await sideways()).toBeLessThanOrEqual(0);
  expect(
    console_.slice(before).filter((line) => /csp-violation|Refused to|Content Security Policy/i.test(line)),
  ).toEqual([]);
  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign in");
});
