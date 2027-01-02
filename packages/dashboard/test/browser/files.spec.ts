/**
 * #2547: the files of a run in a real browser engine. `pnpm run dashboard:policy`, after
 * `pnpm run build`; like `policy.spec.ts` it drives the workspace's own Electron as a plain browser
 * window. `ORRERY_DASHBOARD_CHROMIUM=<binary>` runs it in that Chromium instead.
 *
 * The built CLI runs a synthetic workflow whose one agent ({@link AGENT}) delivers a picture, a
 * video, a recording, some text, and an HTML page, an SVG and a script that each try to act as the
 * dashboard, and returns one more picture from a tool. The built CLI then serves that workspace with `daemon-dashboard` and `remote-files` on.
 *
 * - The run's page shows the pictures, the video, the recording and the text under its own policy,
 *   with no violation, and starts none.
 * - The HTML and the SVG run nothing on the dashboard's origin: not opened by their address, not as
 *   a picture, a frame or an object of the page, and the script file is not taken for a script.
 * - A page of another origin on this machine, which is the same site and so is sent the session
 *   cookie, gets no byte.
 * - The controls: the same HTML does run where nothing holds it, and does not under the policy the
 *   daemon sends beside each file, even where a browser would show it as a page.
 */
import {
  test,
  expect,
  chromium,
  _electron as electron,
  type Download,
  type ElectronApplication,
  type Page,
  type Request,
} from "@playwright/test";
import { execFile, spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import { existsSync, readdirSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import { createRequire } from "node:module";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const repo = (relative: string) => fileURLToPath(new URL(`../../../../${relative}`, import.meta.url));
const CLI = repo("packages/cli/dist/main.js");
const CHROMIUM = process.env.ORRERY_DASHBOARD_CHROMIUM;
const sandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];

/** What a script of a file would leave behind on the origin it ran on. */
const MARK = "orrery-ran";
const SCRIPT = `localStorage.setItem("${MARK}", "1"); window.${"orreryRan"} = true;`;
const HTML = `<!doctype html><title>page</title><body onload='${SCRIPT}'><script>${SCRIPT}</script>\n`;
const SVG = `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" onload='${SCRIPT}'><script>${SCRIPT}</script></svg>\n`;
/** As `FILE_CSP` of packages/daemon/src/dashboard/file-route.ts; the first test reads it off a real answer. */
const FILE_CSP = "default-src 'none'; sandbox";

const TEXT_FILES = { "page.html": HTML, "drawing.svg": SVG, "code.js": SCRIPT, "notes.md": "# Notes\n\nPlain text.\n" };
const WORKFLOW = `
id: files
name: files
start: start
nodes:
  start: { type: start }
  make:
    type: agent
    agent: synthetic
    prompt: "Deliver the files."
    produces:
      - { kind: page, path: out/page.html, mediaType: text/html }
      - { kind: drawing, path: out/drawing.svg, mediaType: image/svg+xml }
      - { kind: code, path: out/code.js, mediaType: text/javascript }
      - { kind: notes, path: out/notes.md, mediaType: text/markdown }
      - { kind: plot, path: out/plot.png, mediaType: image/png }
      - { kind: voice, path: out/voice.wav, mediaType: audio/wav }
      - { kind: clip, path: out/clip.webm, mediaType: video/webm }
  done: { type: end }
edges:
  - { from: start, to: make }
  - { from: make, to: done }
`;

/**
 * An agent that speaks the few messages of ACP one turn needs. It delivers the file of the same name
 * in `files/` for each path its prompt asks for, and returns the picture as a tool's result.
 */
const AGENT = `
import { cpSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";
import { createInterface } from "node:readline";
const files = join(import.meta.dirname, "files");
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\\n");
const answers = {
  initialize: () => ({ protocolVersion: 1, agentCapabilities: {}, authMethods: [] }),
  "session/new": () => ({ sessionId: "synthetic-session" }),
  "session/prompt": ({ sessionId, prompt }) => {
    const asked = prompt.map((part) => part.text ?? "").join("\\n");
    for (const path of new Set(asked.match(/[^\\s"\`]+\\/out\\/\\.orrery-attempts\\/[^\\s"\`]+\\.[a-z]+/g)))
      cpSync(join(files, basename(path)), path);
    const data = readFileSync(join(files, "plot.png")).toString("base64");
    const content = [{ type: "content", content: { type: "image", mimeType: "image/png", data } }];
    const update = { sessionUpdate: "tool_call", toolCallId: "t1", title: "look", kind: "other", status: "completed", content };
    send({ method: "session/update", params: { sessionId, update } });
    return { stopReason: "end_turn" };
  },
};
createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined || method === undefined) return;
  const answer = answers[method];
  send(answer ? { id, result: answer(params) } : { id, error: { code: -32601, message: "no such method" } });
});
`;

/** Electron's main process: one hidden window, and a folder that every download goes to unasked. */
const MAIN = `
const { app, BrowserWindow, session } = require("electron");
const { join } = require("node:path");
let downloads = 0;
globalThis.openWindow = async () => {
  await app.whenReady();
  session.defaultSession.on("will-download", (_event, item) =>
    item.setSavePath(join(__dirname, "saved", ++downloads + " " + item.getFilename())));
  const window = new BrowserWindow({ show: false, webPreferences: { sandbox: true, contextIsolation: true } });
  void window.loadURL(process.argv[process.argv.length - 1]);
};
`;

/**
 * The window of `MAIN`'s program, opened once Playwright is connected. With `executablePath`, Playwright does not
 * hold the program back while it connects, and a window that it meets on its empty first document can leave
 * `electron.launch` waiting for good.
 */
async function openWindow(app: ElectronApplication): Promise<Page> {
  const opened = app.firstWindow();
  await app.evaluate(() => (globalThis as unknown as { openWindow: () => Promise<void> }).openWindow());
  return opened;
}

test.describe.configure({ mode: "serial" });

let dir: string;
let daemon: ChildProcess;
let url: string;
let page: Page;
let close: () => Promise<void>;
let site: Server;
/** Another origin of the same site: what its paths answer. */
const pages = new Map<string, { headers?: Record<string, string>; body: string }>();
let elsewhere: string;
const console_: string[] = [];
/** Every address the window has asked for. */
const fetched: string[] = [];
/** The downloads so far, each as its number and its name. */
const saved = () => readdirSync(join(dir, "saved")).filter((name) => !name.endsWith(".crdownload"));
const violations = () => console_.filter((line) => /Refused to|Content Security Policy/i.test(line));

const env = () => ({
  PATH: process.env.PATH ?? "",
  HOME: dir,
  TMPDIR: dir,
  ORRERY_EXPERIMENTAL: "daemon-dashboard",
  ORRERY_INCUBATING: "remote-files",
});
const options = () => ["--cwd", dir, "--config", join(dir, "orrery.config.yaml")];
/** One command of the built CLI. Its failure says what it printed: a run says there why it failed. */
const cli = async (...args: string[]) => {
  const ran = promisify(execFile)(process.execPath, [CLI, ...args, ...options()], { cwd: dir, env: env() });
  const { stdout } = await ran.catch((error: { stdout?: string }) => {
    throw new Error(`orrery ${args[0]} failed\n${error.stdout}`);
  });
  return stdout;
};

/** One window on `at`, whose downloads land in `saved/`. */
async function openBrowser(at: string): Promise<{ page: Page; close: () => Promise<void> }> {
  if (CHROMIUM) {
    const browser = await chromium.launch({ executablePath: CHROMIUM, args: sandboxArgs });
    const opened = await browser.newPage();
    opened.context().on("page", (other) => other.on("download", save));
    let downloads = 0;
    const save = (download: Download) =>
      void download.saveAs(join(dir, "saved", `${++downloads} ${download.suggestedFilename()}`));
    opened.on("download", save);
    await opened.goto(at);
    return { page: opened, close: () => browser.close() };
  }
  await writeFile(join(dir, "main.cjs"), MAIN);
  const app = await electron.launch({
    executablePath: createRequire(repo("packages/app/package.json"))("electron") as unknown as string,
    args: [...sandboxArgs, `--user-data-dir=${join(dir, "profile")}`, join(dir, "main.cjs"), at],
  });
  return { page: await openWindow(app), close: () => app.close() };
}

/** A picture and a second of video, made by the browser itself. */
async function draw(): Promise<{ plot: Buffer; clip: Buffer }> {
  const made = await page.evaluate(async () => {
    const canvas = document.createElement("canvas");
    Object.assign(canvas, { width: 640, height: 360 });
    const pen = canvas.getContext("2d")!;
    const paint = (x: number) => {
      pen.fillStyle = "rgb(20, 60, 70)";
      pen.fillRect(0, 0, 640, 360);
      pen.fillStyle = "rgb(240, 190, 90)";
      pen.fillRect(x, 120, 120, 120);
    };
    const text = async (blob: Blob) => btoa(String.fromCharCode(...new Uint8Array(await blob.arrayBuffer())));
    paint(40);
    const plot = await new Promise<Blob>((done) => canvas.toBlob((blob) => done(blob!)));
    const recorder = new MediaRecorder(canvas.captureStream(25), { mimeType: "video/webm;codecs=vp8" });
    const parts: Blob[] = [];
    recorder.ondataavailable = (event) => parts.push(event.data);
    recorder.start();
    for (let i = 0; i < 25; i++) {
      paint(40 + i * 16);
      await new Promise((next) => setTimeout(next, 40));
    }
    await new Promise((done) => {
      recorder.onstop = done;
      recorder.stop();
    });
    return { plot: await text(plot), clip: await text(new Blob(parts)) };
  });
  return { plot: Buffer.from(made.plot, "base64"), clip: Buffer.from(made.clip, "base64") };
}

/** Half a second of silence: 8 kHz, 8 bit, mono. */
function silence(): Buffer {
  const head = Buffer.alloc(44);
  head.write("RIFF", 0);
  head.writeUInt32LE(36 + 4000, 4);
  head.write("WAVEfmt ", 8);
  head.writeUInt32LE(16, 16);
  head.writeUInt16LE(1, 20);
  head.writeUInt16LE(1, 22);
  head.writeUInt32LE(8000, 24);
  head.writeUInt32LE(8000, 28);
  head.writeUInt16LE(1, 32);
  head.writeUInt16LE(8, 34);
  head.write("data", 36);
  head.writeUInt32LE(4000, 40);
  return Buffer.concat([head, Buffer.alloc(4000, 128)]);
}

test.beforeAll(async () => {
  if (!existsSync(CLI) || !existsSync(repo("packages/dashboard/dist/embedded.js")))
    throw new Error("run `pnpm run build` first");
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-files-"));
  await mkdir(join(dir, "saved"));
  await mkdir(join(dir, "files"));
  site = createServer((req, res) => {
    const found = pages.get(req.url ?? "");
    res.writeHead(found ? 200 : 404, { "content-type": "text/html", ...found?.headers });
    res.end(found?.body ?? "<!doctype html><title>elsewhere</title>");
  });
  await new Promise<void>((ready) => site.listen(0, "127.0.0.1", ready));
  elsewhere = `http://127.0.0.1:${(site.address() as AddressInfo).port}`;
  ({ page, close } = await openBrowser(`${elsewhere}/start`));
  page.on("request", (request) => fetched.push(request.url()));
  page.on("console", (message) => console_.push(`${message.type()} ${message.text()}`));

  const { plot, clip } = await draw();
  const files = { ...TEXT_FILES, "plot.png": plot, "clip.webm": clip, "voice.wav": silence() };
  for (const [name, body] of Object.entries(files)) await writeFile(join(dir, "files", name), body);
  await writeFile(join(dir, "agent.mjs"), AGENT);
  await writeFile(join(dir, "files.yaml"), WORKFLOW);
  const config = {
    version: 1,
    hosts: [{ id: "local", type: "local" }],
    agents: [
      {
        id: "synthetic",
        command: process.execPath,
        args: [join(dir, "agent.mjs")],
        hostId: "local",
        roles: ["builder"],
      },
    ],
    workflows: [join(dir, "files.yaml")],
    templates: [],
    workspace: { provider: "local", root: dir, hostId: "local" },
  };
  await writeFile(join(dir, "orrery.config.yaml"), JSON.stringify(config));
  await cli("run", "files");

  daemon = spawn(process.execPath, [CLI, "serve", ...options(), "--port", "0", "--dashboard"], {
    cwd: dir,
    env: env(),
    stdio: ["ignore", "pipe", "inherit"],
  });
  url = await new Promise((resolve, reject) => {
    let out = "";
    daemon.stdout!.setEncoding("utf8");
    daemon.stdout!.on("data", (chunk: string) => {
      out += chunk;
      const ready = /listening on (http:\/\/127\.0\.0\.1:\d+)/.exec(out);
      if (ready) resolve(ready[1]!);
    });
    daemon.once("exit", (code) => reject(new Error(`the daemon exited with ${code} before it listened`)));
  });
  const { token } = JSON.parse(await cli("auth", "issue", "synthetic-viewer", "--preset", "viewer", "--json")) as {
    token: string;
  };
  await page.goto(`${url}/dashboard/runs`);
  await page.getByLabel("Credential").fill(token);
  await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("main").getByRole("link").first().click();
  await expect(page.getByRole("heading", { name: "Files", level: 2 })).toBeVisible();
});

test.afterAll(async () => {
  await close?.();
  site?.close();
  if (daemon?.kill("SIGTERM")) await once(daemon, "exit");
  if (dir) await rm(dir, { recursive: true, force: true });
});

const card = (name: string) => page.getByRole("group", { name, exact: true });
/** The address of a file, from its download link. */
const addressOf = async (name: string) =>
  new URL((await card(name).getByRole("link").getAttribute("href"))!, url).toString();
/** Nothing of a file ran on the dashboard's origin: read from a page of that origin. */
async function nothingRan(): Promise<void> {
  expect(await page.evaluate((mark) => localStorage.getItem(mark), MARK)).toBeNull();
  expect(await page.evaluate(() => "orreryRan" in window)).toBe(false);
}

test("the run's page shows a picture, a video, a recording and text under its policy, and starts none", async () => {
  // The deliverable, and what the agent's tool returned, which has only its type for a name.
  for (const name of ["plot.png", "image.png"]) {
    const picture = card(name).getByRole("img");
    await picture.scrollIntoViewIfNeeded();
    await expect.poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth), name).toBe(640);
    // Held to its card by the design layer, however large it is.
    const [inside, around] = [await picture.boundingBox(), await card(name).boundingBox()];
    expect(inside!.width, name).toBeLessThanOrEqual(around!.width);
  }
  for (const [name, tag] of [
    ["clip.webm", "video"],
    ["voice.wav", "audio"],
  ] as const) {
    const player = card(name).locator(tag);
    await card(name).scrollIntoViewIfNeeded();
    // In view, and nothing was fetched for it.
    expect(fetched, name).not.toContain(await addressOf(name));
    if (tag === "video") {
      await card(name).getByRole("button", { name: "Show video" }).click();
      // Its first picture, and it stands still there.
      await expect.poll(() => player.evaluate((media: HTMLVideoElement) => media.videoWidth)).toBe(640);
    }
    expect(await player.evaluate((media: HTMLMediaElement) => [media.paused, media.currentTime])).toEqual([true, 0]);
    await player.evaluate(async (media: HTMLMediaElement) => {
      media.muted = true;
      await media.play();
    });
    await expect.poll(() => player.evaluate((media: HTMLMediaElement) => media.ended), name).toBe(true);
    expect(fetched, name).toContain(await addressOf(name));
  }
  for (const [name, text] of Object.entries(TEXT_FILES)) {
    await card(name).getByRole("button", { name: "Show text" }).click();
    await expect(card(name).getByRole("region").locator("pre"), name).toHaveText(text, { useInnerText: true });
  }
  await nothingRan();
  expect(violations()).toEqual([]);

  const answer = await page.request.get(await addressOf("page.html"), { headers: { "sec-fetch-site": "same-origin" } });
  expect(answer.headers()).toMatchObject({
    "content-security-policy": FILE_CSP,
    "content-type": "application/octet-stream",
    "x-content-type-options": "nosniff",
    "content-disposition": "attachment; filename=\"page.html\"; filename*=UTF-8''page.html",
  });
});

