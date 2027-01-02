/**
 * Files on a slow line, and what else is sent over it meanwhile (#2781). The line is a stand-in with
 * a clock of its own: one queue for every answer, as all streams over SSH share one connection.
 */
import { FILE_PIECE_MAX_BYTES as PIECE, type FilesReadParams, type FileView } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StagedFile } from "../../src/main/files/cache.js";
import { Lane } from "../../src/main/files/lane.js";
import { Pace, PART_MIN_BYTES, type PartSize } from "../../src/main/files/pace.js";
import { FileTransfer, type FilesClient, type TransferStore } from "../../src/main/files/transfer.js";
import { wholePieces } from "./fake-daemon.js";

const MB = 1_000_000;
const never = new AbortController().signal;

beforeEach(() => void vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] }));
afterEach(() => void vi.useRealTimers());

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

class Line {
  private freeAt = 0;
  readonly asked: FilesReadParams[] = [];

  constructor(
    private readonly bitsPerSecond: number,
    private readonly roundTripMs: number,
  ) {}

  /** An answer of so many bytes: after the round trip and everything sent before it. */
  async answer(bytes: number): Promise<void> {
    await sleep(this.roundTripMs);
    const from = Math.max(performance.now(), this.freeAt);
    this.freeAt = from + (bytes * 8_000) / this.bitsPerSecond;
    await sleep(this.freeAt - performance.now());
  }

  readonly client = {
    filesRead: async (params: FilesReadParams) => {
      this.asked.push(params);
      const data = Buffer.alloc(params.length, params.offset / PART_MIN_BYTES).toString("base64");
      await this.answer(data.length + 500);
      return { ref: params.ref, contentHash: params.contentHash, offset: params.offset, size: 0, data };
    },
  };
}

/** Fetches a file of `size` bytes whole, and what it wrote where. */
function fetching(line: Line, size: number, pace: PartSize, lane = new Lane()) {
  const written: [number, number][] = [];
  const staged = {
    write: async (offset: number, bytes: Uint8Array) => void written.push([offset, bytes.length]),
    finish: async () => true,
    read: async () => Buffer.alloc(0),
    close: async () => undefined,
  } as unknown as StagedFile;
  const store: TransferStore = { open: async () => undefined, stage: async () => staged };
  const ref = { kind: "artifact", artifactId: "a" } as const;
  const view: FileView = { ref, name: "a", mediaType: "video/mp4", size, contentHash: "0".repeat(64) };
  const filesRead = async (params: FilesReadParams) => ({ ...(await line.client.filesRead(params)), size });
  const client = { filesRead } as unknown as FilesClient;
  return { file: new FileTransfer({ view, client, lane, pace, store, holder: "one" }), written };
}

/** How long the fetch takes, and how long a small call takes that is made now and then meanwhile. */
async function measure(bitsPerSecond: number, roundTripMs: number, size: number, pace: PartSize) {
  const line = new Line(bitsPerSecond, roundTripMs);
  const small: number[] = [];
  let over = false;
  const { file, written } = fetching(line, size, pace);
  // The description of the file, which comes before every fetch.
  await vi.advanceTimersByTimeAsync(0);
  const start = performance.now();
  const described = line.answer(500).then(() => pace.answered(performance.now() - start));
  const fetched = described.then(() => file.whole(never)).then(() => (over = true));
  const others = (async () => {
    while (!over) {
      const from = performance.now();
      await line.answer(2_000);
      if (!over) small.push(performance.now() - from);
      await sleep(170);
    }
  })();
  const from = performance.now();
  let took = 0;
  void fetched.then(() => (took = performance.now() - from));
  while (!over) await vi.advanceTimersByTimeAsync(1_000);
  await vi.advanceTimersByTimeAsync(20_000);
  await others;
  const inOrder = written.sort(([a], [b]) => a - b);
  let next = 0;
  for (const [offset, length] of inOrder) {
    expect(offset).toBe(next);
    next += length;
  }
  expect(next).toBe(size);
  small.sort((a, b) => a - b);
  return { took, median: small[small.length >> 1]!, worst: small.at(-1)!, calls: line.asked.length };
}

