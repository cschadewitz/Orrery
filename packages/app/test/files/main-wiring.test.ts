/**
 * The `remote-files` flag in the real main process module and the real preload (#2537): on, the
 * page gets `files`; off, neither the scheme nor the bridge exists.
 */
import { mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { OrreryBridge } from "../../src/bridge.js";

const shell = vi.hoisted(() => ({
  directory: "",
  events: undefined as unknown as import("node:events").EventEmitter,
  handlers: new Map<string, (...args: unknown[]) => unknown>(),
  schemes: vi.fn(),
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
    BrowserWindow: { getAllWindows: () => [] },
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
    dialog: {},
    Menu: {},
    Notification: {},
  };
});
vi.mock("../../src/main/update-driver.js", () => ({ updateDriver: () => undefined }));

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.resetModules();
  shell.handlers.clear();
  shell.events.removeAllListeners();
  shell.schemes.mockClear();
  await rm(shell.directory, { recursive: true, force: true });
});

/** Main, and the bridge the preload exposes on top of it. */
async function start(flags: string) {
  shell.directory = await mkdtemp(join(tmpdir(), "orrery-files-wiring-"));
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
