/**
 * The app smoke of agent-designed views (#1971), and of Settings › Devices beside them.
 *
 * `app-shell.spec.ts` runs against a daemon with neither flag on and holds the rail to having no
 * Views in it. This one runs the built app against a second demo daemon with `agent-ui` and
 * `mobile-companion` on, so what is only there behind a flag is opened, used and audited too:
 *
 * - **Views**: a fixture view saved over the wire is opened from the rail and from a link, its
 *   revisions are looked at and one is kept, it is pinned and found in the palette, a node of its
 *   workflow graph opens the step the run made there (#2253), and it is deleted.
 * - **axe** reads the open view, Comment, Compare and the Devices section in both themes, by the
 *   same rules as every other surface.
 *
 * The tests are one story in order, over one view: each starts where the last one left it.
 * Prerequisite: `pnpm run build`. The app under test is `dist/`, not the sources.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { AxeBuilder } from "@axe-core/playwright";
import {
  test,
  expect,
  _electron as electron,
  type ElectronApplication,
  type Locator,
  type Page,
} from "@playwright/test";
import { SURFACE_IDS, type SurfaceId } from "@orrery/design";
import {
  PlansListResultSchema,
  RunsListResultSchema,
  UiViewsGetResultSchema,
  UiViewsSaveResultSchema,
} from "@orrery/protocol";
import { startDemoDaemon, type Daemon } from "./daemon.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** The spec the renderer's own tests draw: every kind of catalog 1.1, both graphs among them. */
const FIXTURE_VIEW = new URL("../../../protocol/fixtures/agent-ui-v1/valid/trends-and-graphs.json", import.meta.url);
/** The run and the plan the fixture's spec names, which no store holds: the demo's own go in their place. */
const FIXTURE_RUN = "run_01JF2Q8ZK4M7N9P3R5T7V9X001";
const FIXTURE_PLAN = '"sso"';
const THEMES = ["light", "dark"] as const;
const WORKFLOW = "ai-sdlc";

test.describe.configure({ mode: "serial" });

let daemon: Daemon;
let app: ElectronApplication;
let page: Page;
let userData: string;
let viewId: string;
let title: string;

test.beforeAll(async () => {
  daemon = await startDemoDaemon({ experimental: ["agent-ui"], incubating: ["mobile-companion"] });

  const { runs } = RunsListResultSchema.parse(await daemon.rpc("runs.list", { limit: 50 }));
  const run = runs.find((one) => one.workflowId === WORKFLOW);
  if (!run) throw new Error(`the demo store holds no ${WORKFLOW} run`);
  const { plans } = PlansListResultSchema.parse(await daemon.rpc("plans.list"));
  const plan = plans[0];
  if (!plan) throw new Error("the demo store holds no plan");
  const text = (await readFile(FIXTURE_VIEW, "utf8"))
    .replaceAll(FIXTURE_RUN, run.id)
    .replaceAll(FIXTURE_PLAN, JSON.stringify(plan.id));
  const spec = JSON.parse(text) as { title: string };
  title = spec.title;
  const saved = UiViewsSaveResultSchema.parse(await daemon.rpc("ui.views.save", { spec }));
  viewId = saved.view.id;
  await daemon.rpc("ui.views.save", {
    viewId,
    expectedRevision: saved.revision,
    spec: { ...spec, summary: "The same view with another summary." },
    note: "Reworded the summary.",
  });

  // As `app-shell.spec.ts` launches it: no inherited token, no bare-Node mode, a fresh profile.
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && key !== "ORRERY_DAEMON_TOKEN") env[key] = value;
  }
  env.ORRERY_DAEMON_URL = daemon.url;
  env.ORRERY_DAEMON_TOKEN_FILE = daemon.tokenFile;
  userData = await mkdtemp(join(tmpdir(), "orrery-smoke-views-profile-"));
  const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
  app = await electron.launch({ args: [...osSandboxArgs, `--user-data-dir=${userData}`, appDir], env });
  page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await expect
    .poll(() => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some((win) => win.isVisible())))
    .toBe(true);
  await setWindowSize(1440, 900);
});

test.afterAll(async () => {
  await app?.close();
  await daemon?.stop();
  if (userData) await rm(userData, { recursive: true, force: true });
});

