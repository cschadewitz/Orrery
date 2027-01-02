/**
 * Files of runs as the page gets them (#2537): what `open` answers, what an address serves and to
 * whom, and when it stops. The daemon is a small real one, reached by its URL and, where the
 * transport matters, over handed-out streams as an SSH profile's calls are.
 */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_MAX_BYTES, FILE_PIECE_MAX_BYTES as PIECE, type FileRef } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import { streamTransport, type StreamTransport } from "../../src/client/stream-transport.js";
import type { FileHandle } from "../../src/files-bridge.js";
import { FileCache } from "../../src/main/files/cache.js";
import { RemoteFiles, type FilesConnection } from "../../src/main/files/remote-files.js";
import { FakeDaemon, wholePieces } from "./fake-daemon.js";

const WINDOW = 7;
let dir: string;
let daemon: FakeDaemon;
let transport: StreamTransport | undefined;
let connection: FilesConnection | undefined;
let cache: FileCache;
let files: RemoteFiles;

function connectTo(client: DaemonClient): void {
  connection = { generation: "1:1", holder: "one", client, methods: daemon.methods };
}

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  connectTo(new DaemonClient(daemon.url));
  cache = new FileCache({ dir });
  files = new RemoteFiles({
    connection: () => connection,
    cache,
    timing: { retryDelaysMs: [10, 20, 40, 80] },
    pace: wholePieces,
  });
});
afterEach(async () => {
  await files.close();
  transport?.close();
  transport = undefined;
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
});

type Ready = Extract<FileHandle, { state: "ready" }>;
async function open(ref: FileRef, window = WINDOW): Promise<Ready> {
  const handle = await files.open(window, { ref });
  expect(handle.state).toBe("ready");
  return handle as Ready;
}
const get = (url: string, range?: string, window: number | undefined = WINDOW, method = "GET") =>
  files.handle({ url, method, headers: new Headers(range ? { range } : {}) }, window);
const bytesOf = async (response: Response) => Buffer.from(await response.arrayBuffer());
const kept = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));

describe("what an address answers", () => {
  it("serves an image with its checked type and no way to do more with it", async () => {
    const png = randomBytes(5000);
    const handle = await open(daemon.add("a", "image/png", png, "plot.png"));
    expect(handle).toEqual({
      state: "ready",
      url: expect.stringMatching(/^orrery-file:\/\/file\/[A-Za-z0-9_-]{43}$/) as string,
      name: "plot.png",
      mediaType: "image/png",
      size: 5000,
      contentHash: daemon.view("a").contentHash,
    });
    expect(daemon.asked).toEqual([]);
    const response = await get(handle.url);
    expect(response.status).toBe(200);
    expect(Object.fromEntries(response.headers)).toEqual({
      "content-type": "image/png",
      "content-length": "5000",
      "accept-ranges": "bytes",
      "x-content-type-options": "nosniff",
      "cache-control": "no-store",
      "content-security-policy": "default-src 'none'; sandbox",
    });
    expect(await bytesOf(response)).toEqual(png);
  });

  it("answers a range, and says when there is none like it", async () => {
    const video = randomBytes(PIECE * 2 + 10);
    const { url } = await open(daemon.add("a", "video/mp4", video));
    for (const [range, start, end] of [
      ["bytes=0-", 0, video.length],
      [`bytes=${PIECE - 5}-${PIECE + 4}`, PIECE - 5, PIECE + 5],
      [`bytes=${PIECE * 2}-${PIECE * 9}`, PIECE * 2, video.length],
      ["bytes=-10", video.length - 10, video.length],
    ] as const) {
      const response = await get(url, range);
      expect(response.status, range).toBe(206);
      expect(response.headers.get("content-range")).toBe(`bytes ${start}-${end - 1}/${video.length}`);
      expect(response.headers.get("content-length")).toBe(String(end - start));
      expect(await bytesOf(response)).toEqual(video.subarray(start, end));
    }
    for (const range of [`bytes=${video.length}-`, "bytes=-0"]) {
      const response = await get(url, range);
      expect(response.status, range).toBe(416);
      expect(response.headers.get("content-range")).toBe(`bytes */${video.length}`);
    }
    // Not one readable range: the whole file, as if none had been asked for.
    for (const range of ["bytes=0-1,5-6", "bytes=5-2", "bytes=-", "lines=1-2"]) {
      const response = await get(url, range);
      expect(response.status, range).toBe(200);
      await response.body!.cancel();
    }
  });

  it.each(["text/html", "application/pdf", "application/octet-stream", "image/", "image/png\r\nx: y", "imagery/png"])(
    "refuses to serve %j",
    async (mediaType) => {
      const { url } = await open(daemon.add("a", mediaType, randomBytes(10)));
      expect((await get(url)).status).toBe(415);
      expect(daemon.asked).toEqual([]);
    },
  );

  it("answers only GET, and drops a type's parameters", async () => {
    const { url } = await open(daemon.add("a", "Video/WebM; codecs=vp8", randomBytes(10)));
    expect((await get(url, undefined, WINDOW, "POST")).status).toBe(405);
    expect((await get(url)).headers.get("content-type")).toBe("video/webm");
  });

  it("fetches the end of a long video without the middle", async () => {
    const video = randomBytes(PIECE * 30);
    const { url } = await open(daemon.add("a", "video/mp4", video));
    const start = (await get(url, "bytes=0-")).body!.getReader();
    await start.read();
    await start.cancel();
    const end = await get(url, `bytes=${PIECE * 29}-`);
    expect(await bytesOf(end)).toEqual(video.subarray(PIECE * 29));
    // The first pieces, no more than were fetched ahead, and the last one.
    expect(daemon.asked.filter((offset) => offset > PIECE * 2)).toEqual([PIECE * 29]);
  });

  it("fetches no further ahead than a paused video needs", async () => {
    const { url } = await open(daemon.add("a", "video/mp4", randomBytes(PIECE * 30)));
    const reader = (await get(url, "bytes=0-")).body!.getReader();
    await reader.read();
    await vi.waitFor(() => expect(daemon.served).toHaveLength(3));
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(daemon.asked).toHaveLength(3);
    await reader.cancel();
  });
});

