/**
 * Layout acceptance for the 0.8.1 desktop fixes: the built app, pointed at a daemon filled by
 * the demo seed (#1115), driven to each state the visual sweep reported, measured, and
 * screenshotted.
 *
 * - #1193: Runs titles keep at least twenty characters and Tree/Board/Search stay in the
 *   window at 800×600 and at 150% zoom.
 * - #1112: the overlap and clipping sites (Plan header, Risks pins, Decisions columns, the
 *   collapsed sidebar, the status bar, the Settings view switcher after Launch work, the
 *   Launch work workflow menu, override keys).
 * - #1194: permission cards name their run and their age counts up.
 * - #1200: Launch work facts sit on their own lines, and an agent whose command is missing
 *   says so instead of "unknown".
 *
 * Every test attaches its screenshots to the report; with `LAYOUT_OUT` set they are also
 * written there as PNGs. Screenshots come from `webContents.capturePage()`, because
 * `page.screenshot` crops a zoomed window to the unzoomed size.
 *
 * Linux only: it needs Xvfb, dbus-daemon and gnome-keyring-daemon (`desktop.ts`). Run with
 * `pnpm run app:layout` after `pnpm run build`; as root, also set `ORRERY_SMOKE_NO_SANDBOX=1`.
 */
import { _electron as electron, expect, test, type ElectronApplication, type Page } from "@playwright/test";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { Desktop, LARGE } from "./desktop.js";
import { startSeededDaemon, type SeededDaemon } from "./seeded-daemon.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
const keyringStore = fileURLToPath(new URL("./keyring-store.cjs", import.meta.url));
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const OUT = process.env.LAYOUT_OUT;

test.describe.configure({ mode: "serial" });

let desktop: Desktop;
let daemon: SeededDaemon;
let app: ElectronApplication;
let page: Page;
let profile: string;

test.beforeAll(async () => {
  test.setTimeout(600_000);
  desktop = await Desktop.start();
  daemon = await startSeededDaemon();
  profile = await mkdtemp(join(desktop.root, "profile-"));
  // No permission notifications from the seeded asks; the other tiers are off by default.
  await writeFile(join(profile, "preferences.json"), JSON.stringify({ alerts: { permission: false } }));
  app = await electron.launch({
    // `-r` runs before Playwright's own loader appends `--password-store=basic`; the switch it
    // sets is read later, so the libsecret store wins and Launch work can keep an intent.
    args: ["-r", keyringStore, ...osSandboxArgs, `--user-data-dir=${profile}`, appDir],
    env: { ...desktop.env, ORRERY_DAEMON_URL: daemon.url, ORRERY_DAEMON_TOKEN_FILE: daemon.tokenFile },
  });
  page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await expect
    .poll(() => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some((win) => win.isVisible())))
    .toBe(true);
  // A permission ask takes a focused window to its card whatever the alert preferences say
  // (alerts.ts: it is not a notification), and under Xvfb with no window manager the window is
  // always focused. The seeded asking-builders keep asking, so the window would leave the
  // surface a test is measuring. The window says it is not focused instead; nothing else here
  // reads focus.
  await app.evaluate(({ BrowserWindow }) => {
    for (const win of BrowserWindow.getAllWindows()) win.isFocused = () => false;
  });
  if (OUT) await mkdir(OUT, { recursive: true });
});

test.afterAll(async () => {
  await app?.close().catch(() => undefined);
  await daemon?.stop();
  await desktop?.stop();
});

/** Sets the window's content size and zoom, then waits until the renderer has laid out at them. */
async function frame(width: number, height: number, zoom = 1) {
  await app.evaluate(
    ({ BrowserWindow }, s) => {
      const win = BrowserWindow.getAllWindows()[0]!;
      win.setContentSize(s.width, s.height);
      win.webContents.setZoomFactor(s.zoom);
    },
    { width, height, zoom },
  );
  // Within a device pixel: at 125% a 1000 px window is 800 CSS px, which reads back as 1001.
  await expect
    .poll(async () => {
      const [w, h] = await page.evaluate(() => [innerWidth * devicePixelRatio, innerHeight * devicePixelRatio]);
      return Math.abs(w - width) <= 1 && Math.abs(h - height) <= 1;
    })
    .toBe(true);
  await settled();
}

/** Two animation frames: whatever the last change caused has been painted. */
const settled = () =>
  page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));

/**
 * Clicks a button by its exact name. Plan re-renders its mode switcher whenever a live update
 * lands, and the seeded runs are still moving, so a click that found a detached button is
 * tried again rather than waited out.
 */
