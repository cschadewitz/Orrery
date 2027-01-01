/**
 * Files that open while their daemon cannot be asked (#2546): which ones, how they are marked, and
 * what happens to them once it can. Real folder, real HTTP; the app's idea of the connection is the
 * test's to say.
 */
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { FileRef } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import type { FileHandle, KeptFileChecked } from "../../src/files-bridge.js";
import { AppFiles } from "../../src/main/files/app-files.js";
import type { FileCache } from "../../src/main/files/cache.js";
import { FileActions, type ActionSystem } from "../../src/main/files/file-actions.js";
import { OpenedCopies } from "../../src/main/files/opened-copies.js";
import { FakeDaemon } from "./fake-daemon.js";

const WINDOW = 3;
let dir: string;
let daemon: FakeDaemon;
let app: AppFiles;
let target: DaemonTargetSnapshot;
let authority: number | undefined;
let offline: boolean;
let methods: string[] | undefined;
let checked: [number, KeptFileChecked][];
let urls: string[];
let ref: FileRef;
const png = Buffer.from("a picture");
const errors = vi.fn();

function startApp(): void {
  const client = new DaemonClient(daemon.url);
  app = new AppFiles({
    dir,
    write: (work) => work(),
    onError: errors,
    target: () => target,
    authority: () => authority,
    client: () => client,
    methods: () => methods,
    profile: () => undefined,
    saved: () => ({ profiles: [], urls }),
    offline: () => offline,
    onChecked: (window, file) => checked.push([window, file]),
  });
  app.start();
}

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  target = { epoch: 1, url: daemon.url, source: "env", environmentOverride: false, identity: daemon.identity };
  [authority, offline, methods, checked, urls] = [1, false, daemon.methods, [], [daemon.url]];
  ref = daemon.add("plot", "image/png", png, "plot.png");
  startApp();
});
afterEach(async () => {
  await app.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
  expect(errors).not.toHaveBeenCalled();
});

type Ready = Extract<FileHandle, { state: "ready" }>;
async function open(): Promise<Ready> {
  const handle = await app.files.open(WINDOW, { ref });
  if (handle.state !== "ready") throw new Error(handle.state);
  return handle;
}
const get = (url: string) => app.files.handle({ url, method: "GET", headers: new Headers() }, WINDOW);
const kept = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));

/** Shown once over the connection, and then the host goes away. */
async function shownThenCut(): Promise<void> {
  const { url } = await open();
  expect(await (await get(url)).text()).toBe("a picture");
  app.files.release(WINDOW, url);
  await cut();
}
async function cut(): Promise<void> {
  await daemon.leave();
  offline = true;
  app.reachabilityChanged();
}
async function back(): Promise<void> {
  await daemon.comeBack();
  // Past the sockets that were cut, as the app is when it says the daemon is back.
  await vi.waitFor(() => new DaemonClient(daemon.url).hello("test"));
  offline = false;
  app.reachabilityChanged();
}

/** After a restart the workspace is not known until a daemon answers. */
async function restartUnproved(): Promise<void> {
  await app.close();
  const { identity: _, ...unproved } = target;
  methods = undefined;
  target = unproved;
  startApp();
}
function proveAnother(): void {
  target = { ...target, identity: { workspaceId: "another", instanceId: "i" } };
  methods = daemon.methods;
}

describe("with the connection cut", () => {
  it("opens a file this connection was given before, and says when that was", async () => {
    const before = Date.now();
    await shownThenCut();
    const handle = await open();
    expect(handle).toMatchObject({ name: "plot.png", mediaType: "image/png", size: png.length });
    const at = Date.parse(handle.lastChecked!);
    expect(at).toBeGreaterThanOrEqual(before);
    expect(at).toBeLessThanOrEqual(Date.now());
    const response = await get(handle.url);
    expect(response.status).toBe(200);
    expect(response.headers.get("content-security-policy")).toBe("default-src 'none'; sandbox");
    expect(await response.text()).toBe("a picture");
  });

  it("does so before the app has noticed, once the call has failed", async () => {
    const { url } = await open();
    await (await get(url)).text();
    await daemon.leave();
    expect((await open()).lastChecked).toBeDefined();
  });

  it("does so after a restart, before any daemon said who it is", async () => {
    await shownThenCut();
    await app.close();
    methods = undefined;
    target = { epoch: 1, url: daemon.url, source: "env", environmentOverride: false };
    startApp();
    const handle = await open();
    expect(handle.lastChecked).toBeDefined();
    expect(await (await get(handle.url)).text()).toBe("a picture");
  });

  it("opens nothing it was not given: another record, a file that was only described, or one changed on disk", async () => {
    await shownThenCut();
    const other = { ref: { kind: "artifact", artifactId: "other" } };
    await expect(app.files.open(WINDOW, other)).rejects.toThrow();
    await back();
    await app.files.open(WINDOW, { ref: daemon.add("described", "image/png", Buffer.from("not fetched")) });
    await cut();
    await expect(app.files.open(WINDOW, { ref: { kind: "artifact", artifactId: "described" } })).rejects.toThrow();
  });

  it("opens nothing over another connection, or the same one leading to another workspace", async () => {
    await shownThenCut();
    const same = target;
    target = { ...same, epoch: 2, identity: { workspaceId: "another", instanceId: "i" } };
    await expect(open()).rejects.toThrow();
    urls.push("http://127.0.0.1:9");
    target = { ...same, epoch: 3, url: "http://127.0.0.1:9" };
    await expect(open()).rejects.toThrow();
    target = { ...same, epoch: 4 };
    expect((await open()).lastChecked).toBeDefined();
  });

  it("opens nothing after the credential was refused or the connection removed, and has deleted it", async () => {
    await shownThenCut();
    authority = undefined;
    app.connectionChanged();
    await vi.waitFor(() => expect(kept()).toEqual([]));
    authority = 2;
    app.connectionChanged();
    await expect(open()).rejects.toThrow();

    await back();
    await shownThenCut();
    expect(kept()).toHaveLength(1);
    target = { epoch: 9, url: "", source: "bundled", environmentOverride: false };
    urls = [];
    app.connectionChanged();
    await vi.waitFor(() => expect(kept()).toEqual([]));
  });

  it("opens nothing with no space for files", async () => {
    app.setCacheBytes(0);
    await shownThenCut();
    await vi.waitFor(() => expect(kept()).toEqual([]));
    await expect(open()).rejects.toThrow();
  });
});

