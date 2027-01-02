/**
 * What is fetched before anybody asks (#2546): for which runs, which files and how much, and that
 * nothing waits for it. Real folder and real HTTP, over a handed-out stream for each connection, as
 * an SSH profile's calls are, so a test can count the sockets.
 */
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE, type DaemonNotification, type FileRef } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { DaemonClient } from "../../src/client/daemon-client.js";
import { streamTransport, type StreamTransport } from "../../src/client/stream-transport.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { AHEAD_FILE_MAX_BYTES, AHEAD_RUN_MAX_BYTES, FetchAhead } from "../../src/main/files/ahead.js";
import { AppFiles, type AppFilesDeps } from "../../src/main/files/app-files.js";
import { FakeDaemon, sha256, wholePieces } from "./fake-daemon.js";

const WINDOW = 3;
const ME = "me";
let dir: string;
let daemon: FakeDaemon;
let transport: StreamTransport;
/** How many connections the transport opened. It holds at most eight at once. */
let streams: number;
let client: DaemonClient;
let app: AppFiles;
let target: DaemonTargetSnapshot;
let offline: boolean;
let battery: boolean;
const errors = vi.fn();

const deps = (): AppFilesDeps => ({
  dir,
  write: (work) => work(),
  onError: errors,
  target: () => target,
  authority: () => 1,
  client: () => client,
  methods: () => daemon.methods,
  profile: () => undefined,
  saved: () => ({ profiles: [], urls: [daemon.url] }),
  offline: () => offline,
  onBattery: () => battery,
  pace: wholePieces,
});
beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  daemon.principal = ME;
  daemon.methods = [...daemon.methods, "runs.list", "artifacts.list"];
  streams = 0;
  transport = streamTransport(() => {
    streams += 1;
    return connect(daemon.port, "127.0.0.1");
  });
  // Nothing listens there: only the transport reaches the daemon.
  client = new DaemonClient("http://127.0.0.1:9", transport.fetch);
  target = { epoch: 1, url: daemon.url, source: "env", environmentOverride: false, identity: daemon.identity };
  [offline, battery] = [false, false];
  app = new AppFiles(deps());
  app.start();
});
afterEach(async () => {
  vi.useRealTimers();
  await app.close();
  transport.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
  expect(errors).not.toHaveBeenCalled();
});

const tell = (method: string, params: object) =>
  app.notified({ method, params: { subscriptionId: "s", seq: 1, at: AT, ...params } } as unknown as DaemonNotification);
const AT = "2026-01-05T00:00:00.000Z";
const finished = (runId: string, event = "run.completed") => tell("run.changed", { runId, status: "succeeded", event });
/** A run this connection's principal started. */
const mine = (id: string, extra: object = {}) => daemon.runs.set(id, { startedBy: { principalId: ME }, ...extra });
const kept = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));
const holds = (...contents: Buffer[]) =>
  vi.waitFor(() => expect(kept().sort()).toEqual(contents.map(sha256).sort()), { timeout: 5000 });
/** For what should not happen: the daemon answers ten calls one after another, and a fetch starts at once. */
async function quiet(): Promise<void> {
  for (let i = 0; i < 10; i += 1) await client.hello("test");
}
const asked = () => daemon.calls.filter((method) => method !== "hello");
const png = (text: string) => Buffer.from(text);

async function show(ref: FileRef): Promise<string> {
  const handle = await app.files.open(WINDOW, { ref });
  if (handle.state !== "ready") throw new Error(handle.state);
  const response = await app.files.handle({ url: handle.url, method: "GET", headers: new Headers() }, WINDOW);
  const text = await response.text();
  app.files.release(WINDOW, handle.url);
  return text;
}