async function press(name: string) {
  await expect(async () => {
    await page.getByRole("button", { name, exact: true }).first().click({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
  await settled();
}

async function surface(name: string) {
  await page.getByRole("navigation", { name: "Surfaces" }).getByRole("button", { name }).click();
  await settled();
}

/** Captures the window as it is painted and attaches it; written to `LAYOUT_OUT` too when set. */
async function shot(name: string) {
  await settled();
  const png = Buffer.from(
    await app.evaluate(async ({ BrowserWindow }) =>
      (await BrowserWindow.getAllWindows()[0]!.webContents.capturePage()).toPNG().toString("base64"),
    ),
    "base64",
  );
  await test.info().attach(name, { body: png, contentType: "image/png" });
  if (OUT) await writeFile(join(OUT, `${name}.png`), png);
}

interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}
const overlaps = (a: Box, b: Box) =>
  a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
const inside = (inner: Box, outer: Box) =>
  inner.left >= outer.left - 0.5 &&
  inner.right <= outer.right + 0.5 &&
  inner.top >= outer.top - 0.5 &&
  inner.bottom <= outer.bottom + 0.5;

test("#1193 Runs keeps twenty characters of title and its toolbar at 800×600 and 150%", async () => {
  await surface("Runs");
  await expect(page.locator(".orrery-runs__tree .orrery-tree-row").first()).toBeVisible({ timeout: 30_000 });
  for (const [width, height, zoom, name] of [
    [800, 600, 1, "1193-runs-800x600"],
    [...LARGE, 1.5, `1193-runs-${LARGE[0]}x${LARGE[1]}-150`],
    // Just wider than the old fold point (44em): the step detail at its floor left the tree
    // too narrow for twenty characters, on every platform (found on Windows, #1284).
    [1000, 680, 1.5, "1193-runs-1000x680-150"],
    // Both at once: about 530 CSS pixels, where the step detail folds under the tree.
    [800, 600, 1.5, "1193-runs-800x600-150"],
  ] as const) {
    await frame(width, height, zoom);
    await expect(page.locator(".orrery-runs__tree .orrery-runs__name").first()).toBeVisible({ timeout: 30_000 });
    const measured = await page.evaluate(() => {
      const names = [...document.querySelectorAll<HTMLElement>(".orrery-runs__tree .orrery-runs__name")];
      // Twenty characters of the title's own face and size.
      const probe = document.createElement("span");
      probe.className = names[0]!.className;
      probe.style.position = "absolute";
      probe.style.whiteSpace = "pre";
      probe.textContent = "x".repeat(20);
      document.body.append(probe);
      const twenty = probe.getBoundingClientRect().width;
      probe.remove();
      const views = [...document.querySelectorAll<HTMLElement>(".orrery-runs__views button")].map((button) => {
        const r = button.getBoundingClientRect();
        return { label: button.textContent ?? "", right: r.right, bottom: r.bottom };
      });
      return {
        twenty,
        // What can be read without scrolling sideways: the title as its scrolling pane clips it.
        narrowest: Math.min(
          ...names.slice(0, 10).map((n) => {
            const r = n.getBoundingClientRect();
            let pane = n.parentElement;
            while (pane && getComputedStyle(pane).overflowX === "visible") pane = pane.parentElement;
            const edge = pane ? pane.getBoundingClientRect().left + pane.clientWidth : innerWidth;
            return Math.min(r.right, edge) - r.left;
          }),
        ),
        views,
        width: document.documentElement.clientWidth,
        height: document.documentElement.clientHeight,
      };
    });
    await shot(name);
    expect(measured.narrowest, `${name}: narrowest title`).toBeGreaterThanOrEqual(measured.twenty);
    expect(measured.views.map((v) => v.label)).toEqual(["Tree", "Board", "Search"]);
    for (const view of measured.views) {
      expect(view.right, `${name}: ${view.label}`).toBeLessThanOrEqual(measured.width);
      expect(view.bottom, `${name}: ${view.label}`).toBeLessThanOrEqual(measured.height);
    }
  }
  await frame(...LARGE);
});

test("#1193 at 800×600 and 150% the step detail folds under the tree, and only once a run is selected", async () => {
  await surface("Runs");
  await frame(800, 600, 1.5);
  const tree = page.locator(".orrery-runs__tree");
  const detail = page.locator(".orrery-runs__detail");
  await expect(tree.locator(".orrery-runs__name").first()).toBeVisible({ timeout: 30_000 });
  await expect(detail).toBeHidden();
  // The seeded runs are still moving: a click that met a row being redrawn is tried again.
  await expect(async () => {
    await page.getByRole("treeitem").first().click({ timeout: 2_000 });
    await expect(detail).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
  const [treeBox, detailBox] = await Promise.all([tree.boundingBox(), detail.boundingBox()]);
  await shot("1193-runs-800x600-150-selected");
  // One column: the detail under the tree, as wide as it, not beside it.
  expect(detailBox!.y).toBeGreaterThanOrEqual(treeBox!.y + treeBox!.height - 0.5);
  expect(Math.abs(detailBox!.width - treeBox!.width)).toBeLessThanOrEqual(1);
  await page.keyboard.press("Escape");
  await frame(...LARGE);
});

/**
 * What of each element matching `selector` the window can show, cut by every ancestor that
 * clips and by the window: `{ height, visibleHeight }` per element, in document order.
 */
async function shownHeights(selector: string): Promise<{ height: number; visible: number }[]> {
  return page.evaluate((sel) => {
    return [...document.querySelectorAll<HTMLElement>(sel)].map((el) => {
      const r = el.getBoundingClientRect();
      let top = Math.max(r.top, 0);
      let bottom = Math.min(r.bottom, innerHeight);
      for (let p = el.parentElement; p; p = p.parentElement) {
        const style = getComputedStyle(p);
        if (style.overflowX === "visible" && style.overflowY === "visible") continue;
        const c = p.getBoundingClientRect();
        top = Math.max(top, c.top);
        bottom = Math.min(bottom, c.bottom);
      }
      return { height: r.height, visible: Math.max(0, bottom - top) };
    });
  }, selector);
}

/** Selects the first run in the tree, retrying a click that met a row being redrawn. */
async function selectFirstRun() {
  await expect(async () => {
    await page.getByRole("treeitem").first().click({ timeout: 2_000 });
    await expect(page.locator(".orrery-runs__detail")).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
  await expect(page.locator(".orrery-runs__timeline .orrery-timeline-entry").first()).toBeAttached({ timeout: 30_000 });
}

test("#1557 the Event timeline keeps rows at 175% and in an 800 px window at 150% and 200%", async () => {
  await frame(...LARGE);
  await surface("Runs");
  await expect(page.locator(".orrery-runs__tree .orrery-tree-row").first()).toBeVisible({ timeout: 30_000 });
  for (const [width, height, zoom, name] of [
    // Windows at 175% on a 1280×800 display: about 730×430 CSS pixels at the default size.
    [1280, 800, 1.75, "1557-runs-1280x800-175"],
    [800, 600, 1.5, "1557-runs-800x600-150"],
    // GNOME at 200% with the window about 800 px wide, as the native check found it.
    [800, 800, 2, "1557-runs-800x800-200"],
  ] as const) {
    await frame(width, height, zoom);
    await selectFirstRun();
    // Where the window is too short for every pane's floor, the surface scrolls as a whole; the
    // timeline is then where scrolling it brings it, and keeps its rows there.
    await page.locator(".orrery-runs__timeline-pane").evaluate((el) => el.scrollIntoView({ block: "nearest" }));
    await settled();
    await shot(name);
    const rows = (await shownHeights(".orrery-runs__timeline .orrery-timeline-entry")).filter(
      (row) => row.visible >= row.height - 1,
    );
    expect(rows.length, `${name}: whole timeline rows on screen`).toBeGreaterThanOrEqual(2);
    await page.locator(".orrery-runs__tree").evaluate((el) => el.scrollIntoView({ block: "nearest" }));
    await settled();
    const tree = (await shownHeights(".orrery-runs__tree .orrery-tree-row")).filter(
      (row) => row.visible >= row.height - 1,
    );
    expect(tree.length, `${name}: whole tree rows on screen`).toBeGreaterThanOrEqual(1);
    await page.keyboard.press("Escape");
  }
  await frame(...LARGE);
});

test("#1558 at 800 px and 200%: nothing under the status bar, its text cut with an ellipsis, and the duration column kept", async () => {
  await frame(...LARGE);
  await surface("Runs");
  await expect(page.locator(".orrery-runs__tree .orrery-tree-row").first()).toBeVisible({ timeout: 30_000 });
  for (const [width, height, zoom, name] of [
    [800, 600, 1.5, "1558-runs-800x600-150"],
    [800, 600, 2, "1558-runs-800x600-200"],
  ] as const) {
    await frame(width, height, zoom);
    // No run selected, the state the native check found clipped: a filter that matches nothing
    // drops the selection (use-run-selection.ts), and clearing it brings the runs back alone.
    const text = page.locator(".orrery-runs__text");
    await text.fill("no-run-is-called-this");
    await expect(page.locator(".orrery-runs__tree .orrery-tree-row")).toHaveCount(0, { timeout: 30_000 });
    await text.fill("");
    await expect(page.locator(".orrery-runs__tree .orrery-tree-row").first()).toBeVisible({ timeout: 30_000 });
    await expect(page.locator(".orrery-runs__timeline-state").first()).toBeAttached({ timeout: 30_000 });
    await shot(name);
    const measured = await page.evaluate(() => {
      const bar = document.querySelector<HTMLElement>(".orrery-statusbar")!;
      const barBox = bar.getBoundingClientRect();
      /* Every text-bearing element of the surface, as far as the window can show it. */
      const under: string[] = [];
      for (const el of document.querySelectorAll<HTMLElement>(".orrery-main *")) {
        if (!el.childNodes.length || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent?.trim()))
          continue;
        const r = el.getBoundingClientRect();
        let top = r.top;
        let bottom = r.bottom;
        for (let p = el.parentElement; p; p = p.parentElement) {
          const style = getComputedStyle(p);
          if (style.overflowX === "visible" && style.overflowY === "visible") continue;
          const c = p.getBoundingClientRect();
          top = Math.max(top, c.top);
          bottom = Math.min(bottom, c.bottom);
        }
        if (bottom - top > 1 && bottom > barBox.top + 0.5) under.push((el.textContent ?? "").trim().slice(0, 40));
      }
      const items = [...bar.children].map((child) => {
        const el = child as HTMLElement;
        const r = el.getBoundingClientRect();
        const style = getComputedStyle(el);
        return {
          text: (el.textContent ?? "").trim(),
          right: r.right,
          cut: el.scrollWidth > el.clientWidth + 1,
          ellipsis: style.textOverflow === "ellipsis",
          title: el.title,
        };
      });
      return { under, items, barRight: barBox.right };
    });
    expect(measured.under, `${name}: text drawn under the status bar`).toEqual([]);
    for (const item of measured.items) {
      expect(item.right, `${name}: "${item.text}" inside the bar`).toBeLessThanOrEqual(measured.barRight + 0.5);
      if (item.cut) {
        expect(item.ellipsis, `${name}: "${item.text}" cut with an ellipsis`).toBe(true);
        expect(item.title, `${name}: "${item.text}" whole in its tooltip`).toBe(item.text);
      }
    }
    // The duration column is still there, on screen, in the first run's row.
    const duration = await shownHeights(".orrery-runs__tree .orrery-tree-row .orrery-runs__dur");
    expect(duration.length, `${name}: a duration column`).toBeGreaterThan(0);
    expect(duration[0]!.visible, `${name}: the first duration on screen`).toBeGreaterThan(0);
    const column = await page
      .locator(".orrery-runs__tree .orrery-tree-row .orrery-runs__dur")
      .first()
      .evaluate((el) => {
        const r = el.getBoundingClientRect();
        const tree = el.closest<HTMLElement>(".orrery-runs__tree")!;
        let pane: HTMLElement | null = el.parentElement;
        while (pane && pane !== tree && getComputedStyle(pane).overflowX === "visible") pane = pane.parentElement;
        const edge = (pane ?? tree).getBoundingClientRect().left + (pane ?? tree).clientWidth;
        return { display: getComputedStyle(el).display, width: r.width, right: r.right, edge };
      });
    expect(column.display, `${name}: the duration is displayed`).not.toBe("none");
    expect(column.width, `${name}: the duration has room`).toBeGreaterThan(0);
    expect(column.right, `${name}: the duration inside the tree`).toBeLessThanOrEqual(column.edge + 0.5);
  }
  await frame(...LARGE);
});

test("#1559 the title bar keeps its content in its own room, and the window has a minimum size", async () => {
  const min = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]!.getMinimumSize());
  expect(min[0], "a minimum width").toBeGreaterThanOrEqual(480);
  expect(min[1], "a minimum height").toBeGreaterThanOrEqual(360);
  await surface("Settings");
  for (const [width, height, zoom, name] of [
    [800, 600, 1.75, "1559-titlebar-800x600-175"],
    [min[0]!, min[1]!, 1, `1559-titlebar-min-${min[0]}x${min[1]}`],
    [min[0]!, min[1]!, 1.5, `1559-titlebar-min-${min[0]}x${min[1]}-150`],
  ] as const) {
    await frame(width, height, zoom);
    await shot(name);
    const measured = await page.evaluate(() => {
      const bar = document.querySelector<HTMLElement>(".orrery-titlebar")!;
      const box = bar.getBoundingClientRect();
      const style = getComputedStyle(bar);
      // The content box: inside the padding, which on Windows is the caption buttons' room.
      const left = box.left + parseFloat(style.paddingLeft);
      const right = box.right - parseFloat(style.paddingRight);
      // Where the OS draws its buttons, when it says (Windows' overlay); otherwise the padding.
      const overlay = (
        navigator as Navigator & { windowControlsOverlay?: { visible: boolean; getTitlebarAreaRect(): DOMRect } }
      ).windowControlsOverlay;
      const area = overlay?.visible ? overlay.getTitlebarAreaRect() : undefined;
      return {
        children: [...bar.children]
          .filter((el) => el.getClientRects().length > 0)
          .map((el) => {
            const r = el.getBoundingClientRect();
            return { text: (el.textContent ?? "").trim(), left: r.left, right: r.right };
          }),
        left,
        right,
        areaRight: area ? area.x + area.width : undefined,
      };
    });
    for (const child of measured.children) {
      if (!child.text) continue;
      expect(child.left, `${name}: "${child.text}" after the bar's start`).toBeGreaterThanOrEqual(measured.left - 0.5);
      expect(child.right, `${name}: "${child.text}" before the bar's end`).toBeLessThanOrEqual(measured.right + 0.5);
      if (measured.areaRight !== undefined)
        expect(child.right, `${name}: "${child.text}" clear of the caption buttons`).toBeLessThanOrEqual(
          measured.areaRight + 0.5,
        );
    }
    // The palette button is still there and still named, with or without its word.
    await expect(page.getByRole("button", { name: /^Commands/ })).toBeVisible();
  }
  await frame(...LARGE);
});

test("#1112 Plan schedule header cells never overlap", async () => {
  await frame(...LARGE);
  await surface("Plan");
  const head = page.locator(".orrery-plan__head").first();
  await expect(head).toBeVisible({ timeout: 30_000 });
  const cells = await head.evaluate((el) =>
    [...el.children].map((c) => {
      const r = c.getBoundingClientRect();
      return {
        text: c.textContent ?? "",
        left: r.left,
        right: r.right,
        top: r.top,
        bottom: r.bottom,
        clipped: c.scrollWidth > c.clientWidth,
      };
    }),
  );
  await shot("1112-plan-schedule");
  for (let i = 1; i < cells.length; i++)
    expect(overlaps(cells[i - 1]!, cells[i]!), `${cells[i - 1]!.text} / ${cells[i]!.text}`).toBe(false);
  for (const name of ["Title", "Request"]) {
    const cell = cells.find((c) => c.text === name);
    expect(cell, name).toBeDefined();
    expect(cell!.clipped, `${name} fits`).toBe(false);
  }
});

test("#1112 Risks pins stay in their cell and off the score", async () => {
  await surface("Plan");
  await press("Risks");
  const pins = page.locator(".orrery-risk__pin");
  await expect(pins.first()).toBeVisible({ timeout: 30_000 });
  const measured = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".orrery-risk__pin")].map((pin) => {
      const cell = pin.closest("td")!;
      const score = cell.querySelector(".orrery-risk__score");
      const box = (el: Element) => {
        const r = el.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom };
      };
      return { pin: box(pin), cell: box(cell), score: score ? box(score) : null, title: pin.title };
    }),
  );
  await shot("1112-plan-risks");
  for (const { pin, cell, score, title } of measured) {
    expect(inside(pin, cell), `${title} inside its cell`).toBe(true);
    if (score) expect(overlaps(pin, score), `${title} off the score`).toBe(false);
    expect(title, "the pin names the whole risk on hover").toMatch(/\S+ \S/);
  }
});

