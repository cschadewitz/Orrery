/**
 * Files of a finished run, from a real daemon to the artifact panel (#2533): the built CLI's store
 * and its `files.*` reads (#2534), the app's fetcher (#2537) and `FilePreview` (#2538), with the
 * `remote-files` flag on in both processes and nothing stood in for between them. The bytes went into
 * the store as an agent's deliverables (`files-daemon.ts`).
 *
 * `remote-files.spec.ts` has what needs a daemon that is slow, wrong or cut off.
 *
 * Prerequisite: `pnpm run build`.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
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
import type { ArtifactView } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import { noisePng } from "../files/media.js";
import { encodeVideo } from "./encode-video.js";
import { startFilesDaemon, type FilesDaemon } from "./files-daemon.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const SECONDS = 40;
const ELSEWHERE = "elsewhere.invalid";
const HOSTILE = `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="400" onload="parent.ran = 'onload'">
  <script>parent.ran = "script"; fetch("http://${ELSEWHERE}/script");</script>
  <image href="http://${ELSEWHERE}/image.png" width="100" height="100"/>
  <style>@import url("http://${ELSEWHERE}/style.css");</style>
  <a href="http://${ELSEWHERE}/link"><rect width="640" height="400" fill="#0b6a63"/></a>
</svg>`;
const NOTES = "# Findings\n\nThe <b>second</b> run is faster.\n";
type OrreryWindow = Window & { orrery: OrreryBridge; ran?: string; policy?: string[] };

test.describe.configure({ mode: "serial" });

let userData: string;
let daemon: FilesDaemon;
let app: ElectronApplication;
let page: Page;
let token: string;
let credential: Awaited<ReturnType<FilesDaemon["credential"]>>;
let artifacts: Map<string, ArtifactView>;
const requests: string[] = [];

test.beforeAll(async () => {
  daemon = await startFilesDaemon([
    { name: "plot.png" },
    { name: "demo.webm" },
    { name: "diagram.svg", mediaType: "image/svg+xml" },
    { name: "notes.md", mediaType: "text/markdown" },
  ]);
  userData = await mkdtemp(join(tmpdir(), "orrery-files-daemon-"));
  const tokenFile = join(userData, "app.token");
  credential = await daemon.credential(tokenFile);
  token = (await readFile(tokenFile, "utf8")).trim();
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, {
    ORRERY_INCUBATING: "remote-files",
    ORRERY_DAEMON_URL: daemon.url,
    ORRERY_DAEMON_TOKEN_FILE: tokenFile,
  });
  app = await electron.launch({ args: [...osSandboxArgs, `--user-data-dir=${userData}`, appDir], env });
  page = await app.firstWindow();
  page.on("request", (request) => requests.push(request.url()));
  await page.waitForLoadState("domcontentloaded");
  await page.evaluate(() => {
    const seen = ((window as unknown as OrreryWindow).policy = [] as string[]);
    document.addEventListener("securitypolicyviolation", (event) =>
      seen.push(`${event.violatedDirective} ${event.blockedURI}`),
    );
  });
  ({ artifacts } = await daemon.make([
    { name: "plot.png", bytes: noisePng(300, 200) },
    { name: "demo.webm", bytes: await encodeVideo(page, SECONDS) },
    { name: "diagram.svg", bytes: Buffer.from(HOSTILE) },
    { name: "notes.md", bytes: Buffer.from(NOTES) },
  ]));
  await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name: "Runs" }).click();
  await page.locator(".orrery-runs__tree .orrery-tree-row").first().click();
});

test.afterAll(async () => {
  await app?.close();
  await daemon?.stop();
  if (userData) await rm(userData, { recursive: true, force: true });
});

/** The artifact's chip in the run's summary, clicked; answers the panel it opened in. */
async function openArtifact(name: string): Promise<Locator> {
  await page.getByRole("button", { name: `${name}@v1` }).click();
  const panel = page.locator(".orrery-artifact");
  await expect(panel).toHaveAccessibleName(`${name}@v1`);
  return panel;
}

/** The colour in the middle of the element, as the window shows it. */
async function colour(element: Locator): Promise<{ red: number; blue: number }> {
  const box = (await element.boundingBox())!;
  const at = { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2), width: 8, height: 8 };
  return app.evaluate(async ({ BrowserWindow }, at) => {
    const shot = await BrowserWindow.getAllWindows()[0]!.webContents.capturePage(at);
    const [blue, , red] = shot.toBitmap();
    return { red: red!, blue: blue! };
  }, at);
}

