/**
 * Files on screen while a run goes on writing them (#2545), in the real window: the built app and the
 * built CLI's daemon, with the `remote-files` flag on in both. The run is a scripted agent whose
 * program rewrites a picture every second, half of it at a time now and then, and adds to a log.
 *
 * Between the app and the daemon is a relay that notes the `files.*` calls and changes nothing: it is
 * what tells that a panel nobody sees asks nothing. Nothing in the app opens a workspace file by itself
 * yet (#2541), so the preview is mounted by `renderer/test/current-files-page.tsx`, over the window's
 * real bridge.
 *
 * Prerequisite: `pnpm run build`. `ORRERY_CURRENT_FILES_SHOTS` names a folder for screenshots in both
 * themes, at twice the size; without it none are written.
 */
import { createHash } from "node:crypto";
import { once } from "node:events";
import { createServer, request, type Server } from "node:http";
import { mkdir, mkdtemp, open, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { connect, type AddressInfo, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import type { OrreryBridge } from "../../src/bridge.js";
import { noisePng } from "../files/media.js";
import { startAdmissionDaemon, type AdmissionDaemon } from "./admission-daemon.js";
import { encodeVideo } from "./encode-video.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
const root = resolve(appDir, "../..");
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const shots = process.env.ORRERY_CURRENT_FILES_SHOTS;
const WORKFLOW = "current-files-smoke";
/** The middles of the pictures the run writes, in turn. */
const COLOURS = [
  [200, 0, 0],
  [0, 140, 0],
  [0, 0, 200],
  [200, 0, 200],
] as const;
/** No two are the same, so that what is read twice shows. */
const PICTURES = 40;

/**
 * What a plotting script does, inside the process of the scripted agent, which waits before it hands in
 * its report: so it ends with it. Every second picture is written in place, with a pause in the middle.
 */
const WRITER = `
import { appendFile, open, readFile, rename, writeFile } from "node:fs/promises";
import { setTimeout as pause } from "node:timers/promises";
const { FRAMES: frames, OUT: out } = process.env;
void (async () => {
  for (let n = 1; ; n++) {
    const bytes = await readFile(frames + "/" + (n % ${PICTURES}) + ".png");
    if (n % 2) {
      await writeFile(out + "/.next", bytes);
      await rename(out + "/.next", out + "/plot.png");
    } else {
      const file = await open(out + "/plot.png", "w");
      await file.write(bytes.subarray(0, bytes.length / 2));
      await pause(300);
      await file.write(bytes.subarray(bytes.length / 2));
      await file.close();
    }
    await appendFile(out + "/build.log", "step " + n + " done\\n");
    await pause(n % 2 ? 1000 : 700);
  }
})();
`;

type Handle = { open(file: object, mediaType: string): void; close(): void };
type Sampler = { frames: number; bad: string[]; shown: string[]; stop: boolean };
type OrreryWindow = Window & { orrery: OrreryBridge; currentFiles: Handle; sampler: Sampler };

interface Call {
  method: "files.stat" | "files.read";
  path: string;
  contentHash?: string;
  offset?: number;
  length?: number;
}

/** What the app asks the daemon of files, on its way there. */
class Relay {
  readonly calls: Call[] = [];
  /** Questions about one file being answered now, and the most there were at once. */
  private readonly asking = new Map<string, number>();
  mostAsking = 0;
  private server!: Server;

  async start(daemon: URL): Promise<string> {
    const to = { host: daemon.hostname, port: Number(daemon.port) };
    this.server = createServer(async (from, answer) => {
      const chunks: Buffer[] = [];
      for await (const chunk of from) chunks.push(chunk as Buffer);
      const body = Buffer.concat(chunks);
      const done = this.note(body);
      const onward = request({ ...to, method: from.method, path: from.url, headers: from.headers }, (response) => {
        answer.writeHead(response.statusCode ?? 502, response.headers);
        response.pipe(answer).on("close", done);
      });
      onward.on("error", () => {
        done();
        answer.destroy();
      });
      onward.end(body);
    });
    this.server.on("upgrade", (from, socket: Socket, head: Buffer) => {
      const onward = connect(to, () => {
        const headers = from.rawHeaders.flatMap((value, n) => (n % 2 ? [] : [`${value}: ${from.rawHeaders[n + 1]}`]));
        onward.write(`${from.method} ${from.url} HTTP/1.1\r\n${headers.join("\r\n")}\r\n\r\n`);
        onward.write(head);
        socket.pipe(onward).pipe(socket);
      });
      for (const end of [socket, onward]) end.on("error", () => (socket.destroy(), onward.destroy()));
    });
    this.server.listen(0, "127.0.0.1");
    await once(this.server, "listening");
    return `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }

  stop(): void {
    this.server.closeAllConnections();
    this.server.close();
  }

  private note(body: Buffer): () => void {
    if (!body.includes('"files.')) return () => {};
    const { method, params } = JSON.parse(body.toString()) as {
      method: string;
      params: Omit<Call, "method" | "path"> & { ref: { path: string } };
    };
    if (method !== "files.stat" && method !== "files.read") return () => {};
    const { ref, ...rest } = params;
    this.calls.push({ method, path: ref.path, ...rest });
    if (method !== "files.stat") return () => {};
    const count = (by: number) => this.asking.set(ref.path, (this.asking.get(ref.path) ?? 0) + by).get(ref.path)!;
    this.mostAsking = Math.max(this.mostAsking, count(1));
    return () => void count(-1);
  }
}

test.describe.configure({ mode: "serial" });

let userData: string;
let daemon: AdmissionDaemon;
let relay: Relay;
let app: ElectronApplication;
let page: Page;
let runId: string;
const out = () => join(daemon.dir, "out");

test.beforeAll(async () => {
  daemon = await startAdmissionDaemon(() => {}, {
    env: { ORRERY_INCUBATING: "remote-files" },
    workflow: {
      id: WORKFLOW,
      name: "Files being written",
      version: "1",
      start: "start",
      nodes: {
        start: { type: "start" },
        make: {
          type: "agent",
          agent: "writer",
          prompt: "Draw until the report is ready.",
          produces: [{ kind: "report", name: "report.md", path: "out/report.md" }],
        },
        done: { type: "end", outcome: "success" },
      },
      edges: [
        { from: "start", to: "make" },
        { from: "make", to: "done" },
      ],
    },
    agents: (dir) => [
      {
        id: "writer",
        command: process.execPath,
        args: ["--import", join(dir, "writer.mjs"), join(root, "packages/testing/dist/scripted-agent/main.js")],
        env: {
          FRAMES: join(dir, "frames"),
          OUT: join(dir, "out"),
          ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds: { report: [{ content: "Done.\n", delayMs: 600_000 }] } }),
          ORRERY_CONFIG_OPTIONS_JSON: "[]",
        },
        hostId: "local",
        roles: [],
        permissions: { default: "allow", rules: [] },
        turnTimeoutMs: 900_000,
        cancelGraceMs: 500,
      },
    ],
  });
  await writeFile(join(daemon.dir, "writer.mjs"), WRITER);
  await mkdir(join(daemon.dir, "frames"));
  await mkdir(out());
  for (let n = 0; n < PICTURES; n += 1)
    await writeFile(join(daemon.dir, "frames", `${n}.png`), noisePng(900, 560, COLOURS[n % COLOURS.length]));
  await writeFile(join(out(), "plot.png"), await readFile(join(daemon.dir, "frames", "0.png")));

  relay = new Relay();
  const url = await relay.start(new URL(daemon.url));
  userData = await mkdtemp(join(tmpdir(), "orrery-current-files-"));
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, {
    HOME: userData,
    ORRERY_INCUBATING: "remote-files",
    ORRERY_DAEMON_URL: url,
    ORRERY_DAEMON_TOKEN_FILE: daemon.tokenFile,
  });
  app = await electron.launch({
    args: [
      ...osSandboxArgs,
      ...(shots ? ["--force-device-scale-factor=2"] : []),
      `--user-data-dir=${join(userData, "profile")}`,
      appDir,
    ],
    env,
  });
  page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  const { outputFiles } = await build({
    entryPoints: [join(appDir, "renderer/test/current-files-page.tsx")],
    bundle: true,
    write: false,
    format: "iife",
    globalName: "currentFiles",
    jsx: "automatic",
    define: { "process.env.NODE_ENV": '"production"' },
    // The window has the app's own styles already.
    loader: { ".css": "empty" },
    footer: { js: "window.currentFiles = currentFiles;" },
  });
  // Evaluated and not added as an element, which the page's policy would refuse. What the policy says of
  // `eval` holds for this code as for the app's: zod looks once whether it may, and goes by that later.
  const devtools = await page.context().newCDPSession(page);
  const { exceptionDetails } = await devtools.send("Runtime.evaluate", {
    expression: outputFiles[0]!.text,
    allowUnsafeEvalBlockedByCSP: false,
  });
  expect(exceptionDetails).toBeUndefined();
  await expect
    .poll(() => page.evaluate(() => (window as unknown as OrreryWindow).orrery.connection.read().state))
    .toBe("live");

  // Answered when the run ends, which is long after the tests are done with it.
  daemon.rpc("runs.start", { workflowId: WORKFLOW, vars: {} }).catch(() => undefined);
  const newest = async () =>
    ((await daemon.rpc("runs.list", {})) as { runs: { id: string; status: string }[] }).runs.at(0);
  await expect.poll(async () => (await newest())?.status).toBe("running");
  runId = (await newest())!.id;
  // The agent is at work.
  await expect.poll(() => readdir(out())).toContain("build.log");
});

test.afterAll(async () => {
  await app?.close();
  relay?.stop();
  await daemon?.stop();
  if (userData) await rm(userData, { recursive: true, force: true });
});

const show = (path: string, mediaType: string) =>
  page.evaluate(({ file, mediaType }) => (window as unknown as OrreryWindow).currentFiles.open(file, mediaType), {
    file: { kind: "workspace", runId, path },
    mediaType,
  });
const closePanel = () => page.evaluate(() => (window as unknown as OrreryWindow).currentFiles.close());
const panel = () => page.locator("#current-file");
const picture = () => panel().locator("img.orrery-file__picture");
const line = () => panel().locator(".orrery-file__current");
const calls = (path: string, method?: Call["method"]) =>
  relay.calls.filter((call) => call.path === path && (method === undefined || call.method === method));
const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));

async function both(name: string, target = panel()): Promise<void> {
  if (!shots) return;
  for (const theme of ["light", "dark"] as const) {
    await page.evaluate((theme) => document.documentElement.setAttribute("data-theme", theme), theme);
    await target.screenshot({ path: join(shots, `${name}-${theme}.png`), animations: "disabled" });
  }
}

test("a picture that a run rewrites every second is never missing, broken or half drawn", async () => {
  await show("out/plot.png", "image/png");
  await expect(picture()).toBeVisible();
  await expect(picture()).not.toHaveAttribute("data-loading");
  await expect(line()).toHaveText("Updates while the run works.");
  await both("picture-live");

  // Before every frame that the window draws.
  await picture().evaluate((first: HTMLImageElement) => {
    const sampler: Sampler = { frames: 0, bad: [], shown: [], stop: false };
    (window as unknown as OrreryWindow).sampler = sampler;
    const file = first.closest(".orrery-file")!;
    const look = () => {
      if (sampler.stop) return;
      sampler.frames += 1;
      const image = file.querySelector("img");
      const box = image?.getBoundingClientRect();
      const wrong =
        image !== first
          ? "another element"
          : !image.complete || image.naturalWidth === 0
            ? "no picture"
            : getComputedStyle(image).visibility !== "visible" || !box || box.width < 100
              ? "not visible"
              : file.querySelector(".orrery-file__says")
                ? "a sentence in its place"
                : undefined;
      if (wrong) sampler.bad.push(`${wrong} in frame ${sampler.frames}`);
      if (image && sampler.shown.at(-1) !== image.src) sampler.shown.push(image.src);
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });
  // And what came out of the compositor, as often as it can be asked for.
  const box = (await picture().boundingBox())!;
  const at = { x: Math.round(box.x + box.width / 2), y: Math.round(box.y + box.height / 2), width: 4, height: 4 };
  const seen = await app.evaluate(async ({ BrowserWindow }, at) => {
    const { webContents } = BrowserWindow.getAllWindows()[0]!;
    const seen: [number, number, number][] = [];
    for (const until = Date.now() + 15_000; Date.now() < until;) {
      const [blue, green, red] = (await webContents.capturePage(at)).toBitmap();
      seen.push([red!, green!, blue!]);
    }
    return seen;
  }, at);
  const sampler = await page.evaluate(() => {
    const { sampler } = window as unknown as OrreryWindow;
    sampler.stop = true;
    return sampler;
  });

  test.info().annotations.push({
    type: "sampled",
    description:
      `${sampler.frames} frames, ${sampler.shown.length} versions, ${seen.length} captures, ` +
      `${calls("out/plot.png", "files.stat").length} questions, ${calls("out/plot.png", "files.read").length} pieces`,
  });
  expect(sampler.bad).toEqual([]);
  expect(sampler.frames).toBeGreaterThan(200);
  expect(sampler.shown.length).toBeGreaterThan(3);
  const near = (one: readonly number[], other: readonly number[]) => one.every((c, n) => Math.abs(c - other[n]!) < 30);
  expect(seen.filter((colour) => !COLOURS.some((known) => near(colour, known)))).toEqual([]);
  expect(COLOURS.filter((known) => seen.some((colour) => near(colour, known))).length).toBeGreaterThan(1);

  // One question at a time, and each piece of a version once.
  expect(relay.mostAsking).toBe(1);
  const pieces = calls("out/plot.png", "files.read").map(({ contentHash, offset }) => `${contentHash} ${offset}`);
  expect(new Set(pieces).size).toBe(pieces.length);
  // Questions are at least 2 s apart, so there are far fewer than there were pictures and answers.
  expect(calls("out/plot.png", "files.stat").length).toBeLessThan(20);
});

test("nothing is asked about a file in a panel or a window that is hidden, or once it is closed", async () => {
  await show("out/plot.png", "image/png");
  await expect(picture()).toBeVisible();
  const quiet = async (why: string) => {
    // What was under way when it was hidden may still end.
    await pause(1_000);
    const before = relay.calls.length;
    await pause(6_000);
    expect(relay.calls.length - before, why).toBe(0);
  };
  const goesOn = async () => {
    const before = calls("out/plot.png", "files.stat").length;
    await expect.poll(() => calls("out/plot.png", "files.stat").length).toBeGreaterThan(before);
  };
  await goesOn();
  await panel().evaluate((element: HTMLElement) => (element.style.display = "none"));
  await quiet("a hidden panel");
  await panel().evaluate((element: HTMLElement) => (element.style.display = ""));
  await goesOn();

  // Playwright keeps every page it drives "visible" (`Emulation.setFocusEmulationEnabled`), also when
  // its window is hidden. So the page is told here what Chromium tells it when there is no Playwright.
  const windowIs = (state: DocumentVisibilityState) =>
    page.evaluate((state) => {
      Object.defineProperty(document, "visibilityState", { value: state, configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
  await windowIs("hidden");
  await quiet("a hidden window");
  await windowIs("visible");
  await goesOn();

  await closePanel();
  await quiet("a closed panel");
});

test("a picture that stops half way leaves the one before it, with a line that says so", async () => {
  const [whole, next] = [noisePng(900, 560, COLOURS[1]), noisePng(900, 560, COLOURS[2])];
  await writeFile(join(out(), "chart.png"), whole);
  await show("out/chart.png", "image/png");
  await expect(picture()).toBeVisible();
  const src = await picture().getAttribute("src");
  await writeFile(join(out(), "chart.png"), next.subarray(0, next.length / 2));
  await expect(line()).toHaveText(
    "The newest version cannot be shown, and may be half written. This is an earlier one.",
    { timeout: 40_000 },
  );
  expect(await picture().getAttribute("src")).toBe(src);
  await both("picture-half-written");
  await writeFile(join(out(), "chart.png"), next);
  await expect(line()).toHaveText("Updates while the run works.", { timeout: 40_000 });
  expect(await picture().getAttribute("src")).not.toBe(src);

  await rm(join(out(), "chart.png"));
  await expect(line()).toContainText("The file is not in the run's folder now.", { timeout: 40_000 });
  await expect(picture()).toBeVisible();
  await both("picture-gone");
});

test("a log is followed to its end, stands still for a reader, and only what was added is fetched", async () => {
  // More than is shown, and more than one piece.
  const start = Buffer.from(Array.from({ length: 60_000 }, (_, n) => `line ${n} of the build so far\n`).join(""));
  await writeFile(join(out(), "long.log"), start);
  await show("out/long.log", "text/plain");
  const text = panel().locator(".orrery-file__text");
  await expect(text).toContainText("line 59999 of the build so far\n");
  await expect(panel().locator(".orrery-file__facts")).toContainText("its last 1.0 MB shown");
  const fromEnd = () => text.evaluate((at) => at.scrollHeight - at.scrollTop - at.clientHeight);
  await expect.poll(fromEnd).toBeLessThan(2);
  const whole = calls("out/long.log", "files.read").reduce((sum, { length }) => sum + length!, 0);
  expect(whole).toBe(start.length);

  const add = async (...lines: string[]) => {
    const file = await open(join(out(), "long.log"), "a");
    await file.write(lines.map((one) => `${one}\n`).join(""));
    await file.close();
  };
  await add("compiled 412 files");
  await expect(text).toContainText("compiled 412 files", { timeout: 40_000 });
  await expect.poll(fromEnd).toBeLessThan(2);
  await both("log-following");

  await text.hover();
  await page.mouse.wheel(0, -400);
  await expect.poll(fromEnd).toBeGreaterThan(100);
  const [at, before] = [await text.evaluate((one) => one.scrollTop), await text.textContent()];
  await add("tests: 40 passed", "tests: 80 passed", "tests: 120 passed");
  const jump = panel().locator(".orrery-jump");
  await expect(jump).toHaveText(/^\u2193 3\u00a0new lines$/, { timeout: 40_000 });
  expect(await text.evaluate((one) => one.scrollTop)).toBe(at);
  expect(await text.textContent()).toBe(before);
  await both("log-new-lines");
  await jump.click();
  await expect(text).toContainText("tests: 120 passed");
  await expect.poll(fromEnd).toBeLessThan(2);

  const read = calls("out/long.log", "files.read").reduce((sum, { length }) => sum + length!, 0);
  const file = await readFile(join(out(), "long.log"));
  expect(read).toBe(file.length);
  const last = calls("out/long.log", "files.read").at(-1)!;
  expect(last.contentHash).toBe(createHash("sha256").update(file).digest("hex"));
});

test("a recording is not changed under a person: the newer one is offered", async () => {
  await writeFile(join(out(), "demo.webm"), await encodeVideo(page, 4));
  await show("out/demo.webm", "video/webm");
  const video = panel().locator("video");
  const duration = () => video.evaluate((element: HTMLVideoElement) => element.duration);
  await expect.poll(duration).toBe(4);
  await writeFile(join(out(), "demo.webm"), await encodeVideo(page, 8));
  const newer = panel().getByRole("button", { name: "Newer version" });
  await expect(newer).toBeVisible({ timeout: 40_000 });
  expect(await duration()).toBe(4);
  await both("recording-newer");
  await newer.click();
  await expect.poll(duration).toBe(8);
  await expect(newer).toHaveCount(0);
});

test("the last version is there when the run ends, and then nothing is asked any more", async () => {
  await show("out/build.log", "text/plain");
  await expect(line()).toHaveText("Updates while the run works.");
  await daemon.rpc("runs.cancel", { runId, reason: "the test is over" });
  await expect(line()).toHaveCount(0, { timeout: 30_000 });
  await pause(2_000);
  const { length } = relay.calls;
  await pause(6_000);
  expect(relay.calls).toHaveLength(length);
  const file = await readFile(join(out(), "build.log"));
  const last = calls("out/build.log", "files.read").at(-1)!;
  expect(last.contentHash).toBe(createHash("sha256").update(file).digest("hex"));
  await both("log-ended");
});