describe("a run that finished", () => {
  it("has its pictures here: they open with the connection cut", async () => {
    mine("r");
    const plot = daemon.addTo("r", "plot", "image/png", png("a plot"));
    tell("agent.update", { runId: "r", updates: [{ media: [{ id: "m1", size: 6, mediaType: "image/png" }] }] });
    daemon.files.set("r/m1", { name: "shot.png", mediaType: "image/png", bytes: png("a shot") });
    await quiet();
    expect(asked()).toEqual([]);

    finished("r");
    await holds(png("a plot"), png("a shot"));
    await daemon.leave();
    offline = true;
    app.reachabilityChanged();
    // Cut within a moment of its last byte, before it was noted whose it is.
    await vi.waitFor(async () => expect(await show(plot)).toBe("a plot"));
    expect(await show({ kind: "media", runId: "r", mediaId: "m1" })).toBe("a shot");
  });

  it.each(["run.failed", "run.cancelled"])("counts when it ended with %s", async (event) => {
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    finished("r", event);
    await holds(png("a plot"));
  });

  it("counts when it stops to ask, and again when it goes on and finishes, fetching each file once", async () => {
    mine("r");
    daemon.addTo("r", "one", "image/png", png("one"));
    tell("input.opened", { runId: "r" });
    await holds(png("one"));
    daemon.addTo("r", "two", "image/png", png("two"));
    finished("r", "run.started");
    await quiet();
    expect(kept()).toHaveLength(1);
    finished("r");
    await holds(png("one"), png("two"));
    expect(daemon.described).toEqual(["one", "two"]);
  });

  it("counts only when the person started it, a window shows it, or it runs for one that does", async () => {
    daemon.runs.set("theirs", { startedBy: { principalId: "someone else" } });
    daemon.runs.set("nobody's", {});
    const via = { hook: "daemon/nightly", delivery: `hd_${"0".repeat(26)}` };
    daemon.runs.set("hook's", { startedBy: { principalId: ME, via } });
    mine("mine");
    daemon.runs.set("child", { parentRunId: "mine" });
    daemon.runs.set("shown", { startedBy: { principalId: "someone else" } });
    for (const id of daemon.runs.keys()) daemon.addTo(id, `of ${id}`, "image/png", png(id));
    app.showing(WINDOW, "shown");
    for (const id of daemon.runs.keys()) finished(id);
    await holds(png("mine"), png("child"), png("shown"));
    await quiet();
    expect(kept()).toHaveLength(3);
    // Nobody shows it any more.
    app.showing(WINDOW, null);
    daemon.addTo("shown", "later", "image/png", png("later"));
    finished("shown");
    await quiet();
    expect(kept()).toHaveLength(3);
  });

  it("is not looked at for this computer's own daemon, or one that does not send files", async () => {
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    const { methods } = daemon;
    daemon.methods = methods.filter((method) => method !== "files.read");
    finished("r");
    daemon.methods = methods;
    target = { epoch: 2, url: daemon.url, source: "bundled", environmentOverride: false };
    finished("r");
    await quiet();
    expect(asked()).toEqual([]);
  });

  it("is not looked at while the flag is off and files are only deleted", async () => {
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    await app.close();
    app = new AppFiles({ ...deps(), removesOnly: true });
    app.start();
    app.connectionChanged();
    finished("r");
    await quiet();
    expect(asked()).toEqual([]);
    expect(kept()).toEqual([]);
  });
});

