/**
 * #2491: a process ended at any step of a first start, or of taking or releasing a lock, leaves
 * nothing that keeps the next start out, and neither does a disk that fills up at any step (#2607); and two live processes still never hold one lock, also
 * beside a release from before this, which takes it in two steps.
 */
import { spawn } from "node:child_process";
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { enterStoreFormat, workspaceIdentity } from "@orrery/store";
import { childBundle } from "@orrery/testing/child-bundle";
import { livenessDomain, withFileLock } from "../src/file-lock.js";

const entry = fileURLToPath(new URL("./interrupted-start-child.ts", import.meta.url));
const preload = new URL("./interrupted-start-preload.mjs", import.meta.url).href;
/** The mode this build gives a lock it has not filled yet; macOS drops the sticky bit. */
const UNFILLED = process.platform === "darwin" ? 0o600 : 0o1500;
const posix = process.platform !== "win32";
/** Above every pid a system gives out. */
const DEAD = 2_147_483_647;

const dirs: string[] = [];
async function scratch(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-interrupted-"));
  dirs.push(dir);
  return dir;
}
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

interface Ended {
  code: number | null;
  /** Ended by the preload: SIGKILL, which Windows reports as exit code 1 with nothing on stderr. */
  killed: boolean;
  out: string;
  err: string;
}
function child(args: string[], env: Record<string, string> = {}): Promise<Ended> {
  const bundled = childBundle(basename(entry, ".ts"), { entries: { main: entry } })?.main;
  const run = bundled ? [bundled] : ["--import", "tsx", entry];
  return new Promise((resolve, reject) => {
    const started = spawn(process.execPath, ["--import", preload, ...run, ...args], {
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, INTERRUPT_ROOT: args[1]!, ...env },
    });
    let out = "";
    let err = "";
    started.stdout.on("data", (chunk: Buffer) => (out += chunk.toString()));
    started.stderr.on("data", (chunk: Buffer) => (err += chunk.toString()));
    started.on("error", reject);
    started.on("close", (code, signal) =>
      resolve({ code, killed: signal === "SIGKILL" || (!posix && code === 1 && !err), out, err }),
    );
  });
}
/** What ended processes leave beside a lock is tidied, and the lock itself is free. */
const strays = async (dir: string) => (await readdir(dir)).filter((name) => /\.lock$/.test(name));

/** The changes that need free space, as the preload tells them from the others. */
const GROWS = /^(?:mkdir|writeFile|appendFile|open|link|copyFile|symlink)/;
/** What a change was made to, without the pid and the random part of its name. */
const target = (change: string) =>
  change.replace(/^.* /, "").replace(/owner\.\d+|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}/g, "*");

describe("a first start that meets trouble at any one of its file changes", () => {
  let changes: string[];
  beforeAll(async () => {
    const dir = await scratch();
    const log = join(await scratch(), "log");
    expect(await child(["start", dir], { INTERRUPT_LOG: log })).toMatchObject({ code: 0, err: "" });
    changes = (await readFile(log, "utf8")).trim().split("\n");
  });

  it.each([
    ["ended before it", "0", ""],
    ["ended with a file it wrote left empty", "1", ""],
    ["with the disk full from there on, #2607", "0", "all"],
    ["with room left for names only from there on, #2607", "0", "names"],
  ])(
    "is followed by a start that works (%s)",
    async (_, torn, full) => {
      // Two locks of the store, the credentials' lock, the format marker and the identity.
      expect(changes.length).toBeGreaterThan(posix ? 30 : 20);
      const points = changes.flatMap((change, i) => (torn === "0" || change.startsWith("writeFile") ? [i] : []));
      expect(points.length).toBeGreaterThan(2);
      const failed: unknown[] = [];
      const worker = async () => {
        for (let i = points.shift(); i !== undefined; i = points.shift()) {
          const dir = await scratch();
          const hits = join(await scratch(), "hits");
          const trouble = {
            INTERRUPT_AT: String(i + 1),
            INTERRUPT_TORN: torn,
            INTERRUPT_FULL: full,
            INTERRUPT_HITS: hits,
          };
          const first = await child(["start", dir], trouble);
          const next = await Promise.race([
            child(["start", dir]),
            new Promise<string>((resolve) => setTimeout(resolve, 15_000, "still waiting").unref()),
          ]);
          let met = first.killed;
          let hit: string | undefined;
          if (full) {
            // The start failed at the first change from there on that needs space, and in `names`
            // mode after it made that file and left it empty. Where no such change was left, it worked.
            hit = (await readFile(hits, "utf8").catch(() => "")).split("\n")[0]!;
            const grows = changes.slice(i).find((change) => GROWS.test(change));
            const how = full === "names" && /^(?:writeFile|open)/.test(grows ?? "") ? "empty " : "refused ";
            met = grows
              ? hit.startsWith(how) && target(hit) === target(grows) && first.code !== 0 && first.err.includes("ENOSPC")
              : hit === "" && first.code === 0;
          }
          const works = met && typeof next === "object" && next.code === 0;
          if (!works) failed.push({ before: changes[i], hit, first, next });
          const id = works && (await readFile(join(dir, ".orrery", "workspace-identity", "id"), "utf8"));
          if (works && (await workspaceIdentity(join(dir, ".orrery"))) !== String(id).trim())
            failed.push({ before: changes[i], identity: id });
        }
      };
      await Promise.all([worker(), worker(), worker(), worker()]);
      expect(failed).toEqual([]);
    },
    120_000,
  );
});

