/**
 * Files opened from their names (#2541), in the real window over a real daemon: the built CLI, a
 * scripted agent that names files, returns pictures and then waits for a permission, and the built
 * app with the `remote-files` flag on in both. Nothing between them is stood in for.
 *
 * Prerequisite: `pnpm run build`. `ORRERY_OPEN_FILE_SHOTS` names a folder for screenshots in both
 * themes, at twice the size; without it none are written.
 */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  test,
  expect,
  _electron as electron,
  type ElectronApplication,
  type Locator,
  type Page,
} from "@playwright/test";
import { InputsListResultSchema } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import { noisePng } from "../files/media.js";
import { startFilesDaemon, type FilesDaemon } from "./files-daemon.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const shots = process.env.ORRERY_OPEN_FILE_SHOTS;
const CODE = Array.from({ length: 200 }, (_, n) =>
  n === 40 ? "export const attempts = 3; // the retry" : `const line${n + 1} = ${n + 1};`,
).join("\n");
const SAID = "The retry is in src/login.ts:41, not in login.ts or /etc/hosts.conf; src/gone.ts is gone.";
type OrreryWindow = Window & { orrery: OrreryBridge };

test.describe.configure({ mode: "serial" });

let userData: string;
let daemon: FilesDaemon;
let app: ElectronApplication;
let page: Page;
let runId: string;
/** What went wrong in the page with nobody to catch it. */
const errors: string[] = [];

test.beforeAll(async () => {
  const pictures = (dir: string) => [1, 2, 3, 4, 5].map((n) => join(dir, `shot-${n}.png`));
  daemon = await startFilesDaemon(
    [
      { name: "report.md", mediaType: "text/markdown", playbook: (dir) => ({ say: SAID, returns: pictures(dir) }) },
      { name: "plan.md", mediaType: "text/markdown", playbook: () => ({ askPermission: true }) },
    ],
    "ask",
  );
  await mkdir(join(daemon.dir, "src"));
  await writeFile(join(daemon.dir, "src", "login.ts"), CODE);
  for (const [n, path] of pictures(daemon.dir).entries()) await writeFile(path, noisePng(300 + n, 200));

  userData = await mkdtemp(join(tmpdir(), "orrery-open-file-"));
  const tokenFile = join(userData, "app.token");
  await daemon.credential(tokenFile);
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, {
    ORRERY_INCUBATING: "remote-files",
    ORRERY_DAEMON_URL: daemon.url,
    ORRERY_DAEMON_TOKEN_FILE: tokenFile,
  });
  app = await electron.launch({
    args: [
      ...osSandboxArgs,
      ...(shots ? ["--force-device-scale-factor=2"] : []),
      `--user-data-dir=${userData}`,
      appDir,
    ],
    env,
  });
  page = await app.firstWindow();
  page.on("pageerror", (error) => errors.push(error.message));
  await page.waitForLoadState("domcontentloaded");
  // Tall enough for an approval, the step's files, two tool rows and the output under them.
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]!.setContentSize(1500, 1060));
  // Answered when the run is over, which this one never is: it waits for a person.
  daemon
    .make([
      { name: "report.md", bytes: Buffer.from("# Report\n") },
      { name: "plan.md", bytes: Buffer.from("# Plan\n") },
    ])
    .catch(() => {});
  const waiting = async () => InputsListResultSchema.parse(await daemon.rpc("inputs.list")).inputs;
  await expect.poll(async () => (await waiting()).length, { timeout: 30_000 }).toBe(1);
  runId = (await waiting())[0]!.runId;
  await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name: "Runs" }).click();
  await expect(page.getByRole("treeitem", { name: /remote-files-smoke/ })).toBeVisible();
  await follow(`orrery://run/${runId}/step/make`);
  await expect(output()).toBeVisible();
});

/** A link opened outside the app while it runs, as Windows and Linux deliver one. */
const follow = (url: string) =>
  app.evaluate(({ app }, url) => void app.emit("second-instance", {}, ["orrery", url], ""), url);

test.afterAll(async () => {
  await app?.close();
  await daemon?.stop();
  if (userData) await rm(userData, { recursive: true, force: true });
});

test.afterEach(() => expect(errors).toEqual([]));

async function both(name: string, target: Locator | Page = page): Promise<void> {
  if (!shots) return;
  for (const theme of ["light", "dark"] as const) {
    await page.evaluate(
      (theme) => (window as unknown as OrreryWindow).orrery.preferences.write({ theme }).then(() => undefined),
      theme,
    );
    await page.evaluate((theme) => document.documentElement.setAttribute("data-theme", theme), theme);
    await target.screenshot({ path: join(shots, `${name}-${theme}.png`), animations: "disabled" });
  }
}

const output = () => page.getByRole("grid", { name: /output/i });
/** The output, or something in it. */
const focusInOutput = () =>
  output()
    .locator(":focus")
    .or(output().and(page.locator(":focus")));
