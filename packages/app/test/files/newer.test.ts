/**
 * A file on screen that has another version (#2545): what the page is told, what is fetched for it,
 * and what of a text it gets. The daemon is the small real one of the other tests of remote files.
 */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE, type FileRef } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { DaemonClient, DaemonClientError } from "../../src/client/daemon-client.js";
import type { FileHandle, NewerFile } from "../../src/files-bridge.js";
import { FileCache } from "../../src/main/files/cache.js";
import { endOfText } from "../../src/main/files/file-text.js";
import { Lane } from "../../src/main/files/lane.js";
import { pictureCutOff } from "../../src/main/files/picture-end.js";
import { RemoteFiles, type FilesConnection } from "../../src/main/files/remote-files.js";
import { FakeDaemon, Refusal, sha256, wholePieces } from "./fake-daemon.js";
import { noisePng } from "./media.js";

const WINDOW = 7;
let dir: string;
let daemon: FakeDaemon;
let connection: FilesConnection | undefined;
let cache: FileCache;
let files: RemoteFiles;

const remote = () =>
  new RemoteFiles({ connection: () => connection, cache, pace: wholePieces, timing: { retryDelaysMs: [10, 20, 40] } });

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-newer-"));
  daemon = await FakeDaemon.start();
  daemon.fileFields = ["knownHash"];
  connection = {
    generation: "1:1",
    holder: "one",
    client: new DaemonClient(daemon.url),
    methods: daemon.methods,
    fields: daemon.fileFields,
  };
  cache = new FileCache({ dir });
  files = remote();
});
afterEach(async () => {
  await files.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
});

const REF: FileRef = { kind: "workspace", runId: "r1", path: "out/file" };
const put = (mediaType: string, bytes: Buffer | string) =>
  daemon.files.set("r1/out/file", { name: "file", mediaType, bytes: Buffer.from(bytes) });
type Ready = Extract<FileHandle, { state: "ready" }>;
const open = async (): Promise<Ready> => {
  const handle = await files.open(WINDOW, { ref: REF });
  expect(handle.state).toBe("ready");
  return handle as Ready;
};
const newer = async (url: string): Promise<Extract<NewerFile, { state: "newer" }>> => {
  const answer = await files.newer(WINDOW, url);
  expect(answer.state).toBe("newer");
  return answer as Extract<NewerFile, { state: "newer" }>;
};
const get = async (url: string) => {
  const response = await files.handle({ url, method: "GET", headers: new Headers() }, WINDOW);
  expect(response.status).toBe(200);
  return Buffer.from(await response.arrayBuffer());
};
const inFolder = (which: RegExp) => readdirSync(dir).filter((name) => which.test(name));
const kept = () => inFolder(/^[0-9a-f]{64}$/);

