/**
 * Files of a run kept on this computer, in the real window (#2546): the built app with the
 * `remote-files` flag on and a small daemon, which finishes a run and then goes away.
 *
 * What is stood in for is the daemon (`test/files/fake-daemon.ts`: the protocol's shapes over real
 * HTTP and its real push stream). It is reached by its URL. "Cut" means that nothing listens on
 * its port any more.
 *
 * Prerequisite: `pnpm run build`. `ORRERY_KEPT_FILES_SHOTS` names a folder for screenshots of the
 * line and the setting in both themes, at twice the size; without it none are written.
 */
import { createHash } from "node:crypto";
import { existsSync, readdirSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import type { RunsGetResult } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import { FakeDaemon } from "../files/fake-daemon.js";
import { noisePng } from "../files/media.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const shots = process.env.ORRERY_KEPT_FILES_SHOTS;
const RUN = "01J00000000000000000000RUN";
const NAME = "Weekly orders report";
type OrreryWindow = Window & { orrery: OrreryBridge };

test.describe.configure({ mode: "serial" });

let dir: string;
let daemon: FakeDaemon;
let app: ElectronApplication;
let page: Page;

const picture = noisePng(300, 200);
const pictureHash = createHash("sha256").update(picture).digest("hex");
const cached = () => {
  const folder = join(dir, "profile", "remote-files");
  return existsSync(folder) ? readdirSync(folder).filter((name) => /^[0-9a-f]{64}$/.test(name)) : [];
};
const state = () => page.evaluate(() => (window as unknown as OrreryWindow).orrery.connection.read().state);

function detail(): RunsGetResult {
  const at = "2026-01-05T14:00:00.000Z";
  return {
    run: { id: RUN, name: NAME, workflowId: "report", workflowVersion: "1", createdAt: at, ...daemon.runs.get(RUN) },
    workspace: { hostId: "local", cwd: "/work" },
    vars: {},
    steps: [],
    artifacts: daemon.artifacts.get(RUN) ?? [],
    lastSeq: 1,
    asOf: at,
  } as unknown as RunsGetResult;
}

async function both(name: string, target: () => ReturnType<Page["locator"]>): Promise<void> {
  if (!shots) return;
  for (const theme of ["light", "dark"] as const) {
    await page.evaluate(
      (theme) => (window as unknown as OrreryWindow).orrery.preferences.write({ theme }).then(() => undefined),
      theme,
    );
    await page.evaluate((theme) => document.documentElement.setAttribute("data-theme", theme), theme);
    await target().screenshot({ path: join(shots, `${name}-${theme}.png`), animations: "disabled" });
  }
}

test.beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-kept-files-"));
  daemon = await FakeDaemon.start();
  daemon.principal = "tester";
  daemon.methods = [...daemon.methods, "runs.list", "runs.get", "artifacts.list"];
  daemon.answers.set("runs.get", detail);
  daemon.runs.set(RUN, { name: NAME, status: "running", startedBy: { principalId: "tester" } });

  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, { HOME: dir, ORRERY_INCUBATING: "remote-files", ORRERY_DAEMON_URL: daemon.url });
  app = await electron.launch({
    args: [
      ...osSandboxArgs,
      ...(shots ? ["--force-device-scale-factor=2"] : []),
      `--user-data-dir=${join(dir, "profile")}`,
      appDir,
    ],
    env,
  });
  page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await expect.poll(state).toBe("live");
});

test.afterAll(async () => {
  await app?.close();
  await daemon?.stop();
  if (dir) await rm(dir, { recursive: true, force: true });
});

const shown = () => page.locator(".orrery-file img.orrery-file__picture:not([data-loading])");
const chip = () => page.getByRole("button", { name: "orders-by-week.png@v1" });
/** While the daemon answers: the run's own record is read then, and it is not kept here. */
async function selectRun(): Promise<void> {
  await page.getByRole("treeitem", { name: NAME }).click();
  await expect(chip()).toBeVisible();
}
const line = () => page.locator(".orrery-file__checked");

