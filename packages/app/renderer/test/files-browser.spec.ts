/**
 * What only a browser can answer about a file preview (#2538): that an SVG's script does not run
 * and its links are not followed, that nothing moves when a picture arrives, that a picture larger
 * than its frame is reached with the keyboard, that nothing plays, and what axe finds.
 */
import { AxeBuilder } from "@axe-core/playwright";
import { test, expect, type Page } from "@playwright/test";
import type { Scene } from "./files-browser-page.js";

const ELSEWHERE = "elsewhere.invalid";
const HOSTILE = `<svg xmlns="http://www.w3.org/2000/svg" width="1440" height="900" onload="parent.ran = 'onload'">
  <script>parent.ran = "script"; fetch("http://${ELSEWHERE}/script");</script>
  <image href="http://${ELSEWHERE}/image.png" width="100" height="100"/>
  <style>@import url("http://${ELSEWHERE}/style.css");</style>
  <a href="http://${ELSEWHERE}/link"><rect width="1440" height="900" fill="#0b6a63"/></a>
</svg>`;

/** Half a second of silence: 8 kHz, 8 bit, mono. */
function silence(): Buffer {
  const samples = 4000;
  const header = Buffer.alloc(44);
  header.write("RIFF", 0);
  header.writeUInt32LE(36 + samples, 4);
  header.write("WAVEfmt ", 8);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(1, 22);
  header.writeUInt32LE(8000, 24);
  header.writeUInt32LE(8000, 28);
  header.writeUInt16LE(1, 32);
  header.writeUInt16LE(8, 34);
  header.write("data", 36);
  header.writeUInt32LE(samples, 40);
  return Buffer.concat([header, Buffer.alloc(samples, 128)]);
}

const FILES: Record<string, { mediaType: string; body: string | Buffer }> = {
  diagram: { mediaType: "image/svg+xml", body: HOSTILE },
  voice: { mediaType: "audio/wav", body: silence() },
};

/** The docked panel with one artifact open in it. `hold` keeps the picture's bytes back. */
async function open(page: Page, name: string, theme: Scene["theme"] = "light", compareWith?: number) {
  let letGo = (): void => {};
  let hold: Promise<void> | undefined;
  const requests: string[] = [];
  page.on("request", (request) => requests.push(request.url()));
  await page.route(`**://${ELSEWHERE}/**`, (route) => route.abort());
  await page.route("**/run-files/**", async (route) => {
    await hold;
    const file =
      FILES[
        new URL(route.request().url()).pathname
          .split("/")
          .pop()!
          .replace(/-v\d+$/, "")
      ]!;
    await route.fulfill({ body: file.body, contentType: file.mediaType });
  });
  // `main.tsx` mounts the app over whatever bridge it finds; `#type` is the page that needs least.
  await page.addInitScript(() => {
    const nothing = { read: () => ({}), subscribe: () => () => {} };
    Object.defineProperty(window, "orrery", {
      configurable: true,
      value: { platform: "linux", preferences: nothing, notifications: nothing, connection: nothing },
    });
  });
  await page.goto("/#type");
  await page.addStyleTag({ content: "#files-page { display: grid; height: 100vh; }" });
  const { mediaType } = FILES[name] ?? { mediaType: "application/pdf" };
  const artifact = (version: number) => ({
    id: `${name}-v${version}`,
    kind: "generic",
    name,
    version,
    mediaType,
    size: 4096,
    createdAt: "2026-12-24T14:02:31.000Z",
  });
  const answer = { state: "ready" as const, name: `${name}.file`, mediaType, size: 4096, contentHash: "0".repeat(64) };
  const scene: Scene = {
    artifacts: [artifact(1), artifact(2)],
    texts: name === "diagram" ? { "diagram-v1": HOSTILE, "diagram-v2": HOSTILE } : {},
    answers: name === "lost" ? {} : { [`${name}-v1`]: answer, [`${name}-v2`]: answer },
    target: { runId: "run-art", name, version: 2, ...(compareWith === undefined ? {} : { compareWith }) },
    theme,
  };
  const mount = () =>
    page.evaluate(async (scene) => {
      const module = "/test/files-browser-page.tsx";
      const { mount } = (await import(/* @vite-ignore */ module)) as typeof import("./files-browser-page.js");
      mount(scene);
    }, scene);
  return {
    requests,
    mount,
    holdBytes: () => void (hold = new Promise((resolve) => (letGo = resolve))),
    letGo: () => letGo(),
  };
}