const surface = (id: SurfaceId): Locator => page.locator(`main.orrery-main[data-surface="${id}"]`);
const frame = (): Locator => surface("views").locator(".orrery-views__frame");
const row = (): Locator => surface("views").locator("[data-view-row]", { hasText: title });
const action = (name: string): Locator => page.locator(`[data-view-action="${name}"]`);

/** The step a run surface has open, by the one label in its detail that names both node and attempt. */
const stepOutput = (nodeId: string): Locator =>
  surface("runs").getByRole("log", { name: `Output of ${nodeId}, attempt 1` });

async function setWindowSize(width: number, height: number): Promise<void> {
  const browserWindow = await app.browserWindow(page);
  await browserWindow.evaluate(
    (win, size) => {
      win.setMinimumSize(0, 0);
      win.setContentSize(size.width, size.height);
    },
    { width, height },
  );
  await expect.poll(() => page.evaluate((h) => Math.abs(window.innerHeight - h) <= 4, height)).toBe(true);
}

async function gotoSurface(id: SurfaceId): Promise<void> {
  await page.keyboard.press(`ControlOrMeta+Digit${SURFACE_IDS.indexOf(id) + 1}`);
  await expect(surface(id)).toBeVisible();
}

/** A link opened from outside the app, the way the running app is handed one on Linux and Windows. */
async function openLink(url: string): Promise<void> {
  await app.evaluate(({ app: main }, link) => main.emit("second-instance", {}, ["orrery", link]), url);
}

/** Open the view and wait for its data: a frame with nothing read in it would audit clean. */
async function openView(): Promise<void> {
  await openLink(`orrery://view/${viewId}`);
  await expect(frame()).toBeVisible();
  await expect(frame().getByRole("listbox", { name: /^Release workflow/ })).toBeVisible();
}

/** The whole window by the rules every other surface is held to, in both themes. */
async function audit(what: string): Promise<void> {
  for (const theme of THEMES) {
    await page.evaluate((t) => document.documentElement.setAttribute("data-theme", t), theme);
    const { violations } = await new AxeBuilder({ page })
      .setLegacyMode(true)
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
      .analyze();
    await test.info().attach(`axe-${what}-${theme}.json`, {
      body: JSON.stringify(violations, null, 2),
      contentType: "application/json",
    });
    await test.info().attach(`${what}-${theme}.png`, { body: await page.screenshot(), contentType: "image/png" });
    expect
      .soft(
        violations.map((one) => `${one.id}: ${one.nodes.map((node) => node.target.join(" ")).join(", ")}`),
        `${what} in ${theme}`,
      )
      .toEqual([]);
  }
}

const recorded = async () => UiViewsGetResultSchema.parse(await daemon.rpc("ui.views.get", { viewId })).view;

test("Views is in the rail of a daemon that offers it, and opens the saved view (#1971)", async () => {
  await page
    .locator(".orrery-sidebar")
    .getByRole("button", { name: /^Views/ })
    .click();
  await expect(surface("views")).toBeVisible();
  await row().click();
  await expect(frame()).toContainText(title);
  await expect(frame().getByRole("listbox", { name: /^Release workflow/ })).toBeVisible();
});

test("a link opens a view, and a revision it names (#1971)", async () => {
  await gotoSurface("runs");
  await openView();
  await openLink(`orrery://view/${viewId}?rev=1`);
  await expect(action("revisions").getByRole("button")).toHaveText("Revision 1");
});

test("looking at a revision chooses nothing, and Keep and Use this revision do (#1971)", async () => {
  await openView();
  const before = await recorded();
  expect(before.status).toBe("draft");
  const other = before.currentRevision === 1 ? 2 : 1;

  await action("revisions").getByRole("button").click();
  await page.getByRole("menuitem", { name: new RegExp(`^Revision ${other} `) }).click();
  await expect(action("revisions").getByRole("button")).toHaveText(`Revision ${other}`);
  expect((await recorded()).currentRevision).toBe(before.currentRevision);

  await action("use").click();
  await expect.poll(async () => (await recorded()).currentRevision).toBe(other);
  await expect.poll(async () => (await recorded()).status).toBe("kept");
  await expect(action("use")).toHaveCount(0);
});

