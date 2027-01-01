/**
 * What only a browser can answer about the Files section (#2544): that a picture is fetched while its
 * tile is on screen and let go when it is not, that rows do not move when pictures arrive above them,
 * that the next page is read as the end comes near and none while the section is out of sight, where
 * the arrows go in the grid, and what axe finds.
 */
import { AxeBuilder } from "@axe-core/playwright";
import { test, expect, type Page } from "@playwright/test";
import type { FileEntry } from "@orrery/protocol";
import type { FilesPage, FilesScene } from "./run-files-page.js";

const entry = (path: string, mediaType: string, more: Partial<FileEntry> = {}): FileEntry => ({
  ref: { kind: "workspace", runId: "run-art", path },
  name: path.split("/").at(-1)!,
  ...(path.includes("/") ? { dir: path.slice(0, path.lastIndexOf("/")) } : {}),
  mediaType,
  size: 4096,
  source: "written",
  at: "2026-12-24T14:02:31.000Z",
  ...more,
});
const picture = (n: number): FileEntry => entry(`charts/plot-${n}.svg`, "image/svg+xml");
const text = (n: number): FileEntry => entry(`src/module-${String(n).padStart(4, "0")}.ts`, "text/plain");
const some = <T>(count: number, make: (n: number) => T): T[] => Array.from({ length: count }, (_, n) => make(n));

async function open(page: Page, scene: Partial<FilesScene>): Promise<() => Promise<ReturnType<FilesPage["asked"]>>> {
  await page.setViewportSize({ width: 420, height: 720 });
  await page.route("**/run-files/**", (route) => {
    const n = Number(/plot-(\d+)/.exec(route.request().url())?.[1] ?? 0);
    const body = `<svg xmlns="http://www.w3.org/2000/svg" width="${320 + 40 * (n % 5)}" height="${200 + 90 * (n % 3)}"><rect width="100%" height="100%" fill="hsl(${(n * 47) % 360} 45% 55%)"/><path d="M20 160l80-60 70 30 120-110" stroke="white" stroke-width="8" fill="none"/></svg>`;
    return route.fulfill({ body, contentType: "image/svg+xml" });
  });
  await page.addInitScript(() => {
    const nothing = { read: () => ({}), subscribe: () => () => {} };
    Object.defineProperty(window, "orrery", {
      configurable: true,
      value: { platform: "linux", preferences: nothing, notifications: nothing, connection: nothing },
    });
  });
  await page.goto("/#type");
  // The pane as the Runs surface bounds it: a grid track, never as high as what is in it.
  const track = "display: grid; grid-template: minmax(0, 1fr) / minmax(0, 1fr);";
  await page.addStyleTag({
    content: `#files-page { ${track} height: 100vh; } #files-page > .orrery-surface { ${track} min-height: 0; }`,
  });
  const whole: FilesScene = { files: [], page: 100, theme: "light", ...scene };
  await page.evaluate(async (scene) => {
    const module = "/test/run-files-page.tsx";
    const { mount } = (await import(/* @vite-ignore */ module)) as typeof import("./run-files-page.js");
    (window as { filesPage?: FilesPage }).filesPage = mount(scene);
  }, whole);
  return () => page.evaluate(() => (window as { filesPage?: FilesPage }).filesPage!.asked());
}

const scroller = (page: Page) => page.locator(".orrery-files .orrery-list__scroller");
const filesPage = (page: Page, act: "hold" | "letGo") =>
  page.evaluate((act) => (window as { filesPage?: FilesPage }).filesPage![act](), act);
/**
 * Ten frames were drawn, each with a task after it. What is on screen is told with a frame and what the
 * page asks for follows in a task, so by then it has asked for whatever it was going to ask for.
 */
const drawn = (page: Page) =>
  page.evaluate(async () => {
    for (let frame = 0; frame < 10; frame += 1)
      await new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve)));
  });
/** The rows that are whole in the scroller, and where each one is. */
const inView = (page: Page) =>
  scroller(page).evaluate((el) => {
    const { top, bottom } = el.getBoundingClientRect();
    return [...el.querySelectorAll(".orrery-files__row")].flatMap((row) => {
      const its = row.getBoundingClientRect();
      return its.top >= top && its.bottom <= bottom ? [[row.getAttribute("title"), Math.round(its.top)]] : [];
    });
  });

