/**
 * #103 review: on a slow filesystem the heartbeat never queues touches. A tick that finds the
 * previous touch still running is skipped, so release waits for at most that one touch.
 */
import { mkdtemp, readdir, rm } from "node:fs/promises";
import * as fsPromises from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LOCK_HEARTBEAT_MS, withFileLock } from "../src/file-lock.js";

vi.mock("node:fs/promises", async (original) => {
  const actual = await original<typeof import("node:fs/promises")>();
  return { ...actual, utimes: vi.fn(actual.utimes) };
});

const dirs: string[] = [];
afterEach(async () => {
  vi.mocked(fsPromises.utimes).mockReset();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

describe("a heartbeat on a slow filesystem", () => {
  it("keeps at most one touch in flight and skips the ticks that find it busy", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-lock-slow-beat-"));
    dirs.push(dir);
    const lock = join(dir, "catalog.lock");
    let inFlight = 0;
    let most = 0;
    // Each touch takes two and a half beats.
    vi.mocked(fsPromises.utimes).mockImplementation(async () => {
      inFlight++;
      most = Math.max(most, inFlight);
      await sleep(LOCK_HEARTBEAT_MS * 2.5);
      inFlight--;
    });
    await withFileLock(lock, () => sleep(LOCK_HEARTBEAT_MS * 4.5));
    expect(most).toBe(1);
    // Four ticks while held; the ones that found a touch running were skipped.
    expect(vi.mocked(fsPromises.utimes).mock.calls.length).toBeLessThanOrEqual(2);
    expect(inFlight).toBe(0);
    await expect(readdir(dir)).resolves.toEqual([]);
  }, 20_000);
});