test("#1112 Decisions has column headers and room for the question", async () => {
  await surface("Plan");
  await press("Decisions");
  const head = page.locator(".orrery-plan__decision-head").first();
  await expect(head).toBeVisible({ timeout: 30_000 });
  await expect(head.locator(":scope > span")).toHaveText([
    "Status",
    "Decision",
    "Question",
    "Due",
    "Outcome",
    "Supersedes",
  ]);
  const question = await page
    .locator(".orrery-plan__decision-head > span", { hasText: "Question" })
    .evaluate((el) => el.getBoundingClientRect().width / parseFloat(getComputedStyle(el).fontSize));
  await shot("1112-plan-decisions");
  // 24ch at the app's half-em `ch`: the "Ho…" column is gone.
  expect(question).toBeGreaterThanOrEqual(12);
});

test("#1112 at 800 the collapsed sidebar has no clipped label or sideways scroll, and the status bar sits below content", async () => {
  await frame(800, 600);
  await surface("Runs");
  const measured = await page.evaluate(() => {
    const sidebar = document.querySelector<HTMLElement>(".orrery-sidebar")!;
    const eyebrow = sidebar.querySelector<HTMLElement>(":scope > .orrery-eyebrow");
    const bar = document.querySelector<HTMLElement>(".orrery-statusbar")!.getBoundingClientRect();
    const body = document.querySelector<HTMLElement>(".orrery-body")!.getBoundingClientRect();
    const buttons = [...document.querySelectorAll<HTMLElement>(".orrery-statusbar button")].map((b) => {
      const r = b.getBoundingClientRect();
      return { top: r.top, bottom: r.bottom };
    });
    return {
      collapsed: document.querySelector(".orrery-body")?.getAttribute("data-sidebar"),
      eyebrowShown: eyebrow ? eyebrow.getClientRects().length > 0 : false,
      sideways: sidebar.scrollWidth > sidebar.clientWidth,
      bar: { top: bar.top, bottom: bar.bottom },
      bodyBottom: body.bottom,
      buttons,
    };
  });
  await shot("1112-sidebar-statusbar-800");
  expect(measured.collapsed).toBe("collapsed");
  expect(measured.eyebrowShown, "no clipped SURFACES eyebrow").toBe(false);
  expect(measured.sideways, "no sideways scroll in the rail").toBe(false);
  expect(measured.bodyBottom).toBeLessThanOrEqual(measured.bar.top + 0.5);
  for (const b of measured.buttons) {
    expect(b.top).toBeGreaterThanOrEqual(measured.bar.top - 0.5);
    expect(b.bottom).toBeLessThanOrEqual(measured.bar.bottom + 0.5);
  }
  await frame(...LARGE);
});