test("a picture is fetched while its tile is on screen, and let go when it is not", async ({ page }) => {
  const asked = await open(page, { files: some(60, picture), page: 200 });
  await expect(page.getByRole("option")).toHaveCount(60);
  await expect(page.locator(".orrery-files__frame img").first()).toBeVisible();
  await drawn(page);
  const atTop = (await asked()).out;
  expect(atTop.length).toBeGreaterThan(5);
  expect(atTop.length).toBeLessThan(24);
  expect(atTop.join()).toContain("plot-0.svg");
  await scroller(page).evaluate((el) => (el.scrollTop = el.scrollHeight));
  await expect.poll(async () => (await asked()).out.join()).toContain("plot-59.svg");
  await expect.poll(async () => (await asked()).out.join()).not.toContain("plot-0.svg");
  expect((await asked()).out.length).toBeLessThan(24);
});

test("the next page is read as the end comes near, and rows stay where they are when it brings pictures", async ({
  page,
}) => {
  const files = some(6, (n) => [...some(50, (i) => text(100 * n + i)), ...some(8, (i) => picture(8 * n + i))]).flat();
  const asked = await open(page, { files, page: 58 });
  await expect(page.getByText("First 58 files")).toBeVisible();
  await drawn(page);
  expect((await asked()).listings).toBe(1);

  await filesPage(page, "hold");
  await scroller(page).evaluate((el) => (el.scrollTop = el.scrollHeight - 1.5 * el.clientHeight));
  await expect.poll(async () => (await asked()).listings).toBe(2);
  const at = await inView(page);
  await filesPage(page, "letGo");
  await expect(page.getByText("First 116 files")).toBeVisible();
  await expect(page.getByRole("listbox", { name: "Pictures" }).getByRole("option")).toHaveCount(16);
  expect(await inView(page)).toEqual(at);
  // One page for one approach of the end.
  await drawn(page);
  expect((await asked()).listings).toBe(2);
});

test("nothing is listed while the section is closed or out of sight", async ({ page }) => {
  const asked = await open(page, { files: some(400, text), page: 50, step: true });
  await drawn(page);
  expect((await asked()).listings).toBe(0);
  await page.getByRole("button", { name: "Files" }).click();
  await expect.poll(async () => (await asked()).listings).toBeGreaterThan(0);
  await drawn(page);
  await page.getByRole("button", { name: "Files" }).click();
  const closed = (await asked()).listings;
  await drawn(page);
  expect((await asked()).listings).toBe(closed);
});

test("the arrows go by line and sideways in the grid, and on to the rows with Tab", async ({ page }) => {
  await open(page, { files: [...some(7, picture), ...some(3, text)], page: 100 });
  const grid = page.getByRole("listbox", { name: "Pictures" });
  await grid.focus();
  const selected = () => page.locator('.orrery-files [aria-selected="true"]').getAttribute("title");
  await page.keyboard.press("ArrowDown");
  expect(await selected()).toBe("charts/plot-0.svg");
  await page.keyboard.press("ArrowRight");
  expect(await selected()).toBe("charts/plot-1.svg");
  await page.keyboard.press("ArrowDown");
  expect(await selected()).toBe("charts/plot-4.svg");
  // The last line has one tile.
  await page.keyboard.press("ArrowDown");
  expect(await selected()).toBe("charts/plot-6.svg");
  await page.keyboard.press("ArrowUp");
  expect(await selected()).toBe("charts/plot-3.svg");
  await page.keyboard.press("Tab");
  await expect(page.getByRole("listbox", { name: "Files" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  expect(await selected()).toBe("src/module-0000.ts");
});

for (const theme of ["light", "dark"] as const) {
  test(`${theme}: axe finds nothing in a list, an empty one, and what Save all said`, async ({ page }) => {
    const saved = {
      state: "savedAll",
      saved: "0".repeat(32),
      folder: "Charts",
      count: 9,
      failed: [{ name: "src/module-0001.ts", detail: "The file has changed since it was listed." }],
      missing: 1,
    } as const;
    const scenes: Partial<FilesScene>[] = [
      { files: [...some(7, picture), ...some(3, text)], saved, withheld: true },
      { files: [], incomplete: "No commit was recorded for where the run began." },
    ];
    for (const scene of scenes) {
      await open(page, { theme, ...scene });
      await expect(
        page.getByText(scene.files!.length === 0 ? "No files listed" : "10 files", { exact: true }),
      ).toBeVisible();
      if (scene.saved) {
        await page.getByRole("button", { name: "Save all…" }).click();
        await page.getByText("What failed").click();
      }
      const found = await new AxeBuilder({ page }).include("#files-page .orrery-files").analyze();
      expect(found.violations).toEqual([]);
    }
  });
}