describe("a file that is not what the daemon described", () => {
  it("answers no byte of a small image", async () => {
    daemon.tamper = (_offset, piece) => Buffer.alloc(piece.length, 7);
    const { url } = await open(daemon.add("a", "image/png", randomBytes(5000)));
    const response = await get(url);
    expect(response.status).toBe(502);
    expect(await response.text()).toBe("What arrived is not the file the daemon described, so it is not shown.");
    expect(kept()).toEqual([]);
  });

  it("breaks a video off before its last bytes, keeps nothing, and refuses it from then on", async () => {
    const video = randomBytes(PIECE * 3);
    daemon.tamper = (offset, piece) => (offset === PIECE ? Buffer.alloc(piece.length, 7) : undefined);
    // A check so slow that every byte is read before it is done.
    const stage = cache.stage.bind(cache);
    vi.spyOn(cache, "stage").mockImplementation(async (...file) => {
      const staged = await stage(...file);
      const finish = async () => {
        await new Promise((resolve) => setTimeout(resolve, 200));
        return staged.finish();
      };
      return { ...staged, finish };
    });
    const { url } = await open(daemon.add("a", "video/mp4", video));
    const reader = (await get(url, "bytes=0-")).body!.getReader();
    let shown = 0;
    const reading = (async () => {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return "ended";
        shown += value.length;
      }
    })();
    await expect(reading).rejects.toMatchObject({ kind: "damaged" });
    expect(shown).toBeLessThan(video.length);
    expect((await get(url)).status).toBe(502);
    expect(kept()).toEqual([]);
  });

  it("says that a file changed since it was opened", async () => {
    const ref = daemon.add("a", "image/png", randomBytes(5000));
    const { url } = await open(ref);
    daemon.files.get("a")!.bytes = randomBytes(5000);
    const response = await get(url);
    expect(response.status).toBe(409);
    expect(await response.text()).toBe("The file changed since it was opened. Open it again.");
    // Opened again, it is the new version.
    const again = await open(ref);
    expect(await bytesOf(await get(again.url))).toEqual(daemon.files.get("a")!.bytes);
  });
});