describe("asking whether a file is still what it was", () => {
  it("names the version it has, and fetches nothing while that is the one", async () => {
    put("image/png", noisePng(40, 40));
    const file = await open();
    await get(file.url);
    const pieces = daemon.asked.length;
    expect(await files.newer(WINDOW, file.url)).toEqual({ state: "same" });
    expect(daemon.known).toEqual([undefined, file.contentHash]);
    expect(daemon.asked).toHaveLength(pieces);
  });

  it("asks an older daemon as before, which refuses what it does not know, and compares here", async () => {
    daemon.fileFields = undefined;
    connection = { ...connection!, fields: undefined };
    put("image/png", noisePng(40, 40));
    const file = await open();
    expect(await files.newer(WINDOW, file.url)).toEqual({ state: "same" });
    const next = noisePng(40, 40);
    put("image/png", next);
    expect(await get((await newer(file.url)).file.url)).toEqual(next);
    expect(daemon.known).toEqual([undefined, undefined, undefined]);
  });

  it("is one question for everyone who asks at the same time", async () => {
    put("image/png", noisePng(40, 40));
    const [one, two] = [await open(), await open()];
    let answer!: () => void;
    daemon.beforeStat = () => new Promise<void>((resolve) => (answer = resolve));
    const both = Promise.all([one, two].map(({ url }) => files.newer(WINDOW, url)));
    await expect.poll(() => daemon.stats).toBe(3);
    answer();
    expect(await both).toEqual([{ state: "same" }, { state: "same" }]);
    expect(daemon.stats).toBe(3);
  });

  it("goes after what a person asked for, and before what is only fetched ahead", async () => {
    const lane = new Lane(1);
    const order: string[] = [];
    let first!: () => void;
    void lane.run("interactive", () => new Promise<void>((resolve) => (first = resolve)));
    const rest = (["idle", "background", "refresh", "interactive"] as const).map((priority) =>
      lane.run(priority, async () => void order.push(priority)),
    );
    first();
    await Promise.all(rest);
    expect(order).toEqual(["interactive", "refresh", "background", "idle"]);
  });

  it("tells what became of it: withheld, gone, or being written", async () => {
    put("image/png", noisePng(40, 40));
    const file = await open();
    const shown = await get(file.url);
    daemon.files.get("r1/out/file")!.omitted = { reason: "tooLarge", detail: "The file is too large." };
    expect(await files.newer(WINDOW, file.url)).toEqual({
      state: "omitted",
      reason: "tooLarge",
      detail: "The file is too large.",
    });
    daemon.files.clear();
    const gone = await files.newer(WINDOW, file.url).catch((error: unknown) => error);
    expect(gone).toBeInstanceOf(DaemonClientError);
    expect((gone as DaemonClientError).error.code).toBe("FILE_NOT_FOUND");
    daemon.beforeStat = () => {
      throw new Refusal("FILE_CHANGED", "The file is being written");
    };
    expect(await files.newer(WINDOW, file.url)).toEqual({ state: "changing" });
    // What is on screen can still be read, whatever became of the file.
    expect(await get(file.url)).toEqual(shown);
  });

  it("answers only the window that has the address, and nobody once the connection is another", async () => {
    put("text/plain", "one\n");
    const file = await open();
    const stats = daemon.stats;
    await expect(files.newer(8, file.url)).rejects.toMatchObject({ kind: "closed" });
    await expect(files.text(8, file.url)).rejects.toMatchObject({ kind: "closed" });
    let answer!: () => void;
    daemon.beforeStat = () => new Promise<void>((resolve) => (answer = resolve));
    const late = files.newer(WINDOW, file.url);
    const refused = expect(late).rejects.toMatchObject({ kind: "closed" });
    await expect.poll(() => daemon.stats).toBe(stats + 1);
    connection = { ...connection!, generation: "2:1" };
    files.connectionChanged();
    answer();
    await refused;
    await expect(files.newer(WINDOW, file.url)).rejects.toMatchObject({ kind: "closed" });
    expect(daemon.stats).toBe(stats + 1);
  });
});

describe("a newer version", () => {
  it("of a picture is here and checked before the page hears of it, under an address of its own", async () => {
    const [first, second] = [noisePng(900, 700), noisePng(900, 700)];
    put("image/png", first);
    const file = await open();
    await get(file.url);
    put("image/png", second);
    const { file: next, unfinished } = await newer(file.url);
    expect(unfinished).toBeUndefined();
    expect(next.contentHash).toBe(sha256(second));
    const pieces = daemon.asked.length;
    // Both are good until the page releases them.
    expect(await get(next.url)).toEqual(second);
    expect(await get(file.url)).toEqual(first);
    expect(daemon.asked).toHaveLength(pieces);
    // The version before it is not kept on this computer: nobody can open it again.
    expect(kept()).toEqual([sha256(second)]);
  });

  it("that was tampered with on its way is not one, and leaves nothing here", async () => {
    put("image/png", noisePng(40, 40));
    const file = await open();
    const shown = await get(file.url);
    put("image/png", noisePng(40, 40));
    daemon.tamper = (_, piece) => Buffer.from(piece.map((byte) => byte ^ 1));
    await expect(files.newer(WINDOW, file.url)).rejects.toMatchObject({ kind: "damaged" });
    expect(await get(file.url)).toEqual(shown);
    expect(kept()).toEqual([file.contentHash]);
    await expect.poll(() => inFolder(/\.part$/)).toEqual([]);
  });

  it("of a picture that was cut off says so", async () => {
    const png = noisePng(60, 60);
    put("image/png", png);
    const file = await open();
    const next = noisePng(60, 60);
    put("image/png", next.subarray(0, next.length - 20));
    expect(await newer(file.url)).toMatchObject({ unfinished: true });
  });

  it("of a recording is not fetched until it is played", async () => {
    put("video/webm", randomBytes(3 * PIECE));
    const file = await open();
    put("video/webm", randomBytes(3 * PIECE));
    const { file: next } = await newer(file.url);
    expect(next.mediaType).toBe("video/webm");
    expect(daemon.asked).toEqual([]);
  });

  it("that is replaced again while it is fetched is one that is being written", async () => {
    put("image/png", noisePng(900, 700));
    const file = await open();
    put("image/png", noisePng(900, 700));
    daemon.beforePiece = () => void put("image/png", noisePng(20, 20));
    expect(await files.newer(WINDOW, file.url)).toEqual({ state: "changing" });
    await expect.poll(() => inFolder(/\.part$/)).toEqual([]);
  });

  it("is given up when the page releases the file it asked about", async () => {
    put("image/png", noisePng(900, 700));
    const file = await open();
    put("image/png", noisePng(900, 700));
    daemon.beforePiece = () => files.release(WINDOW, file.url);
    await expect(files.newer(WINDOW, file.url)).rejects.toBeDefined();
    await expect.poll(() => inFolder(/\.part$/)).toEqual([]);
  });
});