test("a pinned view is found in the palette (#1971)", async () => {
  await openView();
  await action("pin").click();
  await expect(action("pin")).toHaveText("Unpin");
  await gotoSurface("runs");
  await page.keyboard.press("ControlOrMeta+KeyK");
  await page.getByRole("combobox", { name: "Command palette" }).fill(title);
  await page
    .getByRole("listbox", { name: "Results" })
    .getByRole("option", { name: new RegExp(title) })
    .click();
  await expect(frame()).toContainText(title);
});

test("a node of a workflow graph opens the step its run made there (#2253)", async () => {
  await openView();
  const graph = frame().getByRole("group", { name: "Release workflow", exact: true });
  // With the pointer: select a node, then the control beside its facts.
  await graph.getByRole("option", { name: /Test: run and report/ }).click();
  await graph.getByRole("button", { name: "Open step" }).click();
  await expect(stepOutput("test")).toBeVisible();

  // With the keyboard: the arrows select, and Enter opens.
  await openView();
  await frame()
    .getByRole("listbox", { name: /^Release workflow/ })
    .focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect(graph.getByRole("option", { name: /Plan: capture intent/ })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Enter");
  await expect(stepOutput("plan")).toBeVisible();
});

test("a view has no accessibility violations, nor do Comment and Compare (#1971)", async () => {
  await openView();
  await audit("view");
  await action("comment").click();
  await expect(page.getByRole("region", { name: "Comments" })).toBeVisible();
  await audit("view-comment");
  await action("comment").click();
  await action("compare").getByRole("button").click();
  await page.getByRole("menuitem", { name: /^With revision/ }).click();
  await expect(surface("views").locator(".orrery-views__detail")).toContainText(
    "What changed from revision 1 to revision 2",
  );
  await audit("view-compare");
  await action("compare").getByRole("button").click();
  await page.getByRole("menuitem", { name: "Stop comparing" }).click();
  await expect(frame()).toHaveCount(1);
});

test("a view scrolls inside its frame in a window too short for it (#1971)", async () => {
  await setWindowSize(1280, 340);
  await openView();
  const proofs = await surface("views").evaluate((main) =>
    [...main.querySelectorAll<HTMLElement>(".orrery-views__frame, .orrery-views__frame *")]
      .filter(
        (node) => /auto|scroll/.test(getComputedStyle(node).overflowY) && node.scrollHeight > node.clientHeight + 1,
      )
      .map((node) => {
        node.scrollTop = node.scrollHeight;
        const last = [...node.children].filter((child) => child.getBoundingClientRect().height > 0).at(-1);
        const box = node.getBoundingClientRect();
        return {
          region: node.className,
          end: Math.abs(node.scrollTop + node.clientHeight - node.scrollHeight) <= 2,
          lastInside: last !== undefined && last.getBoundingClientRect().bottom <= box.bottom + 2,
          onScreen: box.bottom <= window.innerHeight,
        };
      }),
  );
  expect(proofs.length, "nothing in the frame overflowed").toBeGreaterThan(0);
  for (const proof of proofs) expect(proof).toMatchObject({ end: true, lastInside: true, onScreen: true });
  await setWindowSize(1440, 900);
});

test("a deleted view asks first, and is gone after (#1971)", async () => {
  await openView();
  const chooseDelete = async () => {
    await action("more").getByRole("button").click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
  };
  await chooseDelete();
  const ask = surface("views").getByRole("group", { name: `Confirm deleting ${title}` });
  await expect(ask.getByRole("button", { name: "Keep" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(ask).toHaveCount(0);
  expect((await recorded()).id).toBe(viewId);

  await chooseDelete();
  await ask.getByRole("button", { name: "Confirm delete" }).click();
  await expect(row()).toHaveCount(0);
  await expect(daemon.rpc("ui.views.get", { viewId })).rejects.toThrow(/refused/);
});

test("Settings › Devices has no accessibility violations, at rest and while pairing (#472)", async () => {
  await gotoSurface("config");
  const devices = surface("config").getByRole("region", { name: "Devices", exact: true });
  await devices.scrollIntoViewIfNeeded();
  await audit("devices");
  await devices.getByRole("button", { name: "Pair a phone" }).click();
  const form = devices.getByRole("form", { name: "Pair a phone" });
  await expect(form).toBeVisible();
  await audit("devices-pair");
});