test("an HTML or SVG file opened by its address is saved, and runs nothing", async () => {
  const run = page.url();
  for (const name of ["page.html", "drawing.svg"]) {
    const address = await addressOf(name);
    // As typed in the address bar, and as a link of the page, in this window and in a new one.
    const ways = [
      () => page.goto(address).catch(() => undefined),
      () => page.evaluate((to) => void (location.href = to), address),
      () => page.evaluate((to) => void window.open(to), address),
    ];
    for (const [i, open] of ways.entries()) {
      const before = saved().length;
      await open();
      await expect.poll(() => saved().slice(before).length, `${name} ${i}`).toBe(1);
    }
    expect(saved().filter((file) => file.endsWith(` ${name}`))).toHaveLength(ways.length);
    expect(page.url(), name).toBe(run);
    await nothingRan();
  }
});

test("nor as a picture, a frame, an object or a script of the dashboard's own page", async () => {
  const [html, svg, code] = [
    await addressOf("page.html"),
    await addressOf("drawing.svg"),
    await addressOf("code.js"),
  ] as const;
  const tried = await page.evaluate(
    async ({ html, svg, code }) => {
      const put = (tag: string, set: Record<string, string>) =>
        new Promise<string>((done) => {
          const element = document.createElement(tag);
          element.addEventListener("load", () => done("load"));
          element.addEventListener("error", () => done("error"));
          setTimeout(() => done("nothing"), 1500);
          for (const [name, value] of Object.entries(set)) element.setAttribute(name, value);
          document.body.append(element);
        });
      return {
        picture: await put("img", { src: svg }),
        script: await put("script", { src: code }),
        frames: [await put("iframe", { src: html }), await put("iframe", { src: svg })].length,
        objects: [await put("object", { data: svg }), await put("embed", { src: svg })].length,
      };
    },
    { html, svg, code },
  );
  expect(tried).toMatchObject({ picture: "error", script: "error" });
  await nothingRan();
  await page.reload();
});

