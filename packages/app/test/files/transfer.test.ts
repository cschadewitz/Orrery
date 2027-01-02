/** One file on its way here (#2537): pieces, resume, order and refusals, from a daemon over real HTTP. */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import { FileCache } from "../../src/main/files/cache.js";
import { Lane } from "../../src/main/files/lane.js";
import { FileTransfer, type TransferTiming } from "../../src/main/files/transfer.js";
import { FakeDaemon, wholePieces } from "./fake-daemon.js";

let dir: string;
let daemon: FakeDaemon;
let cache: FileCache;
let lane: Lane;
const never = new AbortController().signal;

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  cache = new FileCache({ dir });
  lane = new Lane();
});
afterEach(async () => {
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
});

function transfer(id: string, timing: Partial<TransferTiming> = { retryDelaysMs: [10, 20, 40, 80] }) {
  const client = new DaemonClient(daemon.url);
  return new FileTransfer({
    view: daemon.view(id),
    client,
    lane,
    pace: wholePieces(),
    store: cache,
    holder: "one",
    timing,
  });
}
const kept = () => readdirSync(dir).filter((name) => /^[0-9a-f]{64}$/.test(name));

describe("fetching a file", () => {
  it("fetches every piece once, a few at a time, and keeps the checked file", async () => {
    const bytes = randomBytes(PIECE * 6 + 123);
    daemon.add("a", "video/mp4", bytes);
    daemon.beforePiece = () => new Promise((resolve) => setTimeout(resolve, 20));
    const file = transfer("a");
    await file.whole(never);
    expect(await file.read(0, bytes.length)).toEqual(bytes);
    expect([...daemon.served].sort((a, b) => a - b)).toEqual(Array.from({ length: 7 }, (_, i) => i * PIECE));
    expect(daemon.mostBusy).toBe(3);
    await file.close();
    expect(kept()).toEqual([daemon.view("a").contentHash]);

    // The next one reads the kept file and asks for nothing.
    const again = transfer("a");
    await again.whole(never);
    expect(await again.read(PIECE, 10)).toEqual(bytes.subarray(PIECE, PIECE + 10));
    expect(daemon.asked).toHaveLength(7);
    await again.close();
  });

  it("fetches only the pieces something asked for, and keeps no unfinished file", async () => {
    const bytes = randomBytes(PIECE * 20);
    daemon.add("a", "video/mp4", bytes);
    const file = transfer("a");
    await Promise.all([file.piece(0, "interactive", never), file.piece(19, "interactive", never)]);
    expect(await file.read(PIECE * 19, PIECE)).toEqual(bytes.subarray(PIECE * 19));
    expect([...daemon.asked].sort((a, b) => a - b)).toEqual([0, PIECE * 19]);
    expect(file.complete).toBe(false);
    await file.close();
    expect(kept()).toEqual([]);
    expect(readdirSync(dir)).toEqual(["index.json"]);
  });

  it("asks for a piece the screen waits for before the ones fetched ahead", async () => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 10));
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    daemon.beforePiece = () => gate;
    // The order the pieces are asked for in. They go out on connections of their own, so the daemon
    // can read two that left together the other way round.
    const reads = vi.spyOn(DaemonClient.prototype, "filesRead");
    onTestFinished(() => reads.mockRestore());
    const file = transfer("a");
    const ahead = [0, 1, 2, 3, 4, 5].map((index) => file.piece(index, "background", never));
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(3));
    const wanted = file.piece(9, "interactive", never);
    // Already waiting, and now somebody looks at it.
    const promoted = file.piece(5, "interactive", never);
    release();
    await Promise.all([...ahead, wanted, promoted]);
    expect(reads.mock.calls.map(([{ offset }]) => offset / PIECE)).toEqual([0, 1, 2, 5, 9, 3, 4]);
    expect(daemon.asked).toHaveLength(7);
    await file.close();
  });

  it("shows an empty file", async () => {
    daemon.add("a", "image/png", Buffer.alloc(0));
    const file = transfer("a");
    await file.whole(never);
    expect(daemon.asked).toEqual([]);
    await file.close();
  });
});

