/**
 * Pieces that come in parts (#2781), through the real client, cache and connection: what is put
 * together is checked as before, and a file that is refused or changes halfway leaves nothing.
 */
import { randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE, type FilesReadResult } from "@orrery/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { FileHandle } from "../../src/files-bridge.js";
import { FileCache } from "../../src/main/files/cache.js";
import { RemoteFiles, type FilesConnection } from "../../src/main/files/remote-files.js";
import { FakeDaemon, Refusal, sha256 } from "./fake-daemon.js";

const WINDOW = 7;
const PART = PIECE / 4;
const SIZE = 3 * PIECE + 100;
let dir: string;
let daemon: FakeDaemon;
let connection: FilesConnection;
let files: RemoteFiles;

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-parts-"));
  daemon = await FakeDaemon.start();
  connection = { generation: "1:1", holder: "one", client: new DaemonClient(daemon.url), methods: daemon.methods };
  files = new RemoteFiles({
    connection: () => connection,
    cache: new FileCache({ dir }),
    timing: { retryDelaysMs: [10, 20, 40] },
    pace: () => ({ bytes: PART, answered: () => undefined }),
  });
});
afterEach(async () => {
  await files.close();
  await daemon.stop();
  vi.restoreAllMocks();
  rmSync(dir, { recursive: true, force: true });
});

async function open() {
  const handle = await files.open(WINDOW, { ref: { kind: "artifact", artifactId: "a" } });
  expect(handle.state).toBe("ready");
  return (handle as Extract<FileHandle, { state: "ready" }>).url;
}
const get = async (url: string) => {
  const response = await files.handle({ url, method: "GET", headers: new Headers() }, WINDOW);
  return Buffer.from(await response.arrayBuffer());
};
const kept = () => readdirSync(dir).filter((name) => name !== "index.json");

describe("a file in parts", () => {
  it("is put together, checked and kept, each byte asked for once", async () => {
    const bytes = randomBytes(SIZE);
    daemon.add("a", "video/mp4", bytes);
    const url = await open();
    expect(await get(url)).toEqual(bytes);
    expect(Math.max(...daemon.lengths)).toBe(PART);
    expect(daemon.lengths.reduce((sum, length) => sum + length)).toBe(SIZE);
    expect(new Set(daemon.asked).size).toBe(13);
    expect(kept()).toEqual([sha256(bytes)]);
    // From the cache: nothing is asked for.
    expect(await get(await open())).toEqual(bytes);
    expect(daemon.asked).toHaveLength(13);
  });

  const other = randomBytes(SIZE);
  /** Turns the answer for the third part of the first piece into another one. */
  let changed: ((answer: FilesReadResult) => Partial<FilesReadResult>) | undefined;
  const answer = (change: NonNullable<typeof changed>) => () => void (changed = change);
  it.each<[string, () => void]>([
    ["the file is replaced", () => void (daemon.files.get("a")!.bytes = other)],
    [
      "the right to read it is taken away",
      () => {
        daemon.beforePiece = () => {
          throw new Refusal("AUTH_FORBIDDEN", "missing permission artifacts.read");
        };
      },
    ],
    ["an answer is for another place", answer(({ offset }) => ({ offset: offset + PART }))],
    ["an answer is of another version", answer(() => ({ contentHash: sha256(other) }))],
    ["an answer is too short", answer(({ data }) => ({ data: data.slice(4) }))],
  ])("ends when %s in the middle of a piece: nothing more is asked for and nothing is kept", async (_what, happen) => {
    daemon.add("a", "video/mp4", randomBytes(SIZE));
    const url = await open();
    changed = undefined;
    let reads = 0;
    daemon.beforePiece = (offset) => {
      // The second part of the first piece: one is here, and two are not.
      if (offset === PART && reads++ === 0) happen();
    };
    // Counted where they leave: one that left before the refusal came can still arrive after it.
    const real = connection.client.filesRead.bind(connection.client);
    const asked = vi.spyOn(connection.client, "filesRead").mockImplementation(async (params, signal) => {
      const got = await real(params, signal);
      return params.offset === 2 * PART ? { ...got, ...changed?.(got) } : got;
    });
    await expect(get(url)).rejects.toThrow();
    const calls = asked.mock.calls.length;
    expect(calls).toBeLessThan(13);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(asked).toHaveBeenCalledTimes(calls);
    await files.close();
    expect(kept()).toEqual([]);
  });

  it("fails at the end when one part had other bytes, and none of it is kept", async () => {
    daemon.add("a", "video/mp4", randomBytes(SIZE));
    daemon.tamper = (offset, part) => (offset === PIECE + PART ? Buffer.alloc(part.length, 1) : undefined);
    await expect(get(await open())).rejects.toThrow();
    expect(daemon.served).toHaveLength(13);
    await files.close();
    expect(kept()).toEqual([]);
  });

  it("goes on from the middle of a part where an earlier version ended", async () => {
    const line = (n: number) => `${String(n).padStart(9, "0")}\n`;
    const lines = (to: number) => Buffer.from(Array.from({ length: to }, (_, n) => line(n)).join(""));
    const first = lines(60_000);
    daemon.add("a", "text/plain", first);
    const url = await open();
    await files.text(WINDOW, url);
    daemon.asked.length = daemon.lengths.length = 0;
    const grown = lines(150_000);
    daemon.files.get("a")!.bytes = grown;
    const next = await files.newer(WINDOW, url);
    expect(next).toMatchObject({ state: "newer", added: { lines: 90_000 } });
    expect(Math.min(...daemon.asked)).toBe(first.length);
    expect(daemon.lengths.reduce((sum, length) => sum + length)).toBe(grown.length - first.length);
    // The first piece has less than a whole number of parts left.
    const inFirst = daemon.asked.filter((offset) => offset < PIECE).sort((a, b) => a - b);
    expect(inFirst).toEqual([first.length, first.length + PART]);
    expect(kept()).toEqual([sha256(grown)]);
  });

  it("starts anew on another connection, and its parts are gone", async () => {
    const bytes = randomBytes(SIZE);
    daemon.add("a", "video/mp4", bytes);
    const url = await open();
    let release = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    daemon.beforePiece = (offset) => (offset % PIECE === PART ? gate : undefined);
    const reading = expect(get(url)).rejects.toThrow();
    // The first part of three pieces is here, the second on its way.
    await vi.waitFor(() => expect(daemon.asked).toHaveLength(6));
    expect(kept()).toHaveLength(1);
    connection = { ...connection, generation: "2:1", client: new DaemonClient(daemon.url) };
    files.connectionChanged();
    await reading;
    release();
    await vi.waitFor(() => expect(daemon.busy).toBe(0));
    await vi.waitFor(() => expect(kept()).toEqual([]));
    expect(daemon.asked).toHaveLength(6);

    daemon.asked.length = daemon.lengths.length = 0;
    daemon.beforePiece = () => undefined;
    expect(await get(await open())).toEqual(bytes);
    expect(daemon.lengths.reduce((sum, length) => sum + length)).toBe(SIZE);
    expect(new Set(daemon.asked).size).toBe(13);
  });
});