test("#1112 #1200 #1366 Launch work: facts on their own lines, a menu inside its pane, and a way back", async () => {
  await frame(...LARGE);
  // Launch work's entry is on Runs since #1366, not in Settings.
  await surface("Runs");
  await press("Launch work");
  const trigger = page.locator("button", { hasText: "Choose a workflow" }).first();
  await expect(trigger).toBeVisible({ timeout: 30_000 });
  await shot("1200-launch-work");

  // At 1280x800 the page is taller than the window: it scrolls in its own pane, with the
  // heading in view when it opens and its last row reachable by scrolling, not cut off.
  await frame(1280, 800);
  const route = page.getByLabel("Launch work workspace");
  const fit = await route.evaluate((el) => {
    const box = el.getBoundingClientRect();
    const heading = [...el.querySelectorAll("h1, h2, h3")].find((h) => h.textContent?.trim() === "Launch work");
    const before = el.scrollTop;
    el.scrollTop = el.scrollHeight;
    const scrolled = el.scrollTop;
    const last = el.lastElementChild!.getBoundingClientRect();
    el.scrollTop = before;
    return {
      top: box.top,
      bottom: box.bottom,
      window: window.innerHeight,
      overflow: getComputedStyle(el).overflowY,
      headingTop: heading?.getBoundingClientRect().top ?? -1,
      tall: el.scrollHeight > el.clientHeight,
      scrolled,
      lastBottom: last.bottom,
    };
  });
  await shot("1366-launch-work-800");
  expect(fit.top).toBeGreaterThanOrEqual(0);
  expect(fit.bottom).toBeLessThanOrEqual(fit.window + 0.5);
  expect(fit.overflow).toBe("auto");
  expect(fit.headingTop, "heading in view when it opens").toBeGreaterThanOrEqual(fit.top - 0.5);
  if (fit.tall) {
    expect(fit.scrolled, "the wheel has somewhere to go").toBeGreaterThan(0);
    expect(fit.lastBottom, "last row reachable").toBeLessThanOrEqual(fit.bottom + 0.5);
  }
  await frame(...LARGE);

  // The workflow menu opens inside the pane that scrolls it, and its long names are cut, not spilled.
  await trigger.scrollIntoViewIfNeeded();
  await trigger.click();
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  const placement = await menu.evaluate((el) => {
    let pane: HTMLElement | null = el.parentElement;
    while (pane && getComputedStyle(pane).overflowY === "visible") pane = pane.parentElement;
    const box = (r: DOMRect) => ({ left: r.left, right: r.right, top: r.top, bottom: r.bottom });
    return {
      menu: box(el.getBoundingClientRect()),
      pane: box((pane ?? document.documentElement).getBoundingClientRect()),
      spilled: [...el.querySelectorAll<HTMLElement>(".orrery-menu__label")].some(
        (label) => label.getBoundingClientRect().right > el.getBoundingClientRect().right + 0.5,
      ),
    };
  });
  await shot("1112-launch-work-workflow-menu");
  expect(inside(placement.menu, placement.pane), "menu inside its pane").toBe(true);
  expect(placement.spilled, "no label past the menu's edge").toBe(false);
  await page.getByRole("menuitem").first().click();

  // Each fact of the two cards is its own line: nothing runs into the next sentence.
  const facts = page.locator(".orrery-guided-launch__facts");
  await expect(facts.first()).toBeVisible({ timeout: 30_000 });
  await facts.first().scrollIntoViewIfNeeded();
  await shot("1200-launch-work-facts");
  await expect(page.locator(".orrery-guided-launch")).not.toContainText(/unavailable\.[A-Z]/);
  const lines = await facts.evaluateAll((cards) =>
    cards.map((card) => {
      const tops = [...card.querySelectorAll(":scope > *, :scope > * > *")]
        .filter((el) => el.textContent?.trim())
        .map((el) => Math.round(el.getBoundingClientRect().top));
      return new Set(tops).size;
    }),
  );
  for (const count of lines) expect(count).toBeGreaterThan(2);

  // Override keys break between words, not inside one.
  const paths = await page.locator(".orrery-field__path").evaluateAll((els) =>
    els.map((el) => ({
      text: el.textContent ?? "",
      lines: Math.round(el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight || "1")),
    })),
  );
  for (const path of paths) expect(path.lines, path.text).toBeLessThanOrEqual(1);

  // Closing Launch work returns to Runs, where it was opened (#1366); Settings' view switcher is
  // where it always is: Form, and Edit YAML under the form's Advanced (#1362).
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(page.getByLabel("Launch work workspace")).toHaveCount(0);
  await expect(page.getByRole("searchbox", { name: "Filter runs" })).toBeVisible();
  await surface("Settings");
  const form = page.getByRole("button", { name: "Form", exact: true }).first();
  await expect(form).toBeVisible();
  await form.click();
  await page.getByRole("button", { name: "Edit YAML", exact: true }).first().click();
  const editor = page.locator(".orrery-config__rawview textarea").first();
  await expect(editor).toBeVisible({ timeout: 30_000 });
  await shot("1112-config-raw-after-launch-work");
  // The file itself. The demo seed writes its config back as JSON when the daemon refuses
  // structured edits, so the YAML the desktop's own first run now writes (#1200) is asserted in
  // `../first-run.test.ts` instead of here.
  expect(await editor.inputValue()).toContain('"version": 1');
});

