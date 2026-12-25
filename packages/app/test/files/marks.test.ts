/**
 * The mark for files from the internet (#2542). What is written on Windows and macOS is checked on
 * every system through stand-in tools; the two `runIf` tests write the real mark and run only where
 * that system is, which CI's Windows and macOS jobs are.
 */
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { markFromInternet, NATIVE_MARKS, type MarkTools } from "../../src/main/files/marks.js";
import { fakeMarks, refusedMarks } from "./fake-marks.js";

let dir: string;
let path: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-marks-"));
  path = join(dir, "plot.png");
  writeFileSync(path, "a picture");
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

it("writes the internet zone on Windows and nothing about where the file came from", async () => {
  const tools = fakeMarks("win32");
  await expect(markFromInternet(path, tools)).resolves.toBe("marked");
  expect([...tools.written]).toEqual([[`${path}:Zone.Identifier`, "[ZoneTransfer]\r\nZoneId=3\r\n"]]);
});

it("quarantines on macOS and says only when and by which app", async () => {
  const tools = fakeMarks("darwin");
  await expect(markFromInternet(path, tools)).resolves.toBe("marked");
  const [[marked, value]] = [...tools.written] as [[string, string]];
  expect(marked).toBe(path);
  expect(value).toMatch(/^0081;[0-9a-f]+;Orrery;[0-9A-F-]{36}$/);
});

it("claims no mark on Linux, and writes none", async () => {
  const tools = fakeMarks("linux");
  await expect(markFromInternet(path, tools)).resolves.toBe("none");
  expect(tools.written.size).toBe(0);
});

it.each(["win32", "darwin"] as const)("says so on %s when the mark is refused or not kept", async (platform) => {
  await expect(markFromInternet(path, refusedMarks(platform))).resolves.toBe("failed");
  const forgets: MarkTools = {
    ...fakeMarks(platform),
    readStream: () => Promise.resolve(""),
    xattr: () => Promise.resolve(""),
  };
  await expect(markFromInternet(path, forgets)).resolves.toBe("failed");
});

it.runIf(process.platform === "win32")("sets the real mark on Windows", async () => {
  await expect(markFromInternet(path)).resolves.toBe("marked");
  expect(readFileSync(`${path}:Zone.Identifier`, "utf8")).toContain("ZoneId=3");
  expect(readFileSync(path, "utf8")).toBe("a picture");
});

it.runIf(process.platform === "darwin")("sets the real mark on macOS", async () => {
  await expect(markFromInternet(path)).resolves.toBe("marked");
  await expect(NATIVE_MARKS.xattr(["-p", "com.apple.quarantine", path])).resolves.toMatch(/^0081;/);
  expect(readFileSync(path, "utf8")).toBe("a picture");
});
