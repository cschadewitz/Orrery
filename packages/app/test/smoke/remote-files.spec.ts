/**
 * Files of a run in the real window (#2537): the built app with the `remote-files` flag on, a
 * picture and a video from a small daemon, over a direct URL and over an SSH profile's streams.
 *
 * What is stood in for: the daemon (`test/files/fake-daemon.ts`, the protocol's shapes over real
 * HTTP), the `ssh` program (`test/files/stand-in-ssh.ts`), and the OS keychain, which Playwright's
 * own switches turn off (`test/layout/keyring-store.cjs`). The page, its content policy, the
 * preload, the main process, the credential store and both transports are the app's own.
 *
 * Prerequisite: `pnpm run build`. The test puts the elements into the page itself: what the artifact
 * panel shows, from a real daemon, is `remote-files-daemon.spec.ts`.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { test, expect, _electron as electron, type ElectronApplication, type Page } from "@playwright/test";
import { FILE_PIECE_MAX_BYTES as PIECE, type FileRef } from "@orrery/protocol";
import type { OrreryBridge } from "../../src/bridge.js";
import { FakeDaemon } from "../files/fake-daemon.js";
import { noisePng } from "../files/media.js";
import { standInSsh } from "../files/stand-in-ssh.js";
import { encodeVideo } from "./encode-video.js";

const appDir = resolve(fileURLToPath(new URL("../../", import.meta.url)));
/** Same local-only opt-out as `app-shell.spec.ts`; CI never sets it. */
const osSandboxArgs = process.env.ORRERY_SMOKE_NO_SANDBOX ? ["--no-sandbox"] : [];
const TOKEN = "orrery_remote_files_0123456789abcdef";
/** Long enough that what Chromium reads ahead while playing (about 10 MiB) is far from the end. */
const SECONDS = 80;
type OrreryWindow = Window & { orrery: OrreryBridge };

test.describe.configure({ mode: "serial" });

let dir: string;
let daemon: FakeDaemon;
let app: ElectronApplication;
let page: Page;
let ssh: { bin: string; log: string };
let picture: FileRef;
let video: FileRef;
let lastPiece: number;

const cached = () => {
  const folder = join(dir, "profile", "remote-files");
  return existsSync(folder) ? readdirSync(folder).filter((name) => /^[0-9a-f]{64}$/.test(name)) : [];
};

test.beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-remote-files-"));
  daemon = await FakeDaemon.start();
  daemon.token = TOKEN;
  const tokenFile = join(dir, "daemon.token");
  writeFileSync(tokenFile, `${TOKEN}\n`, { mode: 0o600 });
  ssh = standInSsh(dir);

  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env))
    if (value !== undefined && key !== "ELECTRON_RUN_AS_NODE" && !key.startsWith("ORRERY_")) env[key] = value;
  Object.assign(env, {
    HOME: dir,
    PATH: `${ssh.bin}:${process.env.PATH}`,
    ORRERY_INCUBATING: "remote-files",
    ORRERY_DAEMON_TOKEN_FILE: tokenFile,
  });
  app = await electron.launch({
    args: [...osSandboxArgs, `--user-data-dir=${join(dir, "profile")}`, appDir],
    env,
  });
  page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  // In this process only: a cipher in place of the keychain, and the file the person would pick.
  await app.evaluate(({ dialog, safeStorage }, picked) => {
    const turn = (bytes: Buffer) => Buffer.from(bytes.map((byte) => byte ^ 0x5a));
    // `v11` is how Chromium marks what a keyring's key sealed; the credential store checks it.
    const seal = (value: string) => Buffer.concat([Buffer.from("v11"), turn(Buffer.from(value))]);
    const open = (sealed: Buffer) => turn(sealed.subarray(3)).toString();
    Object.assign(safeStorage, {
      getSelectedStorageBackend: () => "gnome_libsecret",
      isEncryptionAvailable: () => true,
      isAsyncEncryptionAvailable: () => Promise.resolve(true),
      encryptString: seal,
      decryptString: open,
      encryptStringAsync: (value: string) => Promise.resolve(seal(value)),
      decryptStringAsync: (sealed: Buffer) => Promise.resolve({ result: open(sealed), shouldReEncrypt: false }),
    });
    dialog.showOpenDialog = () => Promise.resolve({ canceled: false, filePaths: [picked] });
  }, tokenFile);

  const [png, movie] = [noisePng(300, 200), await encodeVideo(page, SECONDS)];
  picture = daemon.add("picture", "image/png", png, "plot.png");
  video = daemon.add("video", "video/webm", movie, "demo.webm");
  lastPiece = Math.floor((movie.length - 1) / PIECE);
  expect(lastPiece, "the video is long enough to have a middle").toBeGreaterThan(40);
});