/** What the hostile SVG leaves on the page when its script runs. */
const ran = (page: Page) => page.evaluate(() => (window as { ran?: string }).ran);

const boxes = (page: Page) =>
  page.evaluate(() =>
    [".orrery-artifact__files", ".orrery-file", ".orrery-file__bar", ".orrery-file__frame"].map((selector) => {
      const { x, y, width, height } = document.querySelector(selector)!.getBoundingClientRect();
      return [selector, x, y, width, height];
    }),
  );

test("an SVG with a script and links runs nothing and fetches nothing", async ({ page }) => {
  const panel = await open(page, "diagram");
  const elsewhere = () => panel.requests.filter((url) => url.includes(ELSEWHERE));
  await panel.mount();
  const picture = page.getByRole("img", { name: "diagram.file" });
  await expect(picture).toBeVisible();
  expect(await picture.evaluate((img: HTMLImageElement) => [img.complete, img.naturalWidth])).toEqual([true, 1440]);
  expect(await ran(page)).toBeUndefined();
  expect(elsewhere()).toEqual([]);

  await page.getByRole("button", { name: "Text", exact: true }).click();
  await expect(page.locator("pre.orrery-artifact__body")).toHaveText(HOSTILE);
  expect(await ran(page)).toBeUndefined();
  expect(elsewhere()).toEqual([]);

  // The same file does both where it is a document and not a picture, so this test can fail.
  await page.evaluate(() => {
    const object = document.createElement("object");
    object.data = "/run-files/diagram-v2";
    document.body.append(object);
  });
  await expect.poll(() => ran(page)).toBeDefined();
  await expect.poll(() => elsewhere().length).toBeGreaterThan(0);
});

test("nothing moves when a picture arrives, nor when it is shown at its actual size", async ({ page }) => {
  const panel = await open(page, "diagram");
  panel.holdBytes();
  await panel.mount();
  await expect(page.getByText("Loading the file")).toBeVisible();
  const before = await boxes(page);
  panel.letGo();
  const picture = page.getByRole("img", { name: "diagram.file" });
  await expect(picture).toBeVisible();
  expect(await boxes(page)).toEqual(before);

  const frame = page.locator(".orrery-file__frame");
  const inside = await frame.evaluate((el) => [el.scrollWidth <= el.clientWidth, el.scrollHeight <= el.clientHeight]);
  expect(inside).toEqual([true, true]);

  await page.getByRole("button", { name: "Actual size" }).focus();
  await page.keyboard.press("Enter");
  expect(await picture.evaluate((img) => img.getBoundingClientRect().width)).toBe(1440);
  expect(await boxes(page)).toEqual(before);
  await page.keyboard.press("Tab");
  await expect(frame).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => frame.evaluate((el) => el.scrollTop > 0 && el.scrollLeft > 0)).toBe(true);
});

test("a recording is ready and does not play", async ({ page }) => {
  const panel = await open(page, "voice");
  await panel.mount();
  const audio = page.locator("audio");
  await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.duration)).toBeCloseTo(0.5);
  expect(await audio.evaluate((el: HTMLAudioElement) => [el.autoplay, el.paused, el.currentTime])).toEqual([
    false,
    true,
    0,
  ]);
});

test("focus stays in the preview when Try again goes", async ({ page }) => {
  const panel = await open(page, "lost");
  await panel.mount();
  await page.getByRole("button", { name: "Try again" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("group", { name: "lost", exact: true })).toBeFocused();
});

for (const theme of ["light", "dark"] as const) {
  test(`${theme}: axe finds nothing in a picture, a comparison, a recording, a card or a failure`, async ({ page }) => {
    for (const [name, compareWith] of [["diagram"], ["diagram", 1], ["voice"], ["report"], ["lost"]] as const) {
      const panel = await open(page, name, theme, compareWith);
      await panel.mount();
      await expect(page.locator(".orrery-file").first()).toBeVisible();
      if (name === "diagram") await page.getByRole("button", { name: "Actual size" }).click();
      // What this feature draws, not the panel's older header above it.
      const added = new AxeBuilder({ page }).include(".orrery-artifact__files");
      if (name === "diagram") added.include(".orrery-artifact__as");
      const { violations } = await added.analyze();
      expect(violations, `${theme}/${name}`).toEqual([]);
      await page.unrouteAll();
      await page.goto("about:blank");
    }
  });
}
