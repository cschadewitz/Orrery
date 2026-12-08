/**
 * #103: the lock heartbeat, and holders whose pid cannot be probed from here.
 *
 * A holder touches its own owner token while it holds the lock. A contender that times out
 * reports what it saw of the holder (where it ran, and whether its heartbeat moved while it
 * watched) in `details.holder` of `STORE_LOCK_TIMEOUT`. That is evidence for a person: no lock is
 * ever taken because a heartbeat stopped. A token from this host name but another pid namespace,
 * or from another machine that shares the host name, is never pid-probed and never cleared.
 */
import { mkdir, mkdtemp, readdir, readFile, rm, stat, utimes, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { LOCK_HEARTBEAT_MS, LOCK_SILENT_AFTER_MS, livenessDomain, machineTag, withFileLock } from "../src/file-lock.js";

const DEAD_PID = 2147483647;
const THIS_DOMAIN = livenessDomain();
const THIS_BOOT_ID = /^linux:([0-9a-f-]{36}):/i.exec(THIS_DOMAIN ?? "")?.[1]?.toLowerCase();
const OTHER_BOOT_ID = "00000000-0000-4000-8000-000000000103";
const OTHER_MACHINE = "0123456789abcdef";
const linux = THIS_DOMAIN !== null && machineTag() !== null;
const LONG_AGO = new Date("2020-01-01T00:00:00Z");
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

async function lockDir() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-heartbeat-"));
  dirs.push(dir);
  return join(dir, "catalog.lock");
}
async function leftBy(holder: Record<string, unknown>) {
  const lock = await lockDir();
  await mkdir(lock);
  const token = join(lock, `owner.${String(holder.pid)}.0b5e55ed-0000-4000-8000-000000000103.json`);
  const bytes = JSON.stringify(holder);
  await writeFile(token, bytes);
  await utimes(token, LONG_AGO, LONG_AGO);
  return { lock, token, bytes };
}
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

describe("the holder's heartbeat", () => {
  it("records the machine and the beat, and moves the token's time while the lock is held", async () => {
    const lock = await lockDir();
    await withFileLock(lock, async () => {
      const [name] = await readdir(lock);
      const token = join(lock, name!);
      const holder = JSON.parse(await readFile(token, "utf8")) as Record<string, unknown>;
      expect(holder).toMatchObject({ pid: process.pid, host: hostname(), beat: LOCK_HEARTBEAT_MS });
      if (machineTag()) expect(holder.machine).toBe(machineTag());
      await utimes(token, LONG_AGO, LONG_AGO);
      await sleep(LOCK_HEARTBEAT_MS * 2.5);
      expect((await stat(token)).mtimeMs).toBeGreaterThan(LONG_AGO.getTime());
    });
    await expect(readdir(join(lock, ".."))).resolves.toEqual([]);
  }, 15_000);

  it("stops when the lock is released, and a touch never recreates a removed token", async () => {
    const lock = await lockDir();
    await withFileLock(lock, async () => sleep(LOCK_HEARTBEAT_MS * 1.5));
    await sleep(LOCK_HEARTBEAT_MS * 1.5);
    await expect(readdir(join(lock, ".."))).resolves.toEqual([]);
  }, 15_000);
});