describe("a text that grows", () => {
  const line = (n: number) => `${String(n).padStart(9, "0")}\n`;
  const lines = (from: number, to: number) =>
    Buffer.from(Array.from({ length: to - from }, (_, n) => line(from + n)).join(""));

  it("is fetched from where it ended, and only when its hash proves that the rest is the same", async () => {
    const first = lines(0, 150_000);
    put("text/plain", first);
    const file = await open();
    const { text, before } = await files.text(WINDOW, file.url);
    expect(before + Buffer.byteLength(text)).toBe(first.length);
    expect(text.endsWith(line(149_999))).toBe(true);
    daemon.asked.length = daemon.lengths.length = 0;

    const grown = Buffer.concat([first, lines(150_000, 150_003)]);
    put("text/plain", grown);
    const next = await newer(file.url);
    expect(next.added).toEqual({ lines: 3 });
    expect([daemon.asked, daemon.lengths]).toEqual([[first.length], [30]]);
    expect((await files.text(WINDOW, next.file.url)).text.endsWith(line(150_002))).toBe(true);
    expect(daemon.asked).toHaveLength(1);
    expect(kept()).toEqual([sha256(grown)]);

    // Past the end of a piece, and from the version that was itself put together.
    const further = Buffer.concat([grown, lines(150_003, 260_000)]);
    put("text/plain", further);
    daemon.asked.length = daemon.lengths.length = 0;
    expect((await newer(next.file.url)).added).toEqual({ lines: 260_000 - 150_003 });
    expect([daemon.asked, daemon.lengths]).toEqual([
      [grown.length, 2 * PIECE],
      [2 * PIECE - grown.length, further.length - 2 * PIECE],
    ]);
  });

  it("but was written anew is fetched whole, and is not called a continuation", async () => {
    const first = lines(0, 1000);
    put("text/plain", first);
    const file = await open();
    await files.text(WINDOW, file.url);
    // Longer, with one byte of the earlier part changed.
    const other = Buffer.concat([first, lines(1000, 1010)]);
    other[5] = 0x39;
    put("text/plain", other);
    const next = await newer(file.url);
    expect(next.added).toBeUndefined();
    const shown = await files.text(WINDOW, next.file.url);
    expect(Buffer.from(shown.text)).toEqual(other);
    // Shorter than it was.
    put("text/plain", lines(0, 5));
    const last = await newer(next.file.url);
    expect(last.added).toBeUndefined();
    expect(await files.text(WINDOW, last.file.url)).toEqual({ text: lines(0, 5).toString(), before: 0 });
  });

  it("is not fetched twice where nothing may be kept on this computer", async () => {
    await files.close();
    cache = new FileCache({ dir, maxBytes: 0 });
    files = remote();
    const first = lines(0, 1000);
    put("text/plain", first);
    const file = await open();
    await files.text(WINDOW, file.url);
    daemon.asked.length = 0;
    put("text/plain", Buffer.concat([first, lines(1000, 1001)]));
    const next = await newer(file.url);
    await files.text(WINDOW, next.file.url);
    expect(daemon.asked).toEqual([first.length]);
    for (const { url } of [file, next.file]) files.release(WINDOW, url);
    await expect.poll(kept).toEqual([]);
  });
});