test("a run that finished has its picture here, and it opens with the daemon gone", async () => {
  daemon.addTo(RUN, "orders-by-week.png", "image/png", picture, "2026-01-05T14:02:00.000Z");
  daemon.runs.set(RUN, { name: NAME, status: "succeeded", startedBy: { principalId: "tester" } });
  expect(cached()).toEqual([]);
  daemon.push("run.changed", {
    runId: RUN,
    seq: 1,
    at: "2026-01-05T14:02:31.000Z",
    status: "succeeded",
    event: "run.completed",
  });
  await expect.poll(cached).toEqual([pictureHash]);
  // Nobody asked for it: no page has shown it.
  expect(await page.locator(".orrery-file").count()).toBe(0);

  await page.locator(".orrery-sidebar button.orrery-nav", { hasText: "Runs" }).click();
  await selectRun();

  const { stats, asked } = daemon;
  const reads = asked.length;
  await daemon.leave();
  await expect.poll(state, { timeout: 30_000 }).not.toBe("live");
  await chip().click();
  await expect(shown()).toBeVisible();
  expect(await shown().evaluate((img: HTMLImageElement) => [img.naturalWidth, img.naturalHeight])).toEqual([300, 200]);
  await expect(line()).toContainText("Kept on this computer · last checked");
  expect(daemon.stats).toBe(stats);
  expect(daemon.asked).toHaveLength(reads);
  await both("offline-line", () => page.locator(".orrery-artifact"));
  await both("offline-window", () => page.locator("body"));
});

test("it is asked about once the daemon is back, and stays", async () => {
  const src = await shown().getAttribute("src");
  await daemon.comeBack();
  await expect(line()).toHaveCount(0, { timeout: 30_000 });
  expect(await shown().getAttribute("src")).toBe(src);
  expect(cached()).toEqual([pictureHash]);
  await both("checked-window", () => page.locator("body"));
});

test("it closes and is deleted when the daemon refuses it then", async () => {
  await page.getByRole("button", { name: /^Close panel/ }).click();
  await expect(shown()).toHaveCount(0);
  // The list was read afresh when the connection came back, with nothing selected.
  await selectRun();
  await daemon.leave();
  await expect.poll(state, { timeout: 30_000 }).not.toBe("live");
  await chip().click();
  await expect(shown()).toBeVisible();
  await expect(line()).toBeVisible();

  daemon.files.delete("orders-by-week.png");
  await daemon.comeBack();
  await expect(page.getByText("The file could not be reached.")).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(".orrery-file img")).toHaveCount(0);
  await expect.poll(cached).toEqual([]);
  await both("refused-window", () => page.locator("body"));
  await page.getByRole("button", { name: /^Close panel/ }).click();
});

test("the space for files is a setting: None deletes what is here", async () => {
  await expect.poll(state, { timeout: 30_000 }).toBe("live");
  const other = noisePng(200, 200);
  daemon.addTo(RUN, "margin.png", "image/png", other, "2026-01-05T15:00:00.000Z");
  daemon.push("run.changed", {
    runId: RUN,
    seq: 2,
    at: "2026-01-05T15:00:00.000Z",
    status: "succeeded",
    event: "run.completed",
  });
  await expect.poll(cached).toHaveLength(1);

  await page.locator(".orrery-sidebar button.orrery-nav", { hasText: "Settings" }).click();
  const setting = page.locator(".orrery-field", { hasText: "Space for files from other machines" });
  await setting.scrollIntoViewIfNeeded();
  await expect(setting).toContainText("1 GiB");
  await expect(setting).toContainText(/1\d\d(\.\d+)? KiB in use/);
  await both("setting", () => setting);
  await both("setting-window", () => page.locator("body"));

  await setting.getByRole("button", { name: "Space for files from other machines" }).click();
  await both("setting-menu", () => page.locator("body"));
  await page.getByRole("menuitem", { name: "None" }).click();
  await expect(setting).toContainText("0 B in use");
  expect(cached()).toEqual([]);
});