test.afterAll(async () => {
  await app?.close();
  await daemon?.stop();
  if (dir) await rm(dir, { recursive: true, force: true });
});

async function connect(target: string | { profile: string }): Promise<void> {
  const answer = await page.evaluate(
    (to) => (window as unknown as OrreryWindow).orrery.daemonConnection!.connect(to),
    target,
  );
  expect(answer).toEqual({ ok: true });
  // `open` needs the handshake, which follows the connection.
  await expect
    .poll(() => page.evaluate(() => (window as unknown as OrreryWindow).orrery.connection.read().state))
    .toBe("live");
}

async function open(ref: FileRef, from = page): Promise<string> {
  const answer = await from.evaluate((ref) => (window as unknown as OrreryWindow).orrery.files!.open({ ref }), ref);
  if (!answer.ok || answer.result.state !== "ready") throw new Error(JSON.stringify(answer));
  expect(answer.result.url).not.toContain(String(daemon.port));
  return answer.result.url;
}

/** Puts one element over the app and answers "ready" or "error", whichever the element says first. */
function show(kind: "img" | "video", url: string, from = page): Promise<string> {
  return from.evaluate(
    ({ kind, url }) =>
      new Promise<string>((done) => {
        document.querySelector("#remote-file")?.remove();
        const element = document.createElement(kind);
        element.id = "remote-file";
        Object.assign(element.style, { position: "fixed", inset: "0", width: "320px", zIndex: "2147483647" });
        element.addEventListener(kind === "img" ? "load" : "canplay", () => done("ready"), { once: true });
        element.addEventListener("error", () => done("error"), { once: true });
        if (element instanceof HTMLVideoElement) element.muted = true;
        element.src = url;
        document.body.append(element);
      }),
    { kind, url },
  );
}

/** The colour in the middle of the element, as the window shows it. */
async function colour(): Promise<{ red: number; blue: number }> {
  return app.evaluate(async ({ BrowserWindow }) => {
    const window = BrowserWindow.getAllWindows()[0]!;
    const shot = await window.webContents.capturePage({ x: 150, y: 80, width: 20, height: 20 });
    const [blue, , red] = shot.toBitmap();
    return { red: red!, blue: blue! };
  });
}

const seek = (seconds: number) =>
  page.evaluate(
    (to) =>
      new Promise<void>((done) => {
        const video = document.querySelector<HTMLVideoElement>("video#remote-file")!;
        video.addEventListener("seeked", () => done(), { once: true });
        video.currentTime = to;
      }),
    seconds,
  );