test("#1362 the settings form is short on the seeded workspace", async () => {
  await frame(1280, 900);
  await surface("Settings");
  await press("Form");
  const advanced = page.getByRole("region", { name: "Advanced" });
  await expect(advanced).toBeVisible({ timeout: 30_000 });
  // Every advanced group starts collapsed.
  for (const toggle of await advanced.locator(".orrery-config__disclosure").all())
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
  const height = await page
    .locator(".orrery-config__body")
    .first()
    .evaluate((el) => el.scrollHeight);
  test.info().annotations.push({ type: "config-form-height", description: `${height} px at 1280×900` });
  // 0.8.1 drew this seed's form 85,515 px tall at 1280×900, key by key (#1362). The short view
  // measured 20,831 px; the bound leaves room for copy, not for a group drawn open.
  expect(height).toBeLessThan(30_000);
  await shot("1362-config-short-view");
});

test("#1194 permission cards name their run and show how long they have waited", async () => {
  await frame(...LARGE);
  await surface("Attention");
  const cards = page.locator(".orrery-attn__card", { hasText: "permission" });
  await expect(cards.nth(1)).toBeVisible({ timeout: 30_000 });
  const subtitles = await cards.locator(".orrery-card__sub").allInnerTexts();
  // Same-shape asks from different runs no longer read the same.
  expect(new Set(subtitles).size).toBe(subtitles.length);
  // The asks have waited through the seed's settle, so every card reads a real, non-zero age
  // rather than the "waiting 0s" each poll used to reset it to. That the label keeps counting
  // between polls is `renderer/test/attention-waited-age.test.tsx`, with a fake clock.
  const ages = await cards.locator(".orrery-attn__age").evaluateAll((els) => els.map((el) => el.textContent ?? ""));
  for (const age of ages) expect(age).toMatch(/^waiting (?:[1-9]\d*s|\d+[mhd])/);
  await shot("1194-attention-permission-cards");
});

