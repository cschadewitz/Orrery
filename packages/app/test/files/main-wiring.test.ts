/**
 * The `remote-files` flag in the real main process module and the real preload (#2537): on, the
 * page gets `files`; off, neither the scheme nor the bridge exists. Either way, a folder of kept
 * files loses those of a connection whose trust is withdrawn.
 */
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import type { ConnectionProfile } from "@orrery/protocol/remote-access";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { OrreryBridge } from "../../src/bridge.js";

const shell = vi.hoisted(() => ({
  directory: "",
  events: undefined as unknown as import("node:events").EventEmitter,
  handlers: new Map<string, (...args: unknown[]) => unknown>(),
  schemes: vi.fn(),
  picked: "",
}));

vi.mock("electron", async () => {
  const { EventEmitter } = await import("node:events");
  shell.events = new EventEmitter();
  return {
    safeStorage: { isEncryptionAvailable: () => false },
    app: {
      getPath: () => shell.directory,
      requestSingleInstanceLock: () => true,
      getVersion: () => "0.6.0",
      whenReady: () => new Promise(() => {}),
      on: vi.fn(),
    },
    BrowserWindow: { getAllWindows: () => [], fromWebContents: () => null },
    ipcMain: Object.assign(shell.events, {
      // As Electron does: the app does not start with two.
      handle: (channel: string, handler: (...args: unknown[]) => unknown) => {
        if (shell.handlers.has(channel)) throw new Error(`Attempted to register a second handler for '${channel}'`);
        shell.handlers.set(channel, handler);
      },
    }),
    nativeTheme: { on: vi.fn() },
    protocol: { registerSchemesAsPrivileged: shell.schemes },
    session: {},
    dialog: { showOpenDialog: () => Promise.resolve({ canceled: false, filePaths: [shell.picked] }) },
    Menu: {},
    Notification: {},
  };
});
vi.mock("../../src/main/update-driver.js", () => ({ updateDriver: () => undefined }));

afterEach(async () => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  vi.resetModules();
  shell.events.removeAllListeners();
  shell.handlers.clear();
  shell.events.removeAllListeners();
  shell.schemes.mockClear();
  await rm(shell.directory, { recursive: true, force: true });
});

/** Main, and the bridge the preload exposes on top of it. */
async function start(flags: string, prepare?: () => Promise<unknown>) {
  shell.directory = await mkdtemp(join(tmpdir(), "orrery-files-wiring-"));
  await prepare?.();
  vi.stubEnv("ORRERY_INCUBATING", flags);
  vi.stubEnv("ORRERY_DAEMON_URL", "http://127.0.0.1:9");
  await import("../../src/main/index.js");
  const invoke = vi.fn((channel: string, ...args: unknown[]) => {
    const mainFrame = {};
    return Promise.resolve(
      shell.handlers.get(channel)!({ sender: { id: 7, mainFrame }, senderFrame: mainFrame }, ...args),
    );
  });
  const send = vi.fn();
  let bridge!: OrreryBridge;
  const electron = {
    contextBridge: { exposeInMainWorld: (_name: string, value: OrreryBridge) => (bridge = value) },
    ipcRenderer: {
      sendSync: (channel: string) => {
        const event = { returnValue: undefined as unknown };
        shell.events.emit(channel, event);
        return event.returnValue;
      },
      send,
      invoke,
      on: vi.fn(),
      off: vi.fn(),
    },
  };
  const source = await readFile(new URL("../../src/preload/index.cts", import.meta.url), "utf8");
  runInNewContext(transformSync(source, { loader: "ts", format: "cjs" }).code, {
    require: () => electron,
    exports: {},
    process: { platform: "linux" },
    ArrayBuffer,
    Uint8Array,
    Promise,
  });
  return { bridge, invoke, send };
}

it("offers nothing with the flag off", async () => {
  const { bridge } = await start("");
  expect(bridge).not.toHaveProperty("files");
  expect(shell.schemes).not.toHaveBeenCalled();
  expect([...shell.handlers.keys()].filter((channel) => channel.startsWith("orrery:files."))).toEqual([]);
  expect(existsSync(join(shell.directory, "remote-files"))).toBe(false);
});