describe("which of its files", () => {
  it("are the newest first, and never one over the size for a file", async () => {
    mine("r");
    daemon.addTo("r", "old", "image/png", png("old"), "2026-01-01T00:00:00.000Z");
    daemon.addTo("r", "new", "text/plain", png("new"), "2026-01-03T00:00:00.000Z");
    daemon.addTo("r", "middle", "image/png", png("middle"), "2026-01-02T00:00:00.000Z");
    // The list says how large each is. This one is said to be over, and is not even asked about.
    daemon.addTo("r", "large", "video/mp4", png("large"), "2026-01-04T00:00:00.000Z");
    daemon.artifacts.get("r")!.at(-1)!.size = AHEAD_FILE_MAX_BYTES + 1;
    finished("r");
    await holds(png("old"), png("middle"), png("new"));
    expect(daemon.described).toEqual(["new", "middle", "old"]);
  });

  it("stop at the size for the run, its own runs included, and at the space there is", async () => {
    const wanted: [string, number][] = [];
    let space = Infinity;
    const files = { a: 25, b: 25, c: 25, d: 25, e: 25, f: 25, g: 25, h: 20, i: 25, j: 5 };
    const ahead = new FetchAhead({
      connection: () => ({ generation: "1", client: { call: answer } as never }),
      fetch: (ref, most) => {
        const { artifactId } = ref as { artifactId: keyof typeof files };
        wanted.push([artifactId, most]);
        return Promise.resolve(files[artifactId] * MiB);
      },
      idle: (work) => work(new AbortController().signal),
      shown: (runId) => runId === "r",
      cacheBytes: () => space,
      onBattery: () => false,
    });
    const MiB = 1024 * 1024;
    const list = (runId: string) =>
      Object.entries(files)
        .filter(([id]) => (runId === "r") === id < "e")
        .map(([id, size]) => ({ id, size: size * MiB, createdAt: `2026-01-01T00:00:00.${900 - id.charCodeAt(0)}Z` }));
    function answer(method: string, params: { runId: string }): Promise<unknown> {
      return Promise.resolve(
        method === "artifacts.list" ? { artifacts: list(params.runId) } : { runs: [{ id: "child", parentRunId: "r" }] },
      );
    }
    const end = (runId: string) =>
      ahead.notified({ method: "run.changed", params: { runId, event: "run.completed" } } as never);
    end("r");
    await vi.waitFor(() => expect(wanted).toHaveLength(4));
    end("child");
    // 100 MiB of the run, then e, f, g and h make 195: i is too large for what is left, and j is not.
    await vi.waitFor(() => expect(wanted.map(([id]) => id).join("")).toBe("abcdefghj"));
    expect(wanted.at(-1)![1]).toBe(AHEAD_RUN_MAX_BYTES - 195 * MiB);

    wanted.length = 0;
    space = 30 * MiB;
    ahead.drop();
    end("r");
    // One of 25 MiB fits; another would push it out again.
    await vi.waitFor(() => expect(wanted).toHaveLength(1));
    await quiet();
    expect(wanted).toEqual([["a", AHEAD_FILE_MAX_BYTES]]);
  });

  it("are its artifacts and what its agents returned, and nothing they only named in a workspace", async () => {
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    daemon.artifacts.get("r")![0]!.path = "/work/plot.png";
    daemon.files.set("r/m1", { name: "shot.png", mediaType: "image/png", bytes: png("a shot") });
    const fetched = vi.spyOn(app.files, "ahead");
    const updates = [
      { kind: "tool_call", text: "Wrote /work/report.pdf", locations: [{ path: "/work/report.pdf" }] },
      { kind: "tool_call", media: [{ id: "m1", size: 6, mediaType: "image/png", path: "/work/shot.png" }] },
    ];
    tell("agent.update", { runId: "r", updates });
    finished("r");
    await holds(png("a plot"), png("a shot"));
    await quiet();
    expect(fetched.mock.calls.map(([ref]) => ref)).toEqual([
      { kind: "media", runId: "r", mediaId: "m1" },
      { kind: "artifact", artifactId: "plot" },
    ]);
  });

  it("leave out one the daemon will not give, and go on with the others", async () => {
    mine("r");
    daemon.addTo("r", "gone", "image/png", png("gone"), "2026-01-02T00:00:00.000Z");
    daemon.files.delete("gone");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    finished("r");
    await holds(png("a plot"));
  });
});