test("#1200 an agent whose command is missing says so", async () => {
  await surface("Agents");
  const missing = page.locator(".orrery-agent", { hasText: "Command not found on this host" });
  await expect(missing.first()).toBeVisible({ timeout: 30_000 });
  await missing.first().scrollIntoViewIfNeeded();
  await shot("1200-agents-command-missing");
});

test("Agents: Permissions takes Claimed work's place at the pane's width, a rule's help beside its control", async () => {
  await frame(...LARGE);
  await surface("Agents");
  await expect(page.getByRole("region", { name: "Claimed work" })).toBeVisible({ timeout: 30_000 });
  await shot("agents-permissions-closed");
  // By keyboard: focus goes into the panel, and the next Tab is one of its controls rather than
  // the next card above it.
  const invoker = page.getByRole("button", { name: /^Permissions for / }).first();
  await invoker.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("complementary", { name: /^Permissions for / });
  await expect(panel).toBeVisible({ timeout: 30_000 });
  await expect(panel).toBeFocused();
  await page.keyboard.press("Tab");
  expect(await panel.evaluate((el) => el !== document.activeElement && el.contains(document.activeElement))).toBe(true);
  await expect(page.getByRole("region", { name: "Claimed work" })).toHaveCount(0);
  // A grant in the draft (never saved; removed below), so the panel has a rule's fields to lay out.
  await panel.getByRole("button", { name: "Add a grant", exact: true }).click();
  const grant = panel.locator(".orrery-policy__grant").first();
  await expect(grant).toBeVisible({ timeout: 30_000 });
  await grant.scrollIntoViewIfNeeded();
  await settled();

  const measure = () =>
    page.evaluate(() => {
      const body = document.querySelector(".orrery-agents__body")!;
      const aside = document.querySelector<HTMLElement>(".orrery-policy")!;
      const field = [...aside.querySelectorAll(".orrery-policy__grant .orrery-field")].find((el) =>
        el.textContent?.startsWith("Path prefix"),
      )!;
      const box = (el: Element | null) => {
        const r = el!.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom };
      };
      const bodyStyle = getComputedStyle(body);
      const asideStyle = getComputedStyle(aside);
      return {
        // Whether the panel's @container policy (min-width: 56em) holds: its content box in
        // its own ems, as the query measures it.
        room:
          (aside.clientWidth - parseFloat(asideStyle.paddingLeft) - parseFloat(asideStyle.paddingRight)) /
            parseFloat(asideStyle.fontSize) >=
          56,
        // The column's content box, inside its scrollbar.
        inner: body.clientWidth - parseFloat(bodyStyle.paddingLeft) - parseFloat(bodyStyle.paddingRight),
        panel: aside.getBoundingClientRect().width,
        sideways: aside.scrollWidth > aside.clientWidth + 1,
        control: box(field.querySelector(".orrery-field__control > :first-child")),
        help: box(field.querySelector(".orrery-field__help")),
      };
    });

  // At a large window the panel is as wide as the cards column. Where that column has room for
  // the one-line field (56em), the help sits beside the control rather than wrapping under it.
  // The Windows runner's largest window (1000 px) leaves the column short of it, so there the
  // help is checked under its control, as at 800×600.
  const wide = await measure();
  test.info().annotations.push({
    type: "policy-panel-width",
    description: `${wide.panel} of ${wide.inner} px, one-line fields: ${wide.room}`,
  });
  expect(wide.panel).toBeGreaterThan(wide.inner - 2);
  expect(wide.sideways).toBe(false);
  if (process.platform !== "win32") expect(wide.room, "room for one-line fields at the large window").toBe(true);
  if (wide.room) {
    expect(wide.help.left, "help to the right of its control").toBeGreaterThanOrEqual(wide.control.right);
    expect(wide.help.top, "help on the control's line").toBeLessThan(wide.control.bottom);
  } else {
    expect(wide.help.top, "help under its control").toBeGreaterThanOrEqual(wide.control.bottom - 1);
  }
  await shot("agents-permissions-open");

  // At 800×600 there is no room for three columns: the help goes back under its control, and
  // nothing in the panel scrolls sideways.
  await frame(800, 600);
  const narrow = await measure();
  expect(narrow.panel).toBeGreaterThan(narrow.inner - 2);
  expect(narrow.sideways).toBe(false);
  expect(narrow.help.top, "help under its control").toBeGreaterThanOrEqual(narrow.control.bottom - 1);
  await shot("agents-permissions-open-800x600");

  await frame(...LARGE);
  await grant.getByRole("button", { name: /^Remove/ }).click();
  await expect(panel.locator(".orrery-policy__grant")).toHaveCount(0);
  await panel.getByRole("button", { name: "Close", exact: true }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("region", { name: "Claimed work" })).toBeVisible();
  // Close returns focus to the Permissions that opened the panel.
  await expect(invoker).toBeFocused();
});

test("#1112 Workflows: a wide graph opens fitted, every node in the canvas", async () => {
  await frame(...LARGE);
  await surface("Workflows");
  const row = page.locator("tr", { hasText: "wide-graph" }).first();
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.getByRole("button", { name: "Open", exact: true }).click();
  const canvas = page.locator(".orrery-wfcanvas__viewport, [role='listbox'][aria-label$='graph']").first();
  await expect(canvas).toBeVisible({ timeout: 30_000 });
  await settled();
  const measured = await canvas.evaluate((el) => {
    const view = el.getBoundingClientRect();
    const nodes = [...el.querySelectorAll<HTMLElement>("[role='option']")].map((node) => {
      const r = node.getBoundingClientRect();
      return { id: node.id, left: r.left, right: r.right, top: r.top, bottom: r.bottom };
    });
    return { view: { left: view.left, right: view.right, top: view.top, bottom: view.bottom }, nodes };
  });
  await shot("1112-workflows-wide-graph");
  expect(measured.nodes.length, "wide-graph's nodes").toBeGreaterThanOrEqual(10);
  await expectFittedOrCentred(measured);
  await page.keyboard.press("Escape");
});

