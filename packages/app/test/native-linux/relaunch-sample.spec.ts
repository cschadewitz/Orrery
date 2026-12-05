/**
 * #1019 on the installed package: Launch work launches the harmless sample again once its
 * earlier launch has succeeded, from a fresh review, without restore or abandon.
 *
 * One serial story over one profile, workspace and unlocked login keyring:
 *
 * 1. First-run setup, then the sample through Launch work: one run, and it succeeds.
 * 2. Launch work again in the same window, Start explicit new work (no abandon prompt), the
 *    sample again: a second run, and it succeeds, with no "unavailable" refusal on the way.
 * 3. Quit and reopen, Launch work, the sample once more: a third run. Reopening leaves the
 *    earlier runs as they were, and nothing is admitted twice.
 */
import { test, expect, type Page } from "@playwright/test";
import { mkdtemp } from "node:fs/promises";
import { join } from "node:path";
import { NativeSession } from "./session.js";
import { launchInstalled, quit, type Launched } from "./app.js";
import {
  connected,
  disposableWorkspace,
  firstRunSetup,
  launchSample,
  openLaunchWork,
  runs,
  type Workspace,
} from "./flows.js";

const SAMPLE = "orca-beta-local-check"; // rename-keep: the first-run sample's id, kept so existing workspaces still match

test.describe.configure({ mode: "serial" });

let session: NativeSession;
let profile: string;
let chosen: Workspace;
let open: Launched | undefined;

/** Waits until the daemon lists exactly `count` sample runs, all succeeded, and returns their ids. */
async function succeededRuns(page: Page, count: number): Promise<string[]> {
  await expect
    .poll(async () => (await runs(page)).map((run) => `${run.workflowId}:${run.status}`), { timeout: 90_000 })
    .toEqual(Array.from({ length: count }, () => `${SAMPLE}:succeeded`));
  return (await runs(page)).map((run) => run.id).sort();
}

test.beforeAll(async () => {
  session = await NativeSession.start();
  profile = await mkdtemp(join(session.root, "profile-relaunch-"));
  chosen = await disposableWorkspace(session.root, session.env);
  // A login keyring for run-intent storage, unlocked at its prompt, as sqlite-switch.spec.ts does.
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
});

test.afterAll(async () => {
  await session?.stop();
});

let first: string[] = [];

test("the sample succeeds, and Launch work launches it again in the same window", async () => {
  open = await launchInstalled(session, profile);
  const { app, page } = open;
  await firstRunSetup(app, page, chosen);
  await openLaunchWork(page);
  await launchSample(page);
  const one = await succeededRuns(page, 1);
  await test.info().attach("first-launch", { body: await page.screenshot(), contentType: "image/png" });

  await openLaunchWork(page);
  // The window still shows the first launch; new work clears it here without abandoning it in main.
  await page
    .getByRole("region", { name: "Guided launch" })
    .getByRole("button", { name: "Start explicit new work" })
    .click();
  await launchSample(page);
  first = await succeededRuns(page, 2);
  expect(first).toEqual(expect.arrayContaining(one));
  await expect(page.getByText("The launch operation is unavailable")).toHaveCount(0);
  await test.info().attach("second-launch", { body: await page.screenshot(), contentType: "image/png" });
});

test("after a reopen, the sample launches once more and the earlier runs stay as they were", async () => {
  open = await launchInstalled(session, profile);
  const { page } = open;
  await connected(page);
  expect((await runs(page)).map((run) => run.id).sort()).toEqual(first);
  await openLaunchWork(page);
  await launchSample(page);
  const three = await succeededRuns(page, 3);
  expect(three).toEqual(expect.arrayContaining(first));
  await expect(page.getByText("The launch operation is unavailable")).toHaveCount(0);
  await test.info().attach("third-launch", { body: await page.screenshot(), contentType: "image/png" });
});
