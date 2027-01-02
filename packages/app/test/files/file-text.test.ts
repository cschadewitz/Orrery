/** The beginning of a text file as the page gets it (#2541): decoded here, one piece at most, to the window that holds its address. */
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE } from "@orrery/protocol";
import { afterEach, beforeEach, expect, it } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import { FileCache } from "../../src/main/files/cache.js";
import { RemoteFiles } from "../../src/main/files/remote-files.js";
import { FakeDaemon, wholePieces } from "./fake-daemon.js";

const WINDOW = 7;
let dir: string;
let daemon: FakeDaemon;
let files: RemoteFiles;

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "orrery-files-"));
  daemon = await FakeDaemon.start();
  const client = new DaemonClient(daemon.url);
  files = new RemoteFiles({
    connection: () => ({ generation: "1:1", holder: "one", client, methods: daemon.methods }),
    cache: new FileCache({ dir }),
    timing: { retryDelaysMs: [] },
    pace: wholePieces,
  });
});
afterEach(async () => {
  await files.close();
  await daemon.stop();
  rmSync(dir, { recursive: true, force: true });
});

async function open(mediaType: string, bytes: Buffer): Promise<string> {
  const handle = await files.open(WINDOW, { ref: daemon.add("a", mediaType, bytes) });
  if (handle.state !== "ready") throw new Error(handle.state);
  return handle.url;
}

it("is the whole of a small one", async () => {
  const url = await open("text/plain", Buffer.from("één\ntwee\n"));
  await expect(files.text(WINDOW, url, "beginning")).resolves.toEqual({ text: "één\ntwee\n", before: 0 });
});

it("is nothing of an empty one", async () => {
  const url = await open("text/plain", Buffer.alloc(0));
  await expect(files.text(WINDOW, url, "beginning")).resolves.toEqual({ text: "", before: 0 });
});

it("is the whole lines of the first piece of a long one, and fetches no more", async () => {
  const line = `${"x".repeat(99)}\n`;
  const url = await open("text/plain", Buffer.from(line.repeat(PIECE / 50)));
  const { text, cut } = await files.text(WINDOW, url, "beginning");
  expect(cut).toBe(true);
  expect(new Set(text.split("\n"))).toEqual(new Set(["x".repeat(99)]));
  expect(text.length).toBeLessThanOrEqual(PIECE);
  expect(daemon.asked).toEqual([0]);
});

it("leaves out a character the cut went through", async () => {
  const url = await open("text/plain", Buffer.from("a" + "é".repeat(PIECE)));
  const { text } = await files.text(WINDOW, url, "beginning");
  expect(text).toBe("a" + "é".repeat(PIECE / 2 - 1));
});

it("is not given for a file the daemon did not call text, or that is not what it described", async () => {
  await expect(files.text(WINDOW, await open("application/pdf", Buffer.from("%PDF")))).rejects.toThrow(
    "not shown as text",
  );
  daemon.tamper = () => Buffer.from("other");
  await expect(files.text(WINDOW, await open("text/plain", Buffer.from("right")))).rejects.toThrow("not the file");
});

it("goes only to the window the address was given to, and only while it is good", async () => {
  const url = await open("text/plain", Buffer.from("mine"));
  await expect(files.text(WINDOW + 1, url)).rejects.toThrow("Nothing waits");
  files.release(WINDOW, url);
  await expect(files.text(WINDOW, url, "beginning")).rejects.toThrow("Nothing waits");
});