describe("a lock contended while its processes are ended", () => {
  it("is never held twice, beside a release that takes it in two steps", { timeout: 120_000 }, async () => {
    const dir = join(await scratch(), "store");
    await mkdir(dir);
    const ends: Ended[] = [];
    // The older release's processes are never ended: what they would leave is not recoverable.
    const old = (umask: string) => child(["contend", dir, "old", "60", umask]);
    const churn = async () => {
      for (let i = 0; i < 12; i++) {
        const at = String(1 + Math.floor(Math.random() * 40));
        // Not between clearing an ended holder's token and its directory, the one step left open.
        ends.push(await child(["contend", dir, "new", "30"], { INTERRUPT_AT: at, INTERRUPT_NOT: "rmdir /x.lock" }));
      }
    };
    const whole = await Promise.all([
      old("027"),
      old("077"),
      child(["contend", dir, "new", "60"]),
      churn(),
      churn(),
      churn(),
    ]);
    for (const end of whole.slice(0, 3) as Ended[]) expect(end).toMatchObject({ code: 0, err: "" });
    expect(ends.filter((end) => !end.killed && end.code !== 0)).toEqual([]);
    expect(ends.some((end) => end.killed)).toBe(true);
    await withFileLock(join(dir, "x.lock"), async () => undefined);
  });
});

describe.runIf(posix)("an empty lock directory", () => {
  const holder = (pid: number, host = hostname()) =>
    JSON.stringify({ pid, at: Date.now(), host, ...(livenessDomain() ? { domain: livenessDomain() } : {}) });
  /** The claim a process makes beside `x.lock`: found by letting one be made, so its name is the real one. */
  async function claimed(dir: string, contents: string) {
    const log = join(await scratch(), "log");
    await child(["contend", dir, "new", "1"], { INTERRUPT_AT: "2", INTERRUPT_LOG: log });
    const name = (await strays(dir)).find((stray) => stray !== "x.lock");
    await writeFile(join(dir, name!, `owner.${DEAD}.0b5e55ed-0000-4000-8000-000000002491.json`), contents);
    return name!;
  }
  const lockIn = async (mode: number) => {
    const dir = join(await scratch(), "store");
    await mkdir(join(dir, "x.lock"), { recursive: true });
    await chmod(join(dir, "x.lock"), mode);
    return { dir, lock: join(dir, "x.lock") };
  };
  const takes = (lock: string) => withFileLock(lock, async () => "taken", { timeoutMs: 40 });

  // On macOS the builds before this one left 0500, which a rename there cannot replace: it is filled in place.
  it.each([
    ["this build's", UNFILLED],
    ...(process.platform === "darwin" ? [["the preceding build's", 0o500] as const] : []),
  ] as const)("left by %s ended process is taken over, and nothing of it stays", async (_, mode) => {
    const { dir, lock } = await lockIn(mode);
    await claimed(dir, holder(DEAD));
    await expect(takes(lock)).resolves.toBe("taken");
    expect(await strays(dir)).toEqual([]);
    await expect(takes(lock)).resolves.toBe("taken");
  });

  it.each([
    ["is alive", () => holder(process.pid)],
    ["is on another host", () => holder(DEAD, "another-host")],
  ])("whose maker %s is left to it", async (_, contents) => {
    const { dir, lock } = await lockIn(UNFILLED);
    const claim = await claimed(dir, contents());
    await expect(takes(lock)).rejects.toMatchObject({ code: "STORE_LOCK_TIMEOUT" });
    expect((await readdir(dir)).sort()).toEqual([claim, "x.lock"].sort());
    expect((await lstat(lock)).mode & 0o7777).toBe(UNFILLED);
  });

  // 0277 also takes the owner's write permission away, as this build's mark does.
  it.each([0o002, 0o022, 0o027, 0o077, ...(process.platform === "linux" ? [0o277] : [])])(
    "an older release made under umask %o is left alone, and the refusal says what to do",
    async (umask) => {
      const { dir, lock } = await lockIn(UNFILLED);
      await claimed(dir, holder(DEAD));
      await rm(lock, { recursive: true });
      const before = process.umask(umask);
      try {
        await mkdir(lock);
      } finally {
        process.umask(before);
      }
      const mode = (await lstat(lock)).mode;
      await expect(takes(lock)).rejects.toThrow(
        /Stop every Orrery process that uses it, then remove that empty directory/,
      );
      expect(await strays(dir)).toEqual(["x.lock"]);
      expect((await lstat(lock)).mode).toBe(mode);
    },
  );
});

describe("what an ended first start leaves in the store", () => {
  it("a format marker never renamed into place is not a store from before 0.7", async () => {
    const dir = await scratch();
    const staged = "store-format.json.0b5e55ed-0000-4000-8000-000000002491.tmp";
    await writeFile(join(dir, staged), "{");
    expect(await enterStoreFormat(dir, { appVersion: "0.11.0", mode: "write" })).toMatchObject({ status: "fresh" });
    expect(await readdir(dir)).not.toContain(staged);
  });

  it("an identity published without its marker is kept and marked", async () => {
    const dir = await scratch();
    const id = await workspaceIdentity(dir);
    await rm(join(dir, ".workspace-identified"));
    expect(await workspaceIdentity(dir)).toBe(id);
    expect(await readFile(join(dir, ".workspace-identified"), "utf8")).toBe("1\n");
  });

  it("a damaged identity without its marker is still refused", async () => {
    const dir = await scratch();
    await workspaceIdentity(dir);
    await rm(join(dir, ".workspace-identified"));
    await writeFile(join(dir, "workspace-identity", "id"), "broken");
    await expect(workspaceIdentity(dir)).rejects.toThrow("repair");
  });
});
