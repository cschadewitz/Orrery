/** A one-time change of a workspace's files runs with every other process kept out of its store. */
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { holdStoreWriter, STORE_SWITCH_FILE, withStoreFenced } from "@orrery/store";

const who = { appVersion: "0.9.1", purpose: "older" };
let dir: string;
beforeEach(() => void (dir = mkdtempSync(join(tmpdir(), "store-fence-"))));
afterEach(() => rmSync(dir, { recursive: true, force: true }));

describe("withStoreFenced", () => {
  it("refuses a process that starts while the change runs, and lets it in afterwards", async () => {
    await withStoreFenced(dir, "0.10.0", async () => {
      expect(() => holdStoreWriter(dir, who)).toThrow(
        expect.objectContaining({ details: expect.objectContaining({ reason: "SWITCHING" }) }),
      );
    });
    expect(existsSync(join(dir, STORE_SWITCH_FILE))).toBe(false);
    holdStoreWriter(dir, who).release();
  });

  it("does not run the change while a process has the store open", async () => {
    const hold = holdStoreWriter(dir, who);
    let ran = false;
    await expect(withStoreFenced(dir, "0.10.0", async () => void (ran = true))).rejects.toMatchObject({
      code: "STORE_FORMAT",
      details: { reason: "BUSY" },
    });
    expect(ran).toBe(false);
    hold.release();
  });

  it("runs two changes one after the other, and lifts the fence when one fails", async () => {
    let inside = 0;
    const change = async () => {
      expect(++inside).toBe(1);
      await new Promise((done) => setTimeout(done, 20));
      inside--;
    };
    await Promise.all([withStoreFenced(dir, "0.10.0", change), withStoreFenced(dir, "0.10.0", change)]);
    await expect(withStoreFenced(dir, "0.10.0", () => Promise.reject(new Error("no")))).rejects.toThrow("no");
    holdStoreWriter(dir, who).release();
  });
});