const file = (name: string) => page.getByRole("region", { name: `File ${name}` });

test("a click on a path in output shows the file at its line, and closing it gives focus back", async () => {
  const link = output().getByRole("button", { name: "src/login.ts:41" });
  await link.click();
  const shown = file("login.ts");
  await expect(shown).toBeFocused();
  await expect(shown.getByText("export const attempts = 3; // the retry")).toBeInViewport();
  await both("file-at-line");

  await page.getByRole("button", { name: "Close file" }).click();
  await expect(shown).toHaveCount(0);
  await expect(focusInOutput()).toHaveCount(1);
});

test("a path outside the workspace, and a name that only looks like one, is text", async () => {
  const said = output().getByRole("row", { name: /The retry is in/ });
  await expect(said.locator(".orrery-path")).toHaveText(["src/login.ts:41", "src/gone.ts"]);
  await expect(said).toContainText(SAID);
});

test("a file that is not there is said in a sentence", async () => {
  await output().getByRole("button", { name: "src/gone.ts" }).click();
  await expect(file("gone.ts").getByRole("status")).toContainText("There is no such file in this run's workspace.");
  await page.getByRole("button", { name: "Close file" }).click();
});

test("the keyboard alone opens a file from its line and closes it again", async () => {
  await output().focus();
  await page.keyboard.press("Home");
  const selected = output().getByRole("row", { selected: true });
  for (let row = 0; row < 40 && !(await selected.textContent())?.includes("The retry is in"); row += 1)
    await page.keyboard.press("ArrowDown");
  const from = await selected.getAttribute("id");
  // The line names two files, so it asks which.
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menuitem", { name: "Open src/login.ts:41" })).toBeFocused();
  await both("menu");
  await page.keyboard.press("Enter");
  await expect(file("login.ts")).toBeFocused();

  const close = page.getByRole("button", { name: "Close file" });
  for (let back = 0; back < 5 && !(await close.evaluate((it) => it === document.activeElement)); back += 1)
    await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Enter");
  await expect(file("login.ts")).toHaveCount(0);
  await expect(focusInOutput()).toHaveCount(1);
  expect(await selected.getAttribute("id")).toBe(from);
  await page.keyboard.press("ArrowDown");
  expect(await selected.getAttribute("id")).not.toBe(from);
});

test("the pictures a tool returned are drawn small, at a height that was there before them", async () => {
  const strip = output().locator(".orrery-strip");
  await strip.scrollIntoViewIfNeeded();
  await expect(strip.locator("img")).toHaveCount(3);
  for (const picture of await strip.locator("img").all())
    await expect.poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(200);
  const [line, tall] = [
    (await strip.locator("xpath=ancestor::*[@role='row']").boundingBox())!,
    await strip.boundingBox(),
  ];
  expect(Math.round(tall!.height)).toBe(Math.round(line.height) * 4);
  await expect(strip.getByRole("button", { name: "2 more files" })).toBeVisible();
  await both("output");

  // On its last row, which the log draws under the strip.
  const picture = strip.getByRole("button", { name: /^Open / }).first();
  await picture.click({ position: { x: 8, y: (await picture.boundingBox())!.height - 4 } });
  await expect(page.locator(".orrery-filepanel img")).toBeVisible();
  await page.getByRole("button", { name: "Close file" }).click();
  await expect(focusInOutput()).toHaveCount(1);
});

test("a permission shows the pictures over its options", async () => {
  const card = page.getByRole("region", { name: /^permission, / });
  const pictures = card.getByRole("group", { name: "Pictures and recordings" });
  await pictures.scrollIntoViewIfNeeded();
  await expect(pictures.locator("img")).toHaveCount(3);
  const [strip, options] = [await pictures.boundingBox(), await card.locator(".orrery-card__options").boundingBox()];
  expect(strip!.y + strip!.height).toBeLessThanOrEqual(options!.y);
  await both("approval", card);

  await pictures
    .getByRole("button", { name: /^Open / })
    .first()
    .click();
  await expect(page.locator(".orrery-filepanel img")).toBeVisible();
  await page.getByRole("button", { name: "Close file" }).click();
});

test("a link from outside the app opens the file it names, and no other", async () => {
  await follow(`orrery://file/workspace/${runId}/src%2F..%2F..%2Fetc%2Fhosts`);
  await expect(page.getByText("This app does not know how to open")).toBeVisible();
  await expect(page.locator(".orrery-filepanel")).toHaveCount(0);

  await follow(`orrery://file/workspace/${runId}/src%2Flogin.ts?line=41`);
  await expect(file("login.ts").getByText("export const attempts = 3; // the retry")).toBeInViewport();
  await expect(page.getByText("This app does not know how to open")).toHaveCount(0);
});