/** Every node in the canvas, or, where the graph is wider than the canvas even at the smallest zoom, that zoom centred on the graph. */
async function expectFittedOrCentred(measured: { view: Box; nodes: (Box & { id: string })[] }): Promise<void> {
  if (measured.nodes.every((node) => inside(node, measured.view))) return;
  // Fitting stops at the smallest zoom. Where the canvas is narrower than the graph at that zoom
  // (1000×680, beside the inspector), it opens there, centred on the graph, not on its first nodes.
  const reset = page.getByRole("button", { name: /^Reset the zoom and the pan, now / });
  await expect(reset).toHaveAccessibleName(/now 25%$/);
  const box = {
    left: Math.min(...measured.nodes.map((n) => n.left)),
    right: Math.max(...measured.nodes.map((n) => n.right)),
    top: Math.min(...measured.nodes.map((n) => n.top)),
    bottom: Math.max(...measured.nodes.map((n) => n.bottom)),
  };
  const v = measured.view;
  // Only a graph that cannot fit gets this allowance: at 25%, the nodes alone (no margin) must
  // be wider or taller than the canvas. On an axis where they do fit, every node is in view.
  const wide = box.right - box.left > v.right - v.left;
  const tall = box.bottom - box.top > v.bottom - v.top;
  expect(wide || tall, `the graph at 25% (${JSON.stringify(box)}) cannot fit the canvas (${JSON.stringify(v)})`).toBe(
    true,
  );
  for (const node of measured.nodes) {
    if (!wide) expect(node.left >= v.left - 0.5 && node.right <= v.right + 0.5, `${node.id} across`).toBe(true);
    if (!tall) expect(node.top >= v.top - 0.5 && node.bottom <= v.bottom + 0.5, `${node.id} down`).toBe(true);
  }
  // Where it does not fit, it is centred on the graph, not on its first nodes.
  expect(Math.abs((box.left + box.right) / 2 - (v.left + v.right) / 2), "centred across").toBeLessThan(24);
  expect(Math.abs((box.top + box.bottom) / 2 - (v.top + v.bottom) / 2), "centred down").toBeLessThan(24);
}

/** What can be clicked in the status gutter of the list `name`, measured in the window. */
const gutterOf = (name: string) => {
  const gutter = page.getByRole("group", { name: `${name}, status gutter` });
  const measure = () =>
    gutter.evaluate((el) => {
      const box = el.getBoundingClientRect();
      const targets = [...el.querySelectorAll<HTMLElement>("button.orrery-minimap__tick")];
      const marks = [...el.querySelectorAll<HTMLElement>(".orrery-minimap__mark")];
      const boxes = targets.map((target) => target.getBoundingClientRect());
      const x = box.left + box.width / 2;
      return {
        marks: marks.length,
        crowds: targets.filter((target) => target.getAttribute("aria-haspopup") === "menu").length,
        overlapping: boxes.filter((a, at) => boxes.some((b, next) => next > at && b.top < a.bottom - 0.5)).length,
        small: boxes.filter((target) => target.height < Math.min(24, box.height) - 0.5).length,
        outside: boxes.filter((target) => target.top < box.top - 0.5 || target.bottom > box.bottom + 0.5).length,
        // Marks where a click reaches no target. One at an end of the gutter is clicked just inside it.
        missed: marks.filter((mark) => {
          const at = mark.getBoundingClientRect();
          const y = Math.min(Math.max((at.top + at.bottom) / 2, box.top + 1), box.bottom - 1);
          return !targets.includes(document.elementFromPoint(x, y) as HTMLElement);
        }).length,
      };
    });
  return { gutter, measure, targets: gutter.locator("button.orrery-minimap__tick") };
};

/** Every mark can be clicked, and the rows of the first and the last target, and of a crowded one, gone to. */
async function expectEachMarkReached(list: string, name: string): Promise<{ marks: number; crowds: number }> {
  const { gutter, measure, targets } = gutterOf(list);
  await gutter.evaluate((el) => el.scrollIntoView({ block: "nearest" }));
  await settled();
  // In one go: the seeded runs go on, and a mark may come between two measurements.
  await expect.poll(measure, { message: name }).toMatchObject({ overlapping: 0, small: 0, outside: 0, missed: 0 });
  const found = await measure();
  const crowd = gutter.locator("button.orrery-minimap__tick[aria-haspopup='menu']").first();
  const visited = found.marks === 0 ? [] : [targets.last(), targets.first(), ...(found.crowds > 0 ? [crowd] : [])];
  for (const [at, target] of visited.entries()) {
    await target.focus();
    await page.keyboard.press("Enter");
    if ((await target.getAttribute("aria-haspopup")) !== "menu") continue;
    const menu = gutter.getByRole("menu");
    await expect(menu).toBeVisible();
    await page.keyboard.press(at === 1 ? "Home" : "End");
    await settled();
    // The whole menu is in its list, and the chosen item is in sight.
    const placed = await menu.evaluate((el) => {
      const box = (of: Element) => {
        const { left, right, top, bottom } = of.getBoundingClientRect();
        return { left, right, top, bottom };
      };
      const item = document.activeElement!;
      const middle = item.getBoundingClientRect();
      return {
        menu: box(el),
        list: box(el.closest(".orrery-list")!),
        reached: item.contains(
          document.elementFromPoint(middle.left + middle.width / 2, middle.top + middle.height / 2),
        ),
      };
    });
    await shot(`2774-${name}-${at}`);
    expect(inside(placed.menu, placed.list), `${name}: ${JSON.stringify(placed)}`).toBe(true);
    expect(placed.reached, `${name}: the chosen item can be seen`).toBe(true);
    const label = (await page.locator(":focus").getAttribute("data-orrery-menu-label"))!;
    await page.keyboard.press("Enter");
    await expect(menu).toBeHidden();
    await expect(
      gutter
        .locator("..")
        .locator(".orrery-list__row", { hasText: label.replace(/, [^,]+$/, "") })
        .first(),
      `${name}: the row of "${label}"`,
    ).toBeInViewport();
  }
  return found;
}