describe("holders whose pid means nothing here", () => {
  it.runIf(linux)("never clears a dead-looking pid from another pid namespace of this boot", async () => {
    const domain = `linux:${THIS_BOOT_ID}:pid:[1]`;
    expect(domain).not.toBe(THIS_DOMAIN);
    const { lock, token, bytes } = await leftBy({ pid: DEAD_PID, at: 0, host: hostname(), domain });
    await expect(withFileLock(lock, async () => "written", { timeoutMs: 30 })).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      details: { holder: { where: "other-namespace", host: hostname(), pid: DEAD_PID, heartbeat: "none" } },
    });
    expect(await readFile(token, "utf8")).toBe(bytes);
  });

  it.runIf(linux)("never clears another machine's token that shares this host name", async () => {
    const domain = `linux:${OTHER_BOOT_ID}:pid:[4026531836]`;
    const { lock, token, bytes } = await leftBy({
      pid: DEAD_PID,
      at: 0,
      host: hostname(),
      domain,
      machine: OTHER_MACHINE,
      beat: LOCK_HEARTBEAT_MS,
    });
    await expect(withFileLock(lock, async () => "written", { timeoutMs: 30 })).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      details: { holder: { where: "other-machine", heartbeat: "not-watched" } },
    });
    expect(await readFile(token, "utf8")).toBe(bytes);
  });

  it.runIf(linux)("still clears this machine's token from an earlier boot", async () => {
    const domain = `linux:${OTHER_BOOT_ID}:pid:[4026531836]`;
    const { lock } = await leftBy({ pid: process.pid, at: 0, host: hostname(), domain, machine: machineTag() });
    await expect(withFileLock(lock, async () => "written", { timeoutMs: 30 })).resolves.toBe("written");
  });

  it("never clears a token with a domain this process cannot read", async () => {
    const { lock, token, bytes } = await leftBy({ pid: DEAD_PID, at: 0, host: hostname(), domain: "darwin:unknown" });
    await expect(withFileLock(lock, async () => "written", { timeoutMs: 30 })).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      details: { holder: { where: "other-machine" } },
    });
    expect(await readFile(token, "utf8")).toBe(bytes);
  });
});

describe("what a contender reports when it times out", () => {
  it("a live holder's heartbeat is seen beating", async () => {
    const lock = await lockDir();
    let release!: () => void;
    const released = new Promise<void>((r) => (release = r));
    let entered!: () => void;
    const holding = new Promise<void>((r) => (entered = r));
    const holder = withFileLock(lock, async () => {
      entered();
      await released;
    });
    await holding;
    try {
      await expect(
        withFileLock(lock, async () => "written", { timeoutMs: LOCK_HEARTBEAT_MS * 2.5 }),
      ).rejects.toMatchObject({
        code: "STORE_LOCK_TIMEOUT",
        details: { holder: { where: "here", pid: process.pid, heartbeat: "beating" } },
      });
    } finally {
      release();
      await holder;
    }
  }, 15_000);

  it("a holder whose heartbeat stood still the whole wait is reported silent, and still not cleared", async () => {
    const { lock, token, bytes } = await leftBy({
      pid: DEAD_PID,
      at: 0,
      host: "orrery-test-other-host.invalid",
      beat: LOCK_HEARTBEAT_MS,
    });
    const error = await withFileLock(lock, async () => "written", { timeoutMs: LOCK_SILENT_AFTER_MS + 300 }).catch(
      (e: unknown) => e,
    );
    expect(error).toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      details: { holder: { where: "other-host", host: "orrery-test-other-host.invalid", heartbeat: "silent" } },
    });
    expect((error as { details: { holder: { watchedMs: number } } }).details.holder.watchedMs).toBeGreaterThanOrEqual(
      LOCK_SILENT_AFTER_MS,
    );
    expect(await readFile(token, "utf8")).toBe(bytes);
  }, 15_000);

  it.each([
    ["null", "null"],
    ["a number", "42"],
    ["an array", "[1]"],
    ["a string", '"holder"'],
  ])(
    "a holder record that is %s stays unknown evidence and still times out with the typed error",
    async (_name, bytes) => {
      const lock = await lockDir();
      await mkdir(lock);
      const token = join(lock, "owner.7.0b5e55ed-0000-4000-8000-000000000103.json");
      await writeFile(token, bytes);
      await expect(withFileLock(lock, async () => "written", { timeoutMs: 20 })).rejects.toMatchObject({
        code: "STORE_LOCK_TIMEOUT",
        details: { holder: { where: "unknown", heartbeat: "none" } },
      });
      expect(await readFile(token, "utf8")).toBe(bytes);
    },
  );

  it("an empty lock directory names no holder", async () => {
    const lock = await lockDir();
    await mkdir(lock);
    await expect(withFileLock(lock, async () => "written", { timeoutMs: 20 })).rejects.toMatchObject({
      code: "STORE_LOCK_TIMEOUT",
      details: { holder: { where: "unknown", heartbeat: "none" } },
    });
  });
});