describe("a slow line", () => {
  // 100 ms and 5 Mbit/s, as measured for #2550. Opening a run is two or three calls in a row.
  it("keeps other calls quick while 50 MB come down, and hardly slows the file", async () => {
    const before = await measure(5 * MB, 100, 50 * MB, wholePieces());
    const now = await measure(5 * MB, 100, 50 * MB, new Pace());
    expect(before.worst).toBeGreaterThan(5_000);
    expect(now.median).toBeLessThan(500);
    // The first answers, before the line is known.
    expect(now.worst).toBeLessThan(1_000);
    expect(now.took).toBeLessThan(before.took * 1.1);
  });

  it.each([
    ["a very slow one", 1 * MB, 100],
    ["one with a long way", 20 * MB, 300],
  ])("is as good on %s", async (_what, bitsPerSecond, roundTripMs) => {
    const before = await measure(bitsPerSecond, roundTripMs, 20 * MB, wholePieces());
    const now = await measure(bitsPerSecond, roundTripMs, 20 * MB, new Pace());
    expect(now.median).toBeLessThan(roundTripMs + 1_000);
    expect(now.median).toBeLessThan(before.median);
    expect(now.took).toBeLessThan(before.took * 1.1);
  });

  it("is a fast one as soon as it answers fast: whole pieces again", async () => {
    const before = await measure(1_000 * MB, 20, 50 * MB, wholePieces());
    const now = await measure(1_000 * MB, 20, 50 * MB, new Pace());
    expect(now.calls).toBeLessThanOrEqual(before.calls + 6);
    expect(now.took).toBeLessThan(before.took * 1.1);
  });
});

describe("the size of a part", () => {
  it("stays between its bounds, whatever an answer took", () => {
    const pace = new Pace();
    pace.answered(10);
    pace.answered(60_000, pace.bytes);
    expect(pace.bytes).toBe(PART_MIN_BYTES);
    for (let i = 0; i < 10; i++) pace.answered(0, pace.bytes);
    expect(pace.bytes).toBe(PIECE);
  });

  it("does not shrink for the short end of a file", () => {
    const pace = new Pace();
    pace.answered(100);
    const before = pace.bytes;
    pace.answered(200, 1_000);
    expect(pace.bytes).toBe(before);
  });
});

describe("a piece in parts", () => {
  const small: PartSize = { bytes: PIECE / 4, answered: () => undefined };
  const offsets = (line: Line) => line.asked.map(({ offset }) => offset / (PIECE / 4));

  it("gives its place to what the screen waits for, and then goes on before the next piece", async () => {
    const line = new Line(100 * MB, 10);
    const { file } = fetching(line, 3 * PIECE, small, new Lane(1));
    const all = [file.piece(0, "background", never), file.piece(1, "background", never)];
    await vi.advanceTimersByTimeAsync(5);
    expect(offsets(line)).toEqual([0]);
    all.push(file.piece(2, "interactive", never));
    await vi.advanceTimersByTimeAsync(10_000);
    await Promise.all(all);
    expect(offsets(line)).toEqual([0, 8, 9, 10, 11, 1, 2, 3, 4, 5, 6, 7]);
  });

  /** Three pieces, as urgent, hold every place: each is four parts long. */
  it("lets in a question and another opened file at the next answer", async () => {
    const line = new Line(100 * MB, 10);
    const lane = new Lane();
    const large = fetching(line, 6 * PIECE, small, lane).file.whole(never);
    await vi.advanceTimersByTimeAsync(5);
    expect(offsets(line)).toEqual([0, 4, 8]);
    let asked = -1;
    const question = lane.run("interactive", async () => void (asked = line.asked.length));
    const opened = new Line(100 * MB, 10);
    const picture = fetching(opened, PIECE / 4, small, lane).file.whole(never);
    let calls = -1;
    const read = opened.client.filesRead;
    opened.client.filesRead = (params) => ((calls = line.asked.length), read(params));
    await vi.advanceTimersByTimeAsync(20_000);
    await Promise.all([large, question, picture]);
    expect(asked).toBe(3);
    expect(calls).toBeLessThanOrEqual(4);
    expect(line.asked).toHaveLength(24);
  });

  it("keeps the parts that are here when nobody wants it for a while, and counts them", async () => {
    const line = new Line(100 * MB, 10);
    const { file, written } = fetching(line, PIECE, small);
    const gone = new AbortController();
    const given = expect(file.piece(0, "interactive", gone.signal)).rejects.toThrow("away");
    await vi.waitFor(() => expect(written).toHaveLength(1));
    gone.abort(new Error("away"));
    await given;
    // The one on its way still arrives, and no other is asked for.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(offsets(line)).toEqual([0, 1]);
    expect(file.received).toBe(PIECE / 2);
    const again = file.whole(never);
    await vi.advanceTimersByTimeAsync(10_000);
    await again;
    expect(offsets(line)).toEqual([0, 1, 2, 3]);
    expect(file.received).toBe(PIECE);
  });

  it("asks again only for the part that was lost", async () => {
    const line = new Line(100 * MB, 10);
    const { file } = fetching(line, PIECE, small);
    const real = line.client.filesRead;
    let lost = false;
    line.client.filesRead = async (params) => {
      const answer = await real(params);
      if (params.offset === PIECE / 2 && !lost) {
        lost = true;
        throw new TypeError("fetch failed");
      }
      return answer;
    };
    const whole = file.whole(never);
    await vi.advanceTimersByTimeAsync(10_000);
    await whole;
    expect(offsets(line)).toEqual([0, 1, 2, 2, 3]);
  });
});