describe("what waits for it", () => {
  /** A file of the run being fetched ahead, its first piece held back by the daemon. */
  async function heldBack(): Promise<{ bytes: Buffer; release: () => void }> {
    mine("r");
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    const bytes = Buffer.alloc(5 * PIECE, "ahead");
    daemon.addTo("r", "ahead", "video/mp4", bytes, "2026-01-02T00:00:00.000Z");
    daemon.addTo("r", "next", "image/png", png("next"));
    daemon.beforePiece = () => gate;
    finished("r");
    await vi.waitFor(() => expect(daemon.busy).toBe(1));
    return { bytes, release };
  }

  it("is no approval and no status call: it holds one connection, and theirs are answered meanwhile", async () => {
    const { bytes, release } = await heldBack();
    // Finding out what to fetch took no more than the one it is held on.
    expect(streams).toBe(1);
    // More at once than the transport has besides that one.
    daemon.answers.set("inputs.answer", () => ({ answered: true }));
    const others = await Promise.all([
      ...Array.from({ length: 20 }, () => client.hello("test")),
      client.call("inputs.answer", { requestId: "q", answer: "yes" }, z.object({ answered: z.literal(true) })),
    ]);
    expect(others).toHaveLength(21);
    // One at a time: nothing else was asked for although the lane has two more places.
    expect(daemon.busy).toBe(1);
    expect(daemon.asked).toEqual([0]);
    expect(daemon.served).toEqual([]);
    release();
    await holds(bytes, png("next"));
    expect(daemon.mostBusy).toBe(1);
    expect(daemon.asked).toHaveLength(6);
  });

  it("is no file a person opens: that one starts at once, and nothing goes on until it is here", async () => {
    const { bytes, release } = await heldBack();
    const opened = Buffer.alloc(3 * PIECE, "opened");
    let releaseOpened = () => {};
    const hold = new Promise<void>((resolve) => (releaseOpened = resolve));
    const ahead = daemon.beforePiece;
    // The two are told apart by the order they arrive in: the first is on its way already.
    daemon.beforePiece = () => hold;
    const shown = show(daemon.add("opened", "image/png", opened));
    await vi.waitFor(() => expect(daemon.busy).toBe(3));
    // Two pieces of it are on their way beside the one that was; that one ends, and the third goes next.
    expect(daemon.asked).toHaveLength(3);
    release();
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(4));
    expect(daemon.served).toEqual([0]);
    await quiet();
    expect(daemon.asked).toHaveLength(4);
    daemon.beforePiece = ahead;
    releaseOpened();
    expect((await shown).length).toBe(opened.length);
    await holds(bytes, opened, png("next"));
  });
});

describe("what holds it back", () => {
  it("is the battery, for as long as the computer runs on it", async () => {
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    battery = true;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    finished("r");
    for (let minute = 0; minute < 3; minute += 1) {
      await vi.advanceTimersByTimeAsync(60_000);
      await quiet();
    }
    expect(asked()).toEqual([]);
    battery = false;
    await vi.advanceTimersByTimeAsync(60_000);
    vi.useRealTimers();
    await holds(png("a plot"));
  });

  it("is a connection that is away: it goes on with what was left when that is back", async () => {
    mine("r");
    daemon.addTo("r", "first", "image/png", png("first"), "2026-01-02T00:00:00.000Z");
    daemon.addTo("r", "second", "image/png", png("second"));
    daemon.beforePiece = async () => {
      daemon.beforePiece = () => undefined;
      await quiet();
      offline = true;
      app.reachabilityChanged();
    };
    finished("r");
    await holds(png("first"));
    await quiet();
    expect(daemon.described).toEqual(["first"]);
    offline = false;
    app.reachabilityChanged();
    await holds(png("first"), png("second"));
    expect(daemon.described).toEqual(["first", "second"]);
  });

  it("is having no space for files", async () => {
    app.setCacheBytes(0);
    mine("r");
    daemon.addTo("r", "plot", "image/png", png("a plot"));
    finished("r");
    await quiet();
    expect(asked()).toEqual([]);
  });

  it("is Clear: what still waited is not fetched, and the space is empty", async () => {
    mine("r");
    daemon.addTo("r", "first", "image/png", png("first"), "2026-01-02T00:00:00.000Z");
    daemon.addTo("r", "second", "image/png", png("second"));
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    daemon.beforePiece = () => gate;
    finished("r");
    await vi.waitFor(() => expect(daemon.busy).toBe(1));
    const cleared = app.clear();
    release();
    await cleared;
    await quiet();
    expect(kept()).toEqual([]);
    expect(await app.usedBytes()).toBe(0);
    expect(daemon.described).toEqual(["first"]);
    // The run asks or finishes again: its files are deleted, so they are fetched again.
    finished("r");
    await holds(png("first"), png("second"));
  });
});