describe("the text the page gets", () => {
  const end = (bytes: Buffer, max: number) =>
    endOfText({ size: bytes.length, read: async (at, length) => bytes.subarray(at, at + length) }, max);

  it("is the end of the file, from the start of a line, or of a character in a line that is too long", async () => {
    expect(await end(Buffer.from("one\ntwo\n"), 100)).toEqual({ text: "one\ntwo\n", before: 0 });
    expect(await end(Buffer.from("one\ntwo\nthree\n"), 9)).toEqual({ text: "three\n", before: 8 });
    // The only line end is the last byte.
    expect(await end(Buffer.from("one long line\n"), 6)).toEqual({ text: " line\n", before: 8 });
    const wide = Buffer.from("€€€€");
    expect(await end(wide, 7)).toEqual({ text: "€€", before: 6 });
    expect(await end(Buffer.from("😀😀"), 5)).toEqual({ text: "😀", before: 4 });
    expect(await end(Buffer.alloc(0), 5)).toEqual({ text: "", before: 0 });
  });

  it("is only a text's: a picture that is text is shown as a picture", async () => {
    for (const mediaType of ["image/svg+xml", "application/octet-stream", "video/mp4"]) {
      put(mediaType, "<svg/>");
      await expect(files.text(WINDOW, (await open()).url)).rejects.toMatchObject({ kind: "refused" });
    }
    expect(daemon.asked).toEqual([]);
  });
});

describe("a picture that was cut off", () => {
  const cutOff = (type: string, bytes: Buffer) =>
    pictureCutOff(type, { size: bytes.length, read: async (at, length) => bytes.subarray(at, at + length) });
  const box = (type: string, body: Buffer) => {
    const size = Buffer.alloc(4);
    size.writeUInt32BE(8 + body.length);
    return Buffer.concat([size, Buffer.from(type, "latin1"), body]);
  };
  /* A JPEG in outline: two segments, a scan whose data has an escaped 0xff and a restart marker, a second scan. */
  const jpeg = Buffer.concat([
    Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 6, 0xff, 0xd9, 1, 1]),
    Buffer.from([0xff, 0xda, 0, 4, 1, 1, 7, 0xff, 0x00, 8, 0xff, 0xd0, 9]),
    Buffer.from([0xff, 0xff, 0xda, 0, 4, 1, 1, 5, 5, 5, 0xff, 0xd9]),
  ]);
  /* A GIF with both kinds of colour table, a comment and one picture. */
  const gif = Buffer.concat([
    Buffer.from("GIF89a", "latin1"),
    Buffer.from([1, 0, 1, 0, 0x80, 0, 0, 0x3b, 0, 0, 0x3b, 0, 0]),
    Buffer.from([0x21, 0xfe, 2, 0x3b, 0x3b, 0]),
    Buffer.from([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0x80, 0x3b, 0, 0, 0x3b, 0, 0, 2, 2, 0x3b, 0x3b, 0, 0x3b]),
  ]);
  const avif = Buffer.concat([box("ftyp", Buffer.from("avifmif1")), box("mdat", randomBytes(50))]);

  it.each([
    ["image/png", noisePng(20, 20)],
    ["image/jpeg", jpeg],
    ["image/gif", gif],
  ])("is told at every length by a %s, and what comes after its end does not matter", async (type, whole) => {
    expect(await cutOff(type, whole)).toBe(false);
    expect(await cutOff(type, Buffer.concat([whole, Buffer.from("more")]))).toBe(false);
    for (let length = 0; length < whole.length; length++)
      expect(await cutOff(type, whole.subarray(0, length)), `${length} of ${whole.length}`).toBe(true);
  });

  it("is told by an AVIF, and by no type that does not say where it ends", async () => {
    expect(await cutOff("image/avif", avif)).toBe(false);
    // Between two parts it reads as whole; the decoder finds no picture in it then.
    const between = 8 + "avifmif1".length;
    for (let length = 1; length < avif.length; length++)
      if (length !== between) expect(await cutOff("image/avif", avif.subarray(0, length)), String(length)).toBe(true);
    expect(await cutOff("image/webp", Buffer.from("RIFF"))).toBe(false);
    expect(await cutOff("image/svg+xml", Buffer.from("<svg>"))).toBe(false);
  });
});