describe("who an address answers", () => {
  /** Exactly what an address that never was gets, so the answer tells nothing. */
  async function expectNothing(response: Response): Promise<void> {
    const unknown = await get(`orrery-file://file/${"A".repeat(43)}`);
    expect(response.status).toBe(404);
    expect(await response.text()).toBe("");
    expect(Object.fromEntries(response.headers)).toEqual(Object.fromEntries(unknown.headers));
  }

  it("gives nothing for a made-up address, to another window, or when nobody says who asks", async () => {
    const { url } = await open(daemon.add("a", "image/png", randomBytes(100)));
    for (const made of [
      "orrery-file://file/",
      "orrery-file://file/a",
      `${url}x`,
      `${url}?a=1`,
      url.toLowerCase() === url ? `${url}A` : url.toLowerCase(),
      url.replace("//file/", "//files/"),
      `orrery-file://file/${daemon.view("a").contentHash}`,
    ])
      await expectNothing(await get(made));
    await expectNothing(await get(url, undefined, 8));
    await expectNothing(await files.handle({ url, method: "GET", headers: new Headers() }, undefined));
    expect(daemon.asked).toEqual([]);
    expect((await get(url)).status).toBe(200);
  });

  it("stops when the page releases it, and not when another window tries to", async () => {
    const { url } = await open(daemon.add("a", "image/png", randomBytes(100)));
    files.release(8, url);
    files.release(WINDOW, "orrery-file://file/unknown");
    expect((await get(url)).status).toBe(200);
    files.release(WINDOW, url);
    await expectNothing(await get(url));
  });

  it("stops when its window closes or leaves the page, also halfway through a video", async () => {
    const ref = daemon.add("a", "video/mp4", randomBytes(PIECE * 20));
    const { url } = await open(ref);
    const other = await open(ref, 8);
    const reader = (await get(url, "bytes=0-")).body!.getReader();
    await reader.read();
    files.windowGone(WINDOW);
    await expect(
      (async () => {
        while (!(await reader.read()).done);
      })(),
    ).rejects.toThrow();
    await expectNothing(await get(url));
    // The other window's own address still works.
    expect((await get(other.url, "bytes=0-9", 8)).status).toBe(206);
  });

  it.each([
    ["the target or credential changes", () => ({ ...connection!, generation: "2:1" })],
    ["the client is replaced", () => ({ ...connection!, client: new DaemonClient(daemon.url) })],
    ["the credential is refused", () => undefined],
  ])("stops when %s, and stops the fetch", async (_what, change) => {
    const { url } = await open(daemon.add("a", "video/mp4", randomBytes(PIECE * 20)));
    daemon.beforePiece = () => new Promise((resolve) => setTimeout(resolve, 30));
    const reader = (await get(url, "bytes=0-")).body!.getReader();
    const reading = reader.read();
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(3));
    connection = change();
    files.connectionChanged();
    await expect(reading).rejects.toThrow();
    await expectNothing(await get(url));
    await vi.waitFor(() => expect(daemon.busy).toBe(0));
    expect(daemon.asked).toHaveLength(3);
  });

  it("does not wait to be told that the connection changed", async () => {
    const { url } = await open(daemon.add("a", "image/png", randomBytes(100)));
    connection = { ...connection!, generation: "2:1" };
    await expectNothing(await get(url));
  });

  it("goes on for the others when one of two addresses of a file is released", async () => {
    const ref = daemon.add("a", "video/mp4", randomBytes(PIECE * 3));
    const [one, two] = [await open(ref), await open(ref)];
    expect(one.url).not.toBe(two.url);
    const answer = await get(two.url);
    files.release(WINDOW, one.url);
    expect(await bytesOf(answer)).toEqual(daemon.files.get("a")!.bytes);
    expect(daemon.asked).toHaveLength(3);
  });
});

