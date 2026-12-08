/**
 * #947: a lock left by a power cut on Windows. Windows has no Linux boot id, so a token names the
 * kernel's boot identifier and a tag of `MachineGuid` + host name instead, both from the
 * first-run boundary's native addon. A holder from an
 * earlier start of this machine is cleared; anything less still fails closed, as on Linux (#1197).
 * Runs on every platform: the native reader is replaced and `process.platform` reads "win32".
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const native = vi.hoisted((): { bootId: number | undefined; guid: string | undefined } => ({
  bootId: 0x2a,
  guid: "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
}));
/** A boot as the kernel names it: a GUID, here numbered so tests can say earlier and this. */
const bootGuid = (n: number) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
vi.mock("@orrery/protocol/first-run-fence", () => ({
  windowsBoot: () => {
    // The addon refuses, rather than guesses, when it cannot read either.
    if (native.bootId === undefined || native.guid === undefined) throw new Error("Windows first-run boot unavailable");
    return { bootId: bootGuid(native.bootId), machine: native.guid };
  },
}));

const realPlatform = process.platform;
const tagOf = (guid: string) => createHash("sha256").update(`${guid}\n${hostname()}`).digest("hex").slice(0, 16);
const bootName = (id: number) => bootGuid(id).replace(/-/g, "");
const THIS_MACHINE = tagOf("3f2504e0-4f89-11d3-9a0c-0305e82c3301");
const OTHER_MACHINE = tagOf("00000000-0000-4000-8000-000000000947");
const dirs: string[] = [];

beforeEach(() => {
  vi.resetModules();
  native.bootId = 0x2a;
  native.guid = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
  Object.defineProperty(process, "platform", { value: "win32" });
});
afterEach(async () => {
  Object.defineProperty(process, "platform", { value: realPlatform });
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

/** A token naming this test process: a pid that is alive here, as a reused pid is after a restart. */
async function leftBy(bytes: string, boot: number | undefined, machine = THIS_MACHINE) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-windows-"));
  dirs.push(dir);
  const lock = join(dir, ".store-format.lock");
  await mkdir(lock);
  const named = boot === undefined ? "" : `${bootName(boot)}-${machine}-`;
  await writeFile(join(lock, `owner.${process.pid}.${named}0b5e55ed-0000-4000-8000-000000000947.json`), bytes);
  return lock;
}
const holder = () => JSON.stringify({ pid: process.pid, at: Date.now(), host: hostname() });
async function takes(lock: string, recovery?: "provable") {
  const { withFileLock } = await import("../src/file-lock.js");
  return withFileLock(lock, async () => "written", { timeoutMs: 30, ...(recovery ? { recovery } : {}) });
}
const refused = { code: "STORE_LOCK_TIMEOUT" };

describe("a lock left by a power cut on Windows", () => {
  it("clears a readable token from an earlier start of this machine whose pid is alive again", async () => {
    await expect(takes(await leftBy(holder(), 0x29))).resolves.toBe("written");
  });

  it("clears a torn token from an earlier start of this machine", async () => {
    await expect(takes(await leftBy("", 0x29))).resolves.toBe("written");
  });

  it("keeps a live holder of this start", async () => {
    await expect(takes(await leftBy(holder(), 0x2a))).rejects.toMatchObject(refused);
    await expect(takes(await leftBy("", 0x2a))).rejects.toMatchObject(refused);
  });

  it("keeps a token from another machine, or with no start in its name", async () => {
    await expect(takes(await leftBy(holder(), 0x29, OTHER_MACHINE))).rejects.toMatchObject(refused);
    await expect(takes(await leftBy("", 0x29, OTHER_MACHINE))).rejects.toMatchObject(refused);
    await expect(takes(await leftBy(holder(), undefined))).rejects.toMatchObject(refused);
  });

  it("fails closed when the boot identifier or MachineGuid cannot be read natively", async () => {
    native.bootId = undefined;
    await expect(takes(await leftBy("", 0x29))).rejects.toMatchObject(refused);
    vi.resetModules();
    native.bootId = 0x2a;
    native.guid = undefined;
    await expect(takes(await leftBy("", 0x29))).rejects.toMatchObject(refused);
  });

  it("leaves it to a person under provable recovery", async () => {
    await expect(takes(await leftBy(holder(), 0x29), "provable")).rejects.toMatchObject(refused);
    await expect(takes(await leftBy("", 0x29), "provable")).rejects.toMatchObject(refused);
  });

  it("names this start and this machine in every new token", async () => {
    const { withFileLock } = await import("../src/file-lock.js");
    const dir = await mkdtemp(join(tmpdir(), "orrery-lock-windows-"));
    dirs.push(dir);
    const lock = join(dir, "x.lock");
    await withFileLock(lock, async () => {
      expect(await readdir(lock)).toEqual([
        expect.stringMatching(new RegExp(`^owner\\.${process.pid}\\.${bootName(0x2a)}-${THIS_MACHINE}-`)),
      ]);
    });
  });
});