it("offers files with the flag on, and ignores an address it does not know", async () => {
  const { bridge, invoke } = await start("remote-files");
  expect(shell.schemes).toHaveBeenCalledTimes(1);
  expect(Object.keys(bridge.files!).sort()).toEqual([
    "actions",
    "list",
    "newer",
    "open",
    "release",
    "text",
    "workspaces",
  ]);
  const release = { url: "orrery-file://file/unknown" };
  await expect(bridge.files!.release(release)).resolves.toEqual({ ok: true, result: null });
  await expect(bridge.files!.release({ url: 5 as unknown as string })).resolves.toEqual({ ok: true, result: null });
  expect(invoke.mock.calls[0]!.slice(0, 2)).toEqual(["orrery:files.release", release]);
  expect(shell.handlers.has("orrery:files.open")).toBe(true);
  // Keeping a file current (#2545) goes the same way, and an address nobody has is an answer in words.
  for (const name of ["newer", "text"] as const) {
    await expect(bridge.files![name]!(release)).resolves.toMatchObject({
      ok: false,
      error: { code: "AGENT_TRANSPORT" },
    });
    await expect(bridge.files![name]!({ ...release, path: "/etc/passwd" } as never)).resolves.toMatchObject({
      ok: false,
      error: { message: "Not a request for a file" },
    });
  }
  // The actions (#2542) reach the main process too, and one without a file is answered in words.
  const save = { action: "save", file: { path: "/etc/passwd" } } as never;
  await expect(bridge.files!.actions!.run(save)).resolves.toEqual({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Not a request for a file" },
  });
  // And so do the list of a run's files and saving them all (#2544).
  expect(shell.handlers.has("orrery:files.list")).toBe(true);
  await expect(bridge.files!.actions!.saveAll({ runId: "" })).resolves.toMatchObject({ ok: false });
});

describe("the files kept on this computer (#2546)", () => {
  it("are not spoken of with the flag off, and the setting changes nothing", async () => {
    const { bridge } = await start("");
    expect(bridge).not.toHaveProperty("keptFiles");
    expect([...shell.handlers.keys()].filter((channel) => channel.startsWith("orrery:keptFiles."))).toEqual([]);
    expect(shell.events.listenerCount("orrery:keptFiles.showing")).toBe(0);
    expect(bridge.preferences.read()).not.toHaveProperty("files");
    expect(await bridge.preferences.write({ files: { cacheBytes: 0 } })).toMatchObject({ ok: true });
    expect(await readdir(shell.directory)).not.toContain("remote-files");
  });

  it("can be counted and cleared with the flag on, and the page says which run it shows", async () => {
    const { bridge, send } = await start("remote-files");
    expect(Object.keys(bridge.keptFiles!).sort()).toEqual(["clear", "onChecked", "showing", "used"]);
    await expect(bridge.keptFiles!.used()).resolves.toEqual({ ok: true, result: 0 });
    await expect(bridge.keptFiles!.clear()).resolves.toEqual({ ok: true, result: 0 });
    bridge.keptFiles!.showing("run-1");
    expect(send.mock.calls.at(-1)).toEqual(["orrery:keptFiles.showing", "run-1"]);
    // Whatever arrives there, and from a page that is going away: nothing is thrown in main.
    const mainFrame = {};
    for (const runId of ["run-1", null, 5, undefined, "x".repeat(1000)])
      for (const senderFrame of [mainFrame, null])
        shell.events.emit("orrery:keptFiles.showing", { sender: { id: 7, mainFrame }, senderFrame }, runId);
  });
});

describe.each([
  ["off", ""],
  ["on", "remote-files"],
])("with the flag %s, files kept earlier", (_, flags) => {
  const DAEMON = "http://127.0.0.1:9";
  const folder = () => join(shell.directory, "remote-files");

  /** The app with a saved SSH profile and three kept files: the profile's, the URL's, and one of both. */
  async function withKeptFiles() {
    const { invoke } = await start(flags, () => mkdir(folder()));
    const { AppFiles } = await import("../../src/main/files/app-files.js");
    const { profileHolder, urlHolder } = await import("../../src/main/files/holders.js");
    const { writeIndex } = await import("../../src/main/files/cache-index.js");
    const changed = vi.spyOn(AppFiles.prototype, "savedChanged");
    const input = { name: "Build", destination: "build.invalid", remotePort: 7717 };
    const saved = (await invoke("orrery:profiles.save", input)) as { ok: true; value: ConnectionProfile };
    expect(saved).toMatchObject({ ok: true });
    const profile = saved.value;
    const holders = { profile: [profileHolder(profile)], url: [urlHolder(DAEMON)] };
    const files = new Map<string, { size: number; used: number; holders: Set<string> }>();
    const keep = async (text: string, held: string[]) => {
      const hash = createHash("sha256").update(text).digest("hex");
      await writeFile(join(folder(), hash), text);
      files.set(hash, { size: text.length, used: 1, holders: new Set(held) });
      return () => existsSync(join(folder(), hash));
    };
    const kept = {
      profile: await keep("the profile's", holders.profile),
      url: await keep("the URL's", holders.url),
      both: await keep("of both", [...holders.profile, ...holders.url]),
    };
    await writeIndex(folder(), "0".repeat(32), { clock: 1, runs: [], files, remembered: new Map() });
    // Electron never becomes ready here, so the app's own files are started by hand.
    const app = changed.mock.contexts[0] as InstanceType<typeof AppFiles>;
    app.start();
    return { invoke, app, profile, there: () => Object.entries(kept).flatMap(([name, on]) => (on() ? [name] : [])) };
  }

  it("go when the host key of their profile is reset, and stay where another connection holds them", async () => {
    const { invoke, app, profile, there } = await withKeptFiles();
    expect(there()).toEqual(["profile", "url", "both"]);
    expect(await invoke("orrery:profiles.forgetHostKey", profile.id)).toMatchObject({ ok: true });
    await vi.waitFor(() => expect(there()).toEqual(["url", "both"]));
    await app.close();
  });

  it("go when their connection's credential is taken back", async () => {
    const { invoke, app, profile, there } = await withKeptFiles();
    expect(await invoke("orrery:profiles.useAutomaticSignIn", profile.id)).toMatchObject({ ok: true });
    await vi.waitFor(() => expect(there()).toEqual(["url", "both"]));
    app.forgetUrl(DAEMON);
    await vi.waitFor(() => expect(there()).toEqual([]));
    await app.close();
  });
});