describe("a connection that drops", () => {
  it("resumes with only the pieces that are missing", async () => {
    const bytes = randomBytes(PIECE * 8);
    daemon.add("a", "video/mp4", bytes);
    let cuts = 0;
    // The fifth piece's answer stops halfway, and takes every other connection with it.
    daemon.cut = (offset) => {
      if (offset !== 4 * PIECE || cuts > 0) return false;
      cuts += 1;
      setImmediate(() => daemon.drop());
      return true;
    };
    const file = transfer("a");
    await file.whole(never);
    expect(cuts).toBe(1);
    expect(await file.read(0, bytes.length)).toEqual(bytes);
    // Every piece arrived once, and only what was under way was asked for again.
    expect(daemon.asked.filter((offset) => offset < 2 * PIECE)).toHaveLength(2);
    expect(daemon.asked.length).toBeGreaterThan(8);
    expect(daemon.asked.length).toBeLessThanOrEqual(8 + 3);
    await file.close();
    expect(kept()).toHaveLength(1);
  });

  it("gives up after the last wait, keeps what arrived, and can be asked again", async () => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 2));
    const file = transfer("a", { retryDelaysMs: [5, 5] });
    await file.piece(0, "interactive", never);
    daemon.cut = () => true;
    await expect(file.piece(1, "interactive", never)).rejects.toMatchObject({ kind: "unavailable" });
    expect(daemon.asked).toEqual([0, PIECE, PIECE, PIECE]);
    expect(file.failure).toBeUndefined();
    daemon.cut = () => false;
    await file.whole(never);
    expect(daemon.asked).toEqual([0, PIECE, PIECE, PIECE, PIECE]);
    await file.close();
  });

  it("asks again for a piece that takes too long", async () => {
    daemon.add("a", "image/png", randomBytes(100));
    let first = true;
    daemon.beforePiece = () => {
      if (!first) return;
      first = false;
      return new Promise((resolve) => setTimeout(resolve, 2_000));
    };
    const file = transfer("a", { retryDelaysMs: [5], pieceTimeoutMs: 100 });
    await file.whole(never);
    expect(daemon.asked).toEqual([0, 0]);
    await file.close();
  });
});

describe("what is not the file", () => {
  it.each([
    ["other bytes of the same length", (piece: Buffer) => Buffer.alloc(piece.length, 1)],
    ["fewer bytes", (piece: Buffer) => piece.subarray(1)],
  ])("fails for good on %s and keeps nothing", async (_what, tamper) => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 3));
    daemon.tamper = (offset, piece) => (offset === PIECE ? tamper(piece) : undefined);
    const file = transfer("a");
    await expect(file.whole(never)).rejects.toMatchObject({ kind: "damaged" });
    await expect(file.piece(0, "interactive", never)).rejects.toMatchObject({ kind: "damaged" });
    await expect(file.read(0, 10)).rejects.toMatchObject({ kind: "damaged" });
    await file.close();
    expect(readdirSync(dir)).toEqual(["index.json"]);
  });

  it("fails as changed when the file changed since it was described, without joining two versions", async () => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 2));
    const file = transfer("a");
    await file.piece(0, "interactive", never);
    daemon.files.get("a")!.bytes = randomBytes(PIECE * 2);
    await expect(file.piece(1, "interactive", never)).rejects.toMatchObject({
      kind: "changed",
      message: "The file changed since it was opened. Open it again.",
    });
    expect(daemon.served).toEqual([0]);
    await file.close();
    expect(kept()).toEqual([]);
  });

  it("does not ask again after a refusal, and does not repeat what the daemon said", async () => {
    daemon.add("a", "image/png", randomBytes(10));
    const file = transfer("a");
    daemon.files.delete("a");
    const error = await file.whole(never).catch((e: unknown) => e as Error);
    expect(error).toMatchObject({ kind: "refused" });
    expect(error!.message).not.toContain("No such file");
    expect(daemon.asked).toHaveLength(1);
    await file.close();
  });
});

describe("a file nobody wants any more", () => {
  it("drops the pieces that were waiting and keeps the one under way", async () => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 10));
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    daemon.beforePiece = () => gate;
    const file = transfer("a");
    const gone = new AbortController();
    const wants = [0, 1, 2, 3, 4].map((index) => file.piece(index, "interactive", gone.signal));
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(3));
    gone.abort(new Error("seeked away"));
    await Promise.all(wants.map((want) => expect(want).rejects.toThrow("seeked away")));
    const next = file.piece(8, "interactive", never);
    release();
    await next;
    expect(daemon.asked).toHaveLength(4);
    expect(daemon.asked[3]).toBe(8 * PIECE);
    // What had been asked for is not asked for again.
    await file.piece(0, "interactive", never);
    expect(daemon.asked).toHaveLength(4);
    await file.close();
  });

  it("stops when it is closed", async () => {
    daemon.add("a", "video/mp4", randomBytes(PIECE * 5));
    daemon.beforePiece = () => new Promise((resolve) => setTimeout(resolve, 50));
    const file = transfer("a");
    const whole = file.whole(never);
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(3));
    await Promise.all([expect(whole).rejects.toMatchObject({ kind: "closed" }), file.close()]);
    await vi.waitFor(() => expect(daemon.busy).toBe(0));
    expect(daemon.asked).toHaveLength(3);
    expect(readdirSync(dir)).toEqual(["index.json"]);
  });
});