/** The picture and the video, shown, played and sought in, over whatever the app is connected to. */
async function showBoth(): Promise<void> {
  expect(await show("img", await open(picture))).toBe("ready");
  expect(
    await page.evaluate(() => {
      const { naturalWidth, naturalHeight } = document.querySelector<HTMLImageElement>("img#remote-file")!;
      return [naturalWidth, naturalHeight];
    }),
  ).toEqual([300, 200]);

  daemon.asked.length = 0;
  const url = await open(video);
  expect(await show("video", url)).toBe("ready");
  await page.evaluate(() => document.querySelector<HTMLVideoElement>("video#remote-file")!.play());
  await expect.poll(async () => (await colour()).red).toBeGreaterThan(150);
  expect(await page.evaluate(() => document.querySelector<HTMLVideoElement>("video#remote-file")!.duration)).toBe(
    SECONDS,
  );
  await page.evaluate(() => document.querySelector<HTMLVideoElement>("video#remote-file")!.pause());

  await seek(SECONDS - 2);
  await expect.poll(async () => (await colour()).blue).toBeGreaterThan(150);
  // Played to its end from there.
  await page.evaluate(
    () =>
      new Promise((done) => {
        const video = document.querySelector<HTMLVideoElement>("video#remote-file")!;
        video.addEventListener("ended", done, { once: true });
        void video.play();
      }),
  );
  const pieces = [...new Set(daemon.asked.map((offset) => offset / PIECE))].sort((a, b) => a - b);
  await test.info().attach("pieces-asked-for", {
    body: `${pieces.join(" ")} of 0..${lastPiece}`,
    contentType: "text/plain",
  });
  expect(daemon.asked).toHaveLength(pieces.length);
  expect(pieces).toContain(lastPiece);
  const third = Math.floor(lastPiece / 3);
  expect(pieces.filter((piece) => piece >= third && piece <= lastPiece - third)).toEqual([]);
}

test("shows a picture and a video over a direct URL, and jumps to the end without the middle", async () => {
  await connect(daemon.url);
  await showBoth();
});

test("gives the page nothing for an address it made up, and no way to read one it was given", async () => {
  const url = await open(picture);
  expect(await show("img", `orrery-file://file/${"A".repeat(43)}`)).toBe("error");
  expect(await show("video", "orrery-file://file/video")).toBe("error");
  expect(
    await page.evaluate(
      (url) =>
        fetch(url).then(
          () => "read",
          () => "refused",
        ),
      url,
    ),
  ).toBe("refused");
  expect(await show("img", url)).toBe("ready");
  expect(
    await page.evaluate(() => {
      const canvas = document.createElement("canvas").getContext("2d")!;
      canvas.drawImage(document.querySelector<HTMLImageElement>("img#remote-file")!, 0, 0);
      try {
        canvas.getImageData(0, 0, 1, 1);
        return "read";
      } catch {
        return "refused";
      }
    }),
  ).toBe("refused");
});

test("answers an address only in the window it was given to, and not after that window left its page", async () => {
  const url = await open(picture);
  const opened = app.waitForEvent("window");
  await app.evaluate(({ BrowserWindow }) => {
    const [first] = BrowserWindow.getAllWindows();
    const second = new BrowserWindow({ show: false, webPreferences: { sandbox: true, contextIsolation: true } });
    void second.loadURL(first!.webContents.getURL());
  });
  const other = await opened;
  await other.waitForLoadState("domcontentloaded");
  expect(await show("img", url, other)).toBe("error");
  await other.close();
  expect(await show("img", url)).toBe("ready");

  await page.reload();
  await page.waitForLoadState("domcontentloaded");
  expect(await show("img", url)).toBe("error");
  expect(await show("img", await open(picture))).toBe("ready");
});

test("shows an error for a file that is not the one described, and keeps nothing of it", async () => {
  const [png, large] = [noisePng(100, 100), noisePng(1500, 1500)];
  daemon.tamper = (offset, piece) => {
    const wrong = Buffer.from(piece);
    if (offset === 0) wrong[wrong.length - 20]! ^= 0xff;
    return wrong;
  };
  const kept = cached();
  try {
    expect(await show("img", await open(daemon.add("wrong", "image/png", png)))).toBe("error");
    // Too large to be checked first: shown as it arrives, and an error once the hash is known.
    expect(large.length).toBeGreaterThan(5 * PIECE);
    expect(await show("img", await open(daemon.add("wrong-large", "image/png", large)))).toBe("error");
  } finally {
    daemon.tamper = () => undefined;
  }
  expect(cached()).toEqual(kept);
  for (const bytes of [png, large]) expect(kept).not.toContain(createHash("sha256").update(bytes).digest("hex"));
});