test("the panel shows a picture a run handed in", async () => {
  const panel = await openArtifact("plot.png");
  const picture = panel.getByRole("img", { name: "plot.png" });
  await expect(picture).toBeVisible();
  expect(
    await picture.evaluate((img: HTMLImageElement) => [img.complete, img.naturalWidth, img.naturalHeight]),
  ).toEqual([true, 300, 200]);
});

test("the panel plays a video a run handed in, and seeks in it", async () => {
  const panel = await openArtifact("demo.webm");
  const video = panel.locator("video");
  await expect.poll(() => video.evaluate((el: HTMLVideoElement) => el.readyState)).toBeGreaterThan(0);
  expect(await video.evaluate((el: HTMLVideoElement) => [el.duration, el.paused, el.error])).toEqual([
    SECONDS,
    true,
    null,
  ]);
  await expect.poll(async () => (await colour(video)).red).toBeGreaterThan(150);
  await video.evaluate(
    (el: HTMLVideoElement, to) =>
      new Promise<void>((done) => {
        el.addEventListener("seeked", () => done(), { once: true });
        el.currentTime = to;
      }),
    SECONDS - 5,
  );
  await expect.poll(async () => (await colour(video)).blue).toBeGreaterThan(150);
  await video.evaluate(async (el: HTMLVideoElement) => {
    el.muted = true;
    await el.play();
  });
  await expect.poll(() => video.evaluate((el: HTMLVideoElement) => el.currentTime)).toBeGreaterThan(SECONDS - 4.5);
});

test("the panel shows a hostile SVG as a picture and as text, and nothing in it runs", async () => {
  const panel = await openArtifact("diagram.svg");
  const picture = panel.getByRole("img", { name: "diagram.svg" });
  await expect(picture).toBeVisible();
  expect(await picture.evaluate((img: HTMLImageElement) => [img.complete, img.naturalWidth])).toEqual([true, 640]);
  await panel.getByRole("button", { name: "Text", exact: true }).click();
  await expect(panel.locator("pre.orrery-artifact__body")).toHaveText(HOSTILE);
  expect(await page.evaluate(() => (window as unknown as OrreryWindow).ran)).toBeUndefined();
  expect(requests.filter((url) => url.includes(ELSEWHERE))).toEqual([]);
});

test("the panel shows a text artifact as it always did", async () => {
  const panel = await openArtifact("notes.md");
  await expect(panel.locator("pre.orrery-artifact__body")).toHaveText(NOTES);
});

test("the page gets an address for a file and never a host, a path or a credential", async () => {
  const answers = await page.evaluate(
    async (ids) => {
      const { files } = (window as unknown as OrreryWindow).orrery;
      return Promise.all(ids.map((artifactId) => files!.open({ ref: { kind: "artifact", artifactId } })));
    },
    [...artifacts.values()].map(({ id }) => id),
  );
  expect(answers.map((answer) => answer.ok && answer.result.state)).toEqual(["ready", "ready", "ready", "ready"]);
  const { host } = new URL(daemon.url);
  const said = JSON.stringify(answers);
  for (const secret of [token, host, daemon.dir]) expect(said).not.toContain(secret);
  expect(await page.content()).not.toContain(token);

  const files = requests.filter((url) => !url.startsWith("file:") && !url.startsWith("data:"));
  expect(files.length).toBeGreaterThan(2);
  for (const url of files) expect(url).toMatch(/^orrery-file:\/\/file\/[\w-]{43}$/);
  expect(requests.some((url) => url.includes(host) || url.includes(token))).toBe(false);
  // The page's policy let the panel's elements load and had nothing to refuse.
  expect(await page.evaluate(() => (window as unknown as OrreryWindow).policy)).toEqual([]);
});

test("a picture leaves the window when the daemon stops accepting the app's credential", async () => {
  const panel = await openArtifact("plot.png");
  const picture = panel.getByRole("img", { name: "plot.png" });
  await expect(picture).toBeVisible();
  const address = await picture.getAttribute("src");
  await credential.revoke();
  // Chromium would go on showing it from its own memory, so the element itself has to go.
  await expect(page.locator(`img[src="${address}"]`)).toHaveCount(0);
  await expect(panel.locator(".orrery-file__says")).toContainText("could not be reached");
  await expect(panel.locator("img")).toHaveCount(0);
});