test("another origin on this machine gets no byte, though it is sent the cookie", async () => {
  const [picture, html] = [await addressOf("plot.png"), await addressOf("page.html")];
  const run = page.url();
  const before = saved().length;
  const asked: Request[] = [];
  page.on("request", (request) => {
    if (request.url().startsWith(`${url}/dashboard/api/files/`)) asked.push(request);
  });
  await page.goto(`${elsewhere}/other`);
  const got = await page.evaluate(
    async ({ picture, html }) => {
      const img = new Image();
      const shown = new Promise((done) => {
        img.onload = () => done("load");
        img.onerror = () => done("error");
      });
      img.src = picture;
      document.body.append(img);
      const frame = document.createElement("iframe");
      frame.src = html;
      document.body.append(frame);
      const fetched = await fetch(html, { mode: "no-cors", credentials: "include" }).then(
        () => "read",
        () => "refused",
      );
      return { shown: await shown, width: img.naturalWidth, fetched };
    },
    { picture, html },
  );
  expect(got).toEqual({ shown: "error", width: 0, fetched: "refused" });
  // The picture, the frame and the read. What came back is the daemon's refusal, which the browser
  // withholds from another origin too.
  expect(asked).toHaveLength(3);
  for (const request of asked)
    await expect.poll(() => request.failure()?.errorText).toContain("ERR_BLOCKED_BY_RESPONSE");
  // The cookie does not keep them apart: a port makes another origin, and not another site.
  const sent = await asked.find((request) => request.resourceType() === "document")!.allHeaders();
  expect(sent.cookie).toContain("orrery-dash=");
  expect(sent["sec-fetch-site"]).toBe("same-site");
  // Followed as a link from there, the address answers the refusal, and saves nothing.
  await page.evaluate((to) => void (location.href = to), html);
  await expect(page.locator("body")).toContainText("AUTH_FORBIDDEN");
  expect(saved()).toHaveLength(before);
  // The same address, from the dashboard's own page, is the picture: it was the origin that was refused.
  await page.goto(run);
  await expect(card("plot.png").getByRole("img")).toBeVisible();
  await nothingRan();
});

test("the controls: the same HTML runs where nothing holds it, and not under a file's own policy", async () => {
  const mark = () => page.evaluate((key) => localStorage.getItem(key), MARK);
  pages.set("/held.html", { headers: { "content-security-policy": FILE_CSP }, body: HTML });
  pages.set("/held.svg", {
    headers: { "content-security-policy": FILE_CSP, "content-type": "image/svg+xml" },
    body: SVG,
  });
  for (const path of ["/held.html", "/held.svg"]) {
    await page.goto(`${elsewhere}${path}`);
    expect(await page.evaluate(() => document.querySelector("script") !== null), path).toBe(true);
    await page.goto(`${elsewhere}/other`);
    expect(await mark(), path).toBeNull();
  }
  for (const [path, body, type] of [
    ["/free.html", HTML, "text/html"],
    ["/free.svg", SVG, "image/svg+xml"],
  ] as const) {
    pages.set(path, { headers: { "content-type": type }, body });
    await page.goto(`${elsewhere}${path}`);
    await page.goto(`${elsewhere}/other`);
    expect(await mark(), path).toBe("1");
    await page.evaluate(() => localStorage.clear());
  }
});
