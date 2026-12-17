/**
 * #339 on the installed package: "Switch to SQLite" and "Switch back to files" in Config's
 * Workspace storage section, each a real restart of the installed app, on a workspace with run
 * history, and the history still there after each.
 *
 * The switch is off by default; this is the acceptance that gates offering it, so the app is
 * started with `ORRERY_SQLITE_SWITCH=1` (which `app.relaunch` passes on to the restarted app). The
 * spec completes first-run setup, runs the harmless sample, and then, for each direction:
 *
 * - confirms the switch, which drains and stops the daemon and writes the request;
 * - requires the old app to exit and the installed executable to start again by itself;
 * - waits for the store's format marker to record the other backend (and the database to be
 *   there, or gone), with no switch journal left;
 * - quits the restarted app, opens it again attached, and checks that Config names the backend,
 *   that every run is still listed, and (on SQLite) that a new sample run works there too, so
 *   the switch back has work done on SQLite to bring back.
 */
import { test, expect, type Page } from "@playwright/test";
import { access, mkdtemp, readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { NativeSession } from "./session.js";
import { commandLine, installedProcesses, launchInstalled, noneLeft, quit, type Launched } from "./app.js";
import {
  connected,
  disposableWorkspace,
  firstRunSetup,
  launchSample,
  openConfig,
  openLaunchWork,
  runs,
  type Workspace,
} from "./flows.js";

const SAMPLE = "orca-beta-local-check"; // rename-keep: the first-run sample's id, kept so existing workspaces still match
const ENABLED = { ORRERY_SQLITE_SWITCH: "1" };
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

test.describe.configure({ mode: "serial" });

let session: NativeSession;
let profile: string;
let chosen: Workspace;
let open: Launched | undefined;

const store = () => join(chosen.workspace, ".orrery");
const epoch = async () =>
  (JSON.parse(await readFile(join(store(), "store-format.json"), "utf8")) as { epoch: string }).epoch;
const exists = (path: string) =>
  access(path).then(
    () => true,
    () => false,
  );

/** Main (not helper) processes of the installed executable that are not `exclude`. */
async function mainProcesses(exclude: number): Promise<number[]> {
  const out: number[] = [];
  for (const pid of await installedProcesses())
    if (pid !== exclude && !(await commandLine(pid)).includes("--type=")) out.push(pid);
  return out;
}

async function succeededRuns(page: Page, count: number): Promise<string[]> {
  await expect
    .poll(async () => (await runs(page)).map((run) => `${run.workflowId}:${run.status}`), { timeout: 90_000 })
    .toEqual(Array.from({ length: count }, () => `${SAMPLE}:succeeded`));
  return (await runs(page)).map((run) => run.id).sort();
}

/**
 * Keep every refused bridge call from now on in the main process, so a launch that the app shows
 * only as "unavailable" can be diagnosed from the report: the app's own window keeps no reason.
 */
async function recordRefusals(): Promise<void> {
  await open!.app.evaluate(({ ipcMain }) => {
    const store = globalThis as unknown as { orreryRefusals?: unknown[] };
    if (store.orreryRefusals) return;
    const refusals: unknown[] = (store.orreryRefusals = []);
    const handlers = (ipcMain as unknown as { _invokeHandlers?: Map<string, (...args: unknown[]) => unknown> })
      ._invokeHandlers;
    for (const [channel, handler] of handlers ?? [])
      handlers!.set(channel, async (...args: unknown[]) => {
        try {
          const out = (await handler(...args)) as { ok?: boolean; error?: unknown } | undefined;
          if (out && out.ok === false) refusals.push({ channel, error: out.error });
          return out;
        } catch (error) {
          refusals.push({ channel, thrown: String(error) });
          throw error;
        }
      });
  });
}

/**
 * A launch stays retained in the app's protected intent journal after it succeeds, and a new
 * launch of the same workflow is refused until that one is explicitly abandoned ("The retained
 * command changed"). So a later sample goes the way a person starts new work: choose the
 * retained launch, restore it, then "Start explicit new work", which asks to abandon it. That question is a
 * native message box; it is answered "Abandon intent" here, since it is not what this tests.
 */
async function abandonRetainedLaunch(page: Page): Promise<void> {
  await open!.app.evaluate(({ dialog }) => {
    dialog.showMessageBox = async () => ({ response: 1, checkboxChecked: false });
  });
  await page.getByRole("button", { name: "Protected launch to restore" }).click();
  await page
    .getByRole("menuitem", { name: new RegExp(`^${SAMPLE} \\(direct\\)`) })
    .first()
    .click();
  const guided = page.getByRole("region", { name: "Guided launch" });
  await guided.getByRole("button", { name: "Restore protected launch" }).click();
  await expect(guided.getByText("A protected launch intent was restored.").first()).toBeVisible({ timeout: 30_000 });
  await guided.getByRole("button", { name: "Start explicit new work" }).click();
  await expect(guided.getByText("New work selected.").first()).toBeVisible({ timeout: 30_000 });
}

async function runSample(page: Page, count: number): Promise<string[]> {
  await openLaunchWork(page);
  await recordRefusals();
  if (count > 1) await abandonRetainedLaunch(page);
  await launchSample(page);
  try {
    return await succeededRuns(page, count);
  } catch (error) {
    const refusals = await open!.app.evaluate(
      () => (globalThis as unknown as { orreryRefusals?: unknown[] }).orreryRefusals ?? [],
    );
    await test.info().attach("bridge-refusals.json", {
      body: JSON.stringify({ refusals, runs: await runs(page).catch(String) }, null, 2),
      contentType: "application/json",
    });
    throw error;
  }
}

/**
 * Click the offered switch in Workspace storage, confirm it, and follow the restart: the old app
 * exits, the installed one starts by itself, and its daemon switches the store until the marker
 * records `want`. Then the restarted app is quit the way a person does.
 */
async function switchAndRestart(button: string, want: (epoch: string) => boolean): Promise<void> {
  const { app, page } = open!;
  const oldPid = app.process().pid!;
  await openConfig(page);
  const section = page.getByRole("region", { name: "Workspace storage" });
  await section.getByRole("button", { name: button }).click();
  await test.info().attach(`confirm-${button}`, { body: await page.screenshot(), contentType: "image/png" });
  const exited = new Promise<void>((resolve) => app.process().once("exit", () => resolve()));
  // One 90 s budget from the first "Restart and switch" to the app's exit: every click and wait
  // below takes what is left of it, so retries never stretch it.
  const switchDeadline = Date.now() + 90_000;
  const left = () => Math.max(1, switchDeadline - Date.now());
  const info = test.info();
  let timedOut = false;
  await section
    .getByRole("button", { name: "Restart and switch" })
    .click({ timeout: left() })
    // A click the app's exit cut short, or one that never landed: the race below tells them apart
    // within what is left of the budget.
    .catch(() => undefined);
  // Right after a launch the workspace can still be busy (a connection being prepared, setup
  // finishing), and the app then refuses the switch and changes nothing (#2156). That refusal
  // names "Workspace is busy"; ask again a few times. Any other refusal is the failure.
  const refusal = section.getByText(/did not start \(/);
  for (let attempt = 1; ; attempt++) {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const outcome = await Promise.race([
      exited.then(() => "exited" as const),
      // The wait also ends when the window closes because the switch worked and the app is
      // exiting; that is not a timeout, so it falls back to the exit (or the budget below).
      refusal.waitFor({ state: "visible", timeout: left() }).then(
        () => "refused" as const,
        () => exited.then(() => "exited" as const),
      ),
      new Promise<"timeout">((resolve) => (timer = setTimeout(() => resolve("timeout"), left()))),
    ]);
    clearTimeout(timer);
    if (outcome === "exited") break;
    if (outcome === "timeout") {
      timedOut = true;
      break;
    }
    const said = await refusal.innerText({ timeout: Math.min(5_000, left()) }).catch(() => "");
    await info.attach(`refused-${button}-${attempt}`, { body: said, contentType: "text/plain" });
    if (!said.includes("Workspace is busy") || attempt >= 6 || left() < 10_000)
      throw new Error(`"${button}" was refused: ${said}`);
    await sleep(2_000);
    try {
      await section.getByRole("button", { name: button }).click({ timeout: left() });
      await section.getByRole("button", { name: "Restart and switch" }).click({ timeout: left() });
    } catch {
      // As above: the next race ends it, by exit or by the budget.
      continue;
    }
    // The new attempt replaces the old refusal while it runs; wait for that so the next
    // refusal seen is this attempt's. A refusal faster than this check is just seen again.
    await refusal.waitFor({ state: "hidden", timeout: Math.min(5_000, left()) }).catch(() => undefined);
  }
  if (timedOut) {
    // Keep what the app showed and which installed processes were left, so a restart that never
    // happens can be told apart: still working, stranded with a message, or stuck in the stop.
    // Best effort and bounded: the timeout below is the failure, whatever these reads do.
    const within = <T>(work: Promise<T>, fallback: T) =>
      Promise.race([work.catch(() => fallback), sleep(5_000).then(() => fallback)]);
    const shot = await within(page.screenshot(), Buffer.alloc(0));
    if (shot.length) await info.attach(`no-exit-${button}`, { body: shot, contentType: "image/png" });
    const left: { pid: number; helper: boolean }[] = [];
    for (const pid of await within(installedProcesses(), [] as number[]))
      left.push({ pid, helper: (await within(commandLine(pid), "")).includes("--type=") });
    const evidence = {
      left,
      storeEntries: await within(readdir(store()), [] as string[]),
      workspaceStorage: await within(
        page.getByRole("region", { name: "Workspace storage" }).innerText({ timeout: 5_000 }),
        "",
      ),
      epoch: await within(epoch(), ""),
    };
    await info.attach(`no-exit-${button}.json`, {
      body: JSON.stringify(evidence, null, 2),
      contentType: "application/json",
    });
    throw new Error(`The app did not exit within 90 s of "${button}"`);
  }
  open = undefined;
  let relaunched: number | undefined;
  const deadline = Date.now() + 60_000;
  while (!relaunched && Date.now() < deadline) {
    relaunched = (await mainProcesses(oldPid))[0];
    if (!relaunched) await sleep(250);
  }
  expect(relaunched, "a new Orrery main process after the restart").toBeDefined();
  await expect.poll(async () => want(await epoch().catch(() => "")), { timeout: 120_000 }).toBe(true);
  expect(await readdir(store())).not.toContain(".sqlite-switch");
  const [window] = await session.visibleWindows("^Orrery$");
  if (window) await session.key(window, "ctrl+q");
  await noneLeft(30_000).catch(async (error: unknown) => {
    for (const pid of await installedProcesses()) process.kill(pid, "SIGKILL");
    throw error;
  });
}

/** Open the installed app again, attached, and check what Config's Workspace storage says. */
async function reopen(backend: "Files" | "SQLite"): Promise<Page> {
  open = await launchInstalled(session, profile, "x11", ENABLED);
  const { page } = open;
  await connected(page);
  await openConfig(page);
  const section = page.getByRole("region", { name: "Workspace storage" });
  await expect(section.getByText(`Run history and plans are kept in: ${backend}`)).toBeVisible({ timeout: 30_000 });
  return page;
}

test.beforeAll(async () => {
  session = await NativeSession.start();
  profile = await mkdtemp(join(session.root, "profile-sqlite-"));
  chosen = await disposableWorkspace(session.root, session.env);
  // A login keyring for run-intent storage, as keyring-prompt.spec.ts sets up: without one,
  // Launch work has nowhere to keep the run's intent and refuses before the sample.
  await session.lockedKeyring();
  session.answerPrompts("unlock");
});

test.afterEach(async () => {
  const info = test.info();
  if (open && info.status !== info.expectedStatus) {
    const shot = await open.page.screenshot().catch(() => undefined);
    if (shot) await info.attach("orrery-window", { body: shot, contentType: "image/png" });
  }
  if (open) {
    await quit(session, open, "x11").catch(() => open?.app.close());
    open = undefined;
  }
  for (const pid of await installedProcesses()) {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  }
});

test.afterAll(async () => {
  await session?.stop();
});

let history: string[] = [];

test("a new workspace on files, with run history", async () => {
  test.setTimeout(240_000);
  await noneLeft();
  open = await launchInstalled(session, profile, "x11", ENABLED);
  await firstRunSetup(open.app, open.page, chosen);
  history = await runSample(open.page, 1);
  expect(await epoch()).not.toMatch(/-sqlite$/);
  await openConfig(open.page);
  const section = open.page.getByRole("region", { name: "Workspace storage" });
  await expect(section.getByText("Run history and plans are kept in: Files")).toBeVisible({ timeout: 30_000 });
  await expect(section.getByRole("button", { name: "Switch to SQLite" })).toBeVisible();
});

test("Switch to SQLite restarts the installed app, which switches the store and keeps its history", async () => {
  test.setTimeout(420_000);
  open = await launchInstalled(session, profile, "x11", ENABLED);
  await connected(open.page);
  await switchAndRestart("Switch to SQLite", (value) => value.endsWith("-sqlite"));
  expect(await exists(join(store(), "metadata.sqlite"))).toBe(true);

  const page = await reopen("SQLite");
  await expect(page.getByRole("button", { name: "Switch back to files" })).toBeVisible();
  expect(await succeededRuns(page, 1)).toEqual(history);
  // Work done on SQLite, for the switch back to bring along.
  history = await runSample(page, 2);
  await test.info().attach("on-sqlite", { body: await page.screenshot(), contentType: "image/png" });
});

test("Switch back to files restarts the installed app, which brings everything back to files", async () => {
  test.setTimeout(420_000);
  open = await launchInstalled(session, profile, "x11", ENABLED);
  await connected(open.page);
  await switchAndRestart("Switch back to files", (value) => value !== "" && !value.endsWith("-sqlite"));
  expect(await exists(join(store(), "metadata.sqlite"))).toBe(false);
  expect(await exists(join(store(), "runs"))).toBe(true);

  const page = await reopen("Files");
  await expect(page.getByRole("button", { name: "Switch to SQLite" })).toBeVisible();
  expect(await succeededRuns(page, 2)).toEqual(history);
  // And it keeps working on files.
  await runSample(page, 3);
  await test.info().attach("back-on-files", { body: await page.screenshot(), contentType: "image/png" });
});