describe("opening", () => {
  it("asks the daemon every time, and serves nothing it no longer allows although it is cached", async () => {
    const ref = daemon.add("a", "image/png", randomBytes(100));
    const first = await open(ref);
    await bytesOf(await get(first.url));
    expect(kept()).toHaveLength(1);
    files.release(WINDOW, first.url);

    expect(await bytesOf(await get((await open(ref)).url))).toHaveLength(100);
    expect(daemon.asked).toHaveLength(1);
    expect(daemon.stats).toBe(2);

    daemon.files.delete("a");
    await expect(files.open(WINDOW, { ref })).rejects.toMatchObject({ error: { code: "RUN_NOT_FOUND" } });
  });

  it("says why a file is left out, and that a daemon without the methods has none", async () => {
    const ref = daemon.add("a", "image/png", randomBytes(100));
    daemon.files.get("a")!.omitted = { reason: "protected", detail: "This file holds a protected value." };
    expect(await files.open(WINDOW, { ref })).toEqual({
      state: "omitted",
      reason: "protected",
      detail: "This file holds a protected value.",
    });
    for (const methods of [[], ["files.stat"], ["files.read"]]) {
      connection = { ...connection!, methods };
      expect(await files.open(WINDOW, { ref })).toEqual({ state: "unsupported" });
    }
    connection = { ...connection!, methods: undefined };
    await expect(files.open(WINDOW, { ref })).rejects.toThrow("Not connected to a daemon");
    connection = undefined;
    await expect(files.open(WINDOW, { ref })).rejects.toThrow("Not connected to a daemon");
  });

  it.each([
    undefined,
    null,
    {},
    { ref: "a" },
    { ref: { kind: "path", path: "/etc/passwd" } },
    { ref: { kind: "artifact", artifactId: "" } },
    { ref: { kind: "artifact", artifactId: "a", host: "b" } },
    { ref: { kind: "artifact", artifactId: "a" }, url: "http://127.0.0.1" },
  ])("sends the daemon nothing for %j", async (params) => {
    await expect(files.open(WINDOW, params)).rejects.toThrow();
    expect(daemon.stats).toBe(0);
  });

  it("takes only a description of the file it asked for", async () => {
    const ref = daemon.add("a", "image/png", randomBytes(100));
    const view = daemon.view("a");
    for (const file of [
      { ...view, ref: { kind: "artifact" as const, artifactId: "b" } },
      { ...view, size: FILE_MAX_BYTES + 1 },
    ]) {
      vi.spyOn(connection!.client, "filesStat").mockResolvedValueOnce({ file });
      await expect(files.open(WINDOW, { ref })).rejects.toThrow("another file than the one asked for");
    }
  });

  it.each([
    ["the connection changes", () => (connection = { ...connection!, generation: "2:1" })],
    ["the page is left", () => files.windowGone(WINDOW)],
  ])("gives no address when %s before the daemon answered", async (_what, change) => {
    const ref = daemon.add("a", "image/png", randomBytes(100));
    const { client } = connection!;
    const stat = client.filesStat.bind(client);
    vi.spyOn(client, "filesStat").mockImplementation(async (params) => {
      const answer = await stat(params);
      change();
      return answer;
    });
    await expect(files.open(WINDOW, { ref })).rejects.toThrow("changed before the file was described");
  });
});

describe("over an SSH profile's streams", () => {
  beforeEach(() => {
    transport = streamTransport(() => connect(daemon.port, "127.0.0.1"));
    // Nothing listens there: only the transport reaches the daemon.
    connectTo(new DaemonClient("http://127.0.0.1:9", transport.fetch));
  });

  it("serves images and ranges of a video", async () => {
    const png = randomBytes(5000);
    const video = randomBytes(PIECE * 3);
    expect(await bytesOf(await get((await open(daemon.add("a", "image/png", png))).url))).toEqual(png);
    const { url } = await open(daemon.add("b", "video/mp4", video));
    expect(await bytesOf(await get(url, `bytes=${PIECE * 2}-`))).toEqual(video.subarray(PIECE * 2));
    expect(await bytesOf(await get(url))).toEqual(video);
    expect(daemon.asked).toHaveLength(4);
  });

  it("answers other calls while large files load", async () => {
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    // The daemon holds every piece back, so each one that is asked for keeps its connection.
    daemon.beforePiece = () => gate;
    const answers = await Promise.all(
      ["a", "b", "c", "d"].map(async (id) =>
        get((await open(daemon.add(id, "video/mp4", randomBytes(PIECE * 6)))).url),
      ),
    );
    const loading = answers.map(bytesOf);
    await vi.waitFor(() => expect(daemon.busy).toBe(3));
    const client = connection!.client as DaemonClient;
    const others = await Promise.all(Array.from({ length: 10 }, () => client.hello("test")));
    expect(others).toHaveLength(10);
    expect(daemon.served).toEqual([]);
    release();
    for (const bytes of await Promise.all(loading)) expect(bytes).toHaveLength(PIECE * 6);
    expect(daemon.mostBusy).toBe(3);
  });

  it("resumes after the tunnel's streams are cut, with only what is missing", async () => {
    const video = randomBytes(PIECE * 8);
    const { url } = await open(daemon.add("a", "video/mp4", video));
    let cuts = 0;
    daemon.cut = (offset) => {
      if (offset !== 4 * PIECE || cuts > 0) return false;
      cuts += 1;
      setImmediate(() => daemon.drop());
      return true;
    };
    expect(await bytesOf(await get(url))).toEqual(video);
    expect(cuts).toBe(1);
    expect(daemon.asked.filter((offset) => offset < 2 * PIECE)).toHaveLength(2);
    expect(daemon.asked.length).toBeLessThanOrEqual(8 + 3);
    expect(kept()).toHaveLength(1);
  });
});