test("shows both over an SSH profile, and the direct connection's address stops working", async () => {
  // Never shown: an image the page has loaded is in its own memory, and is not asked for again.
  const direct = await open(picture);
  expect(readFileSync(ssh.log, "utf8")).toBe("");
  const profile = await page.evaluate(async (remotePort) => {
    const profiles = (window as unknown as OrreryWindow).orrery.daemonConnection!.profiles!;
    const saved = await profiles.save({ name: "Build server", destination: "tester@build.invalid", remotePort });
    if (!saved.ok) throw new Error(saved.message);
    const imported = await profiles.importCredential(saved.value.id);
    if (!imported.ok) throw new Error(imported.message);
    return saved.value.id;
  }, daemon.port);
  await connect({ profile });
  expect(await show("img", direct)).toBe("error");
  await showBoth();
  const target = await page.evaluate(() => (window as unknown as OrreryWindow).orrery.daemonConnection!.read());
  expect(target.profile?.id).toBe(profile);
  const streams = readFileSync(ssh.log, "utf8").trim().split("\n");
  expect(streams.length, "one ssh for each connection the calls used").toBeGreaterThan(3);
  expect(new Set(streams)).toEqual(new Set([`127.0.0.1:${daemon.port}`]));
});

test("answers other calls while a large file loads, and resumes a file whose connection was cut", async () => {
  let release = () => {};
  const gate = new Promise<void>((done) => (release = done));
  const bytes = noisePng(1700, 1700);
  const ref = daemon.add("large", "image/png", bytes);
  daemon.asked.length = 0;
  daemon.beforePiece = () => gate;
  let cuts = 0;
  daemon.cut = (offset) => offset === 2 * PIECE && cuts++ === 0;
  const loading = show("img", await open(ref));
  await expect.poll(() => daemon.busy).toBe(3);
  for (let i = 0; i < 5; i += 1) {
    const hello = await page.evaluate(() => (window as unknown as OrreryWindow).orrery.hello());
    expect(hello.ok).toBe(true);
  }
  expect(daemon.busy, "the file is still loading").toBe(3);
  release();
  expect(await loading).toBe("ready");
  daemon.beforePiece = () => undefined;
  expect(cuts).toBe(2);
  const count = Math.ceil(bytes.length / PIECE);
  expect(daemon.asked.map((offset) => offset / PIECE).sort((a, b) => a - b)).toEqual(
    [...Array.from({ length: count }, (_, index) => index), 2].sort((a, b) => a - b),
  );
  await expect.poll(cached).toContain(createHash("sha256").update(bytes).digest("hex"));
});

test("shows a slow save with its bytes, and a cancelled one leaves no file", async () => {
  const downloads = join(dir, "their-downloads");
  mkdirSync(downloads);
  await app.evaluate(({ app }, downloads) => app.setPath("downloads", downloads), downloads);
  const bytes = noisePng(1700, 1700);
  const ref = daemon.add("slow", "image/png", bytes, "slow.png");
  const save = () =>
    page.evaluate(
      (ref) => (window as unknown as OrreryWindow).orrery.files!.actions!.run({ action: "save", file: { ref } }),
      ref,
    );
  let release = () => {};
  const gate = new Promise<void>((done) => (release = done));
  daemon.beforePiece = (offset) => (offset < 2 * PIECE ? undefined : gate);
  const cancelled = save();
  const cell = page.getByRole("group", { name: "Files" });
  await expect(cell).toContainText("Saving slow.png");
  // Two pieces are here, and that is what it says.
  await expect(cell).toContainText(`${((2 * PIECE) / 1e6).toFixed(1)} MB of ${(bytes.length / 1e6).toFixed(1)} MB`);
  await cell.getByRole("button", { name: "Cancel: Saving slow.png" }).click();
  expect(await cancelled).toEqual({ ok: true, result: { state: "cancelled" } });
  await expect(cell).toBeEmpty();
  expect(readdirSync(downloads)).toEqual([]);

  release();
  daemon.beforePiece = () => undefined;
  expect(await save()).toMatchObject({ ok: true, result: { state: "saved", name: "slow.png" } });
  expect(readdirSync(downloads)).toEqual(["slow.png"]);
  expect(readFileSync(join(downloads, "slow.png")).equals(bytes)).toBe(true);
});