test("#2840 the run tree is never painted with its status gutter unmeasured", async () => {
  await frame(560, 380, 1);
  await surface("Attention");
  const gutter = ".orrery-minimap[aria-label='Run tree, status gutter']";
  // Looks at every frame from before the list is there to ten frames after its marks are.
  const painted = page.evaluate(
    (selector) =>
      new Promise<{ frames: number; unmeasured: number }>((done) => {
        let frames = 0;
        let unmeasured = 0;
        const look = () => {
          const el = document.querySelector(selector);
          if (el?.querySelector(".orrery-minimap__mark")) {
            frames += 1;
            unmeasured += el.querySelector(".orrery-minimap__tick--unmeasured") ? 1 : 0;
          }
          if (frames < 10) requestAnimationFrame(look);
          else done({ frames, unmeasured });
        };
        requestAnimationFrame(look);
      }),
    gutter,
  );
  await surface("Runs");
  expect(await painted).toEqual({ frames: 10, unmeasured: 0 });
  await frame(...LARGE);
});

test("#2774 each mark in a status gutter can be reached: the run tree, the timeline and the Plan schedule, in small and zoomed windows", async () => {
  test.setTimeout(120_000);
  const crowds = { "Run tree": 0, "Event timeline": 0, Schedule: 0 };
  for (const [width, height, zoom] of [
    [560, 380, 1],
    [800, 600, 1],
    [800, 600, 1.5],
    [LARGE[0], LARGE[1], 1.25],
  ] as const) {
    const size = `${width}x${height}-${zoom * 100}`;
    await frame(width, height, zoom);
    await surface("Runs");
    const tree = page.getByRole("tree", { name: "Run tree" });
    await tree.focus();
    // Only the failed and waiting runs: every row has a mark, the closest they get.
    await page.keyboard.press("f");
    await expect.poll(async () => (await gutterOf("Run tree").measure()).marks).toBeGreaterThan(8);
    crowds["Run tree"] += (await expectEachMarkReached("Run tree", `run-tree-${size}`)).crowds;
    await selectFirstRun();
    crowds["Event timeline"] += (await expectEachMarkReached("Event timeline", `timeline-${size}`)).crowds;
    await page.keyboard.press("Escape");
    await tree.focus();
    await page.keyboard.press("f");
    await surface("Plan");
    await press("Schedule");
    crowds.Schedule += (await expectEachMarkReached("Schedule", `schedule-${size}`)).crowds;
  }
  // The seeded plan has too few marks to crowd; `status-gutter.test.tsx` crowds each of the three.
  expect(crowds["Run tree"]).toBeGreaterThan(0);
  await frame(...LARGE);
});

/*
 * #1112's scope: the whole app at common window sizes and at 100%, 125% and 150%. Every surface
 * is opened at each size and zoom; the page never scrolls sideways, and no two visible buttons
 * are drawn over each other. The surface-specific checks above cover the sites the sweeps found.
 */
test("#1112 #1559 every surface at a large window and 800×600 at 100%, 125% and 150%, and at the minimum size: no sideways page and no button on a button", async () => {
  test.setTimeout(300_000);
  const problems: string[] = [];
  const min = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]!.getMinimumSize());
  // The window's minimum size (#1559) at 100%: a display scale changes the DIPs a window has,
  // not the CSS pixels per DIP, so this is the smallest window any display scale can give.
  const frames = [
    ...[LARGE, [800, 600] as const].flatMap(([width, height]) =>
      [1, 1.25, 1.5].map((zoom) => [width, height, zoom] as const),
    ),
    [min[0]!, min[1]!, 1] as const,
  ];
  for (const [width, height, zoom] of frames) {
    {
      await frame(width, height, zoom);
      for (const name of ["Attention", "Runs", "Plan", "Workflows", "Agents", "Settings", "Machines"]) {
        await surface(name);
        const found = await page.evaluate(() => {
          /* What of an element the window can show: its box cut by every ancestor that clips,
             so a row scrolled out of its pane is not "under" the status bar. */
          const shown = (el: Element) => {
            const r = el.getBoundingClientRect();
            let box = { left: r.left, right: r.right, top: r.top, bottom: r.bottom };
            for (let p = el.parentElement; p; p = p.parentElement) {
              const style = getComputedStyle(p);
              if (style.overflowX === "visible" && style.overflowY === "visible") continue;
              const c = p.getBoundingClientRect();
              box = {
                left: Math.max(box.left, c.left),
                right: Math.min(box.right, c.right),
                top: Math.max(box.top, c.top),
                bottom: Math.min(box.bottom, c.bottom),
              };
            }
            return box;
          };
          const visible = (el: Element) => {
            const style = getComputedStyle(el);
            if (style.visibility === "hidden" || style.opacity === "0") return false;
            const b = shown(el);
            return b.right - b.left > 1 && b.bottom - b.top > 1;
          };
          const buttons = [...document.querySelectorAll("button")].filter(visible);
          const pairs: string[] = [];
          for (let i = 0; i < buttons.length; i++)
            for (let j = i + 1; j < buttons.length; j++) {
              const a = buttons[i]!;
              const b = buttons[j]!;
              if (a.contains(b) || b.contains(a)) continue;
              const ra = shown(a);
              const rb = shown(b);
              if (
                Math.min(ra.right, rb.right) - Math.max(ra.left, rb.left) > 1 &&
                Math.min(ra.bottom, rb.bottom) - Math.max(ra.top, rb.top) > 1
              )
                pairs.push(`"${(a.textContent ?? "").trim()}" / "${(b.textContent ?? "").trim()}"`);
            }
          return {
            // Whether the window can actually be scrolled sideways, which is what a person sees.
            sideways: (() => {
              const top = scrollY;
              scrollTo(10_000, top);
              const moved = scrollX > 0;
              scrollTo(0, top);
              return moved;
            })(),
            // What reaches the scrolled edge, to name in the failure.
            wide: [...document.body.querySelectorAll<HTMLElement>("*")]
              .filter((el) => Math.abs(el.getBoundingClientRect().right - document.documentElement.scrollWidth) < 2)
              .slice(0, 3)
              .map((el) => `${el.tagName.toLowerCase()}.${String(el.className).split(" ")[0]}`),
            pairs,
          };
        });
        const where = `${name} at ${width}×${height} ${Math.round(zoom * 100)}%`;
        if (found.sideways) problems.push(`${where}: the page scrolls sideways (${found.wide.join("; ")})`);
        for (const pair of found.pairs) problems.push(`${where}: ${pair} overlap`);
        if (zoom === 1.5 || width === min[0])
          await shot(`1112-audit-${name.toLowerCase()}-${width}x${height}-${Math.round(zoom * 100)}`);
      }
    }
  }
  await frame(...LARGE);
  expect(problems).toEqual([]);
});