describe("once the connection is back", () => {
  it("asks about what it showed unasked, and says that it is still that file", async () => {
    await shownThenCut();
    const { url } = await open();
    const { stats } = daemon;
    await back();
    await vi.waitFor(() => expect(checked).toEqual([[WINDOW, { url, state: "current" }]]));
    expect(daemon.stats).toBe(stats + 1);
    expect((await get(url)).status).toBe(200);
    expect((await open()).lastChecked).toBeUndefined();
  });

  it.each([
    ["refuses it", () => daemon.files.delete("plot")],
    ["leaves it out", () => (daemon.files.get("plot")!.omitted = { reason: "protected", detail: "Kept on the host." })],
    ["has another file there", () => (daemon.files.get("plot")!.bytes = Buffer.from("another one"))],
  ])("ends it and deletes it when the daemon %s", async (_, change) => {
    await shownThenCut();
    const { url } = await open();
    expect(kept()).toHaveLength(1);
    change();
    await back();
    await vi.waitFor(() => expect(checked).toEqual([[WINDOW, { url, state: "ended" }]]));
    expect((await get(url)).status).toBe(404);
    await vi.waitFor(() => expect(kept()).toEqual([]));
    await cut();
    await expect(open()).rejects.toThrow();
  });

  describe("when the cache no longer remembers what is shown", () => {
    it("ends an old copy whose file changed, and never calls it current", async () => {
      await shownThenCut();
      const { url } = await open();
      await app.clear();
      daemon.files.get("plot")!.bytes = Buffer.from("another one");
      await back();
      await vi.waitFor(() => expect(checked).toEqual([[WINDOW, { url, state: "ended" }]]));
      expect((await get(url)).status).toBe(404);
      await vi.waitFor(() => expect(kept()).toEqual([]));
    });

    it("keeps one that is still the daemon's file", async () => {
      await shownThenCut();
      const { url } = await open();
      await app.clear();
      await back();
      await vi.waitFor(() => expect(checked).toEqual([[WINDOW, { url, state: "current" }]]));
      expect((await get(url)).status).toBe(200);
    });

    it("compares each showing by itself, not with what was remembered last", async () => {
      await shownThenCut();
      const old = (await open()).url;
      await app.clear();
      // The new file is described for somebody else first, so that is what the cache remembers.
      daemon.files.get("plot")!.bytes = Buffer.from("another one");
      await daemon.comeBack();
      await vi.waitFor(() => new DaemonClient(daemon.url).hello("test"));
      offline = false;
      const fresh = await open();
      expect(await (await get(fresh.url)).text()).toBe("another one");
      expect((await get(old)).status).toBe(404);
      expect(checked).toEqual([[WINDOW, { url: old, state: "ended" }]]);
    });
  });

  it.each(["the same file", "another file"])(
    "ends it at once when another workspace is proved there, with %s under that name",
    async (which) => {
      await shownThenCut();
      await restartUnproved();
      const { url } = await open();
      if (which === "another file") daemon.files.get("plot")!.bytes = Buffer.from("another one");
      proveAnother();
      app.connectionChanged();
      expect(checked).toEqual([[WINDOW, { url, state: "ended" }]]);
      expect((await get(url)).status).toBe(404);
      await back();
      expect(checked).toHaveLength(1);
    },
  );

  describe("for a copy made ready to drag", () => {
    let actions: FileActions;
    const drag = vi.fn();
    beforeEach(() => {
      drag.mockClear();
      const system = { downloads: () => dir, icon: () => Promise.resolve({}), drag, tell: () => undefined };
      const copies = new OpenedCopies({ dir: join(dir, "opened") });
      actions = new FileActions({ files: app.files, copies, system: system as unknown as ActionSystem });
    });
    afterEach(() => actions.close());
    const ready = async (file: { ref: FileRef } | { url: string } = { ref }) => {
      const answer = await actions.run(WINDOW, { action: "prepareDrag", file });
      if (answer.state !== "ready") throw new Error(JSON.stringify(answer));
      return { drag: answer.drag };
    };
    const left = () => readdirSync(join(dir, "opened"));

    it("keeps it when the daemon still gives the file", async () => {
      await shownThenCut();
      const copy = await ready();
      await back();
      await vi.waitFor(() => expect(checked).toHaveLength(1));
      actions.drag(WINDOW, copy);
      expect(drag).toHaveBeenCalledTimes(1);
    });

    it.each([
      ["refuses the file", () => daemon.files.delete("plot")],
      ["has another one", () => (daemon.files.get("plot")!.bytes = Buffer.from("another one"))],
    ])("ends and deletes it when the daemon %s", async (_, change) => {
      await shownThenCut();
      const copy = await ready();
      expect(left()).toHaveLength(1);
      change();
      await back();
      await vi.waitFor(() => expect(left()).toEqual([]));
      actions.drag(WINDOW, copy);
      expect(drag).not.toHaveBeenCalled();
    });

    describe("from a view that was opened while the daemon could be asked", () => {
      /** The view itself was asked about, so nothing is asked again for it. */
      async function readyFromView() {
        const { url, lastChecked } = await open();
        expect(lastChecked).toBeUndefined();
        await (await get(url)).text();
        await cut();
        return { url, copy: await ready({ url }) };
      }

      it("keeps it when the daemon still gives the file", async () => {
        const { url, copy } = await readyFromView();
        await back();
        await vi.waitFor(() => expect(checked).toHaveLength(1));
        expect((await get(url)).status).toBe(200);
        actions.drag(WINDOW, copy);
        expect(drag).toHaveBeenCalledTimes(1);
      });

      it.each([
        ["refuses the file", () => daemon.files.delete("plot")],
        ["has another one", () => (daemon.files.get("plot")!.bytes = Buffer.from("another one"))],
      ])("ends and deletes it when the daemon %s", async (_, change) => {
        const { copy } = await readyFromView();
        expect(left()).toHaveLength(1);
        change();
        await back();
        await vi.waitFor(() => expect(left()).toEqual([]));
        actions.drag(WINDOW, copy);
        expect(drag).not.toHaveBeenCalled();
      });

      it("ends and deletes it with the view", async () => {
        const { url, copy } = await readyFromView();
        app.files.release(WINDOW, url);
        await vi.waitFor(() => expect(left()).toEqual([]));
        actions.drag(WINDOW, copy);
        expect(drag).not.toHaveBeenCalled();
      });
    });

    it("ends and deletes it when another workspace is proved there, even if nobody said so", async () => {
      await shownThenCut();
      await restartUnproved();
      actions = new FileActions({
        files: app.files,
        copies: new OpenedCopies({ dir: join(dir, "opened") }),
        system: { downloads: () => dir, icon: () => Promise.resolve({}), drag, tell: () => undefined } as never,
      });
      const copy = await ready();
      proveAnother();
      actions.drag(WINDOW, copy);
      expect(drag).not.toHaveBeenCalled();
      await vi.waitFor(() => expect(left()).toEqual([]));
    });
  });

  it("gives no address for a kept file when another workspace is proved while it is checked", async () => {
    await shownThenCut();
    await restartUnproved();
    const cache = (app as unknown as { cache: FileCache }).cache;
    const real = cache.open.bind(cache);
    const opened = vi.fn();
    vi.spyOn(cache, "open").mockImplementationOnce(async (...file) => {
      const found = await real(...file);
      opened(found !== undefined);
      proveAnother();
      app.connectionChanged();
      return found;
    });
    await expect(open()).rejects.toThrow();
    expect(opened).toHaveBeenCalledExactlyOnceWith(true);
    // Nor is it held open for nobody.
    await app.clear();
    await vi.waitFor(() => expect(kept()).toEqual([]));
  });

  it("ends it when the daemon refuses the credential", async () => {
    await shownThenCut();
    const { url } = await open();
    authority = undefined;
    app.connectionChanged();
    expect(checked).toEqual([[WINDOW, { url, state: "ended" }]]);
    expect((await get(url)).status).toBe(404);
    await vi.waitFor(() => expect(kept()).toEqual([]));
  });

  it("deletes a file the daemon refuses when it is opened again", async () => {
    await shownThenCut();
    await back();
    daemon.files.delete("plot");
    await expect(open()).rejects.toThrow();
    await vi.waitFor(() => expect(kept()).toEqual([]));
  });

  it("asks nothing about one that was let go", async () => {
    await shownThenCut();
    app.files.release(WINDOW, (await open()).url);
    const { stats } = daemon;
    await back();
    // It would be asked about at once: ten answers later it was not.
    for (let i = 0; i < 10; i += 1) await new DaemonClient(daemon.url).hello("test");
    expect(daemon.stats).toBe(stats);
    expect(checked).toEqual([]);
  });
});