describe("files kept for a saved HTTPS connection", () => {
  const OLD = "https://old.invalid";
  const NEW = "https://new.invalid";

  /** The app with a saved connection, and one kept file that only it holds. */
  async function withKeptFile() {
    const { invoke } = await start("remote-files,docker-images", () => mkdir(join(shell.directory, "remote-files")));
    const { AppFiles } = await import("../../src/main/files/app-files.js");
    const { urlHolder } = await import("../../src/main/files/holders.js");
    const { writeIndex } = await import("../../src/main/files/cache-index.js");
    const { HttpsConnections } = await import("../../src/main/https-connections.js");
    const changed = vi.spyOn(AppFiles.prototype, "savedChanged");
    const saved = (await invoke("orrery:https.save", { name: "Home", url: OLD })) as {
      ok: true;
      value: { id: string; url: string };
    };
    expect(saved).toMatchObject({ ok: true });
    const hash = createHash("sha256").update("kept").digest("hex");
    const file = join(shell.directory, "remote-files", hash);
    await writeFile(file, "kept");
    const files = new Map([[hash, { size: 4, used: 1, holders: new Set([urlHolder(saved.value.url)]) }]]);
    await writeIndex(join(shell.directory, "remote-files"), "0".repeat(32), {
      clock: 1,
      runs: [],
      files,
      remembered: new Map(),
    });
    const app = changed.mock.contexts[0] as InstanceType<typeof AppFiles>;
    app.start();
    return { invoke, app, view: saved.value, HttpsConnections, there: () => existsSync(file) };
  }

  it("stay when it is only renamed", async () => {
    const { invoke, app, view, there } = await withKeptFile();
    await expect(invoke("orrery:https.save", { id: view.id, name: "Work", url: OLD })).resolves.toMatchObject({
      ok: true,
    });
    await app.close();
    expect(there()).toBe(true);
  });

  it.each([
    ["it moves to another URL", "orrery:https.save", (id: string) => ({ id, name: "Home", url: NEW })],
    ["it is removed", "orrery:https.remove", (id: string) => id],
    ["its credential is forgotten", "orrery:https.forgetCredential", (id: string) => id],
  ])("go when %s", async (_, channel, params) => {
    const { invoke, app, view, there } = await withKeptFile();
    expect(there()).toBe(true);
    await expect(invoke(channel, params(view.id))).resolves.toMatchObject({ ok: true });
    await vi.waitFor(() => expect(there()).toBe(false));
    await app.close();
  });

  it("go when another credential is imported, and stay when the import is refused", async () => {
    const { invoke, app, view, HttpsConnections, there } = await withKeptFile();
    shell.picked = join(shell.directory, "credential");
    await writeFile(shell.picked, "a stand-in, never read as a credential");
    // There is no keychain here, so what the import itself does is stood in for.
    const sealed = vi.spyOn(HttpsConnections.prototype, "importCredential");
    sealed.mockRejectedValueOnce(new Error("refused"));
    await expect(invoke("orrery:https.importCredential", view.id)).resolves.toMatchObject({ ok: false });
    expect(there()).toBe(true);
    sealed.mockResolvedValueOnce(view as never);
    await expect(invoke("orrery:https.importCredential", view.id)).resolves.toMatchObject({ ok: true });
    await vi.waitFor(() => expect(there()).toBe(false));
    await app.close();
  });
});
