/**
 * The `remote-files` flag in the real main process module and the real preload (#2537): on, the
 * page gets `files`; off, neither the scheme nor the bridge exists.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { afterEach, expect, it, vi } from "vitest";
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
      handle: (channel: string, handler: (...args: unknown[]) => unknown) => shell.handlers.set(channel, handler),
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
  let bridge!: OrreryBridge;
  const electron = {
    contextBridge: { exposeInMainWorld: (_name: string, value: OrreryBridge) => (bridge = value) },
    ipcRenderer: {
      sendSync: (channel: string) => {
        const event = { returnValue: undefined as unknown };
        shell.events.emit(channel, event);
        return event.returnValue;
      },
      send: vi.fn(),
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
  return { bridge, invoke };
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
  expect(Object.keys(bridge.files!).sort()).toEqual(["actions", "open", "release"]);
  const release = { url: "orrery-file://file/unknown" };
  await expect(bridge.files!.release(release)).resolves.toEqual({ ok: true, result: null });
  await expect(bridge.files!.release({ url: 5 as unknown as string })).resolves.toEqual({ ok: true, result: null });
  expect(invoke.mock.calls[0]!.slice(0, 2)).toEqual(["orrery:files.release", release]);
  expect(shell.handlers.has("orrery:files.open")).toBe(true);
  // The actions (#2542) reach the main process too, and one without a file is answered in words.
  const save = { action: "save", file: { path: "/etc/passwd" } } as never;
  await expect(bridge.files!.actions!.run(save)).resolves.toEqual({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Not a request for a file" },
  });
});
