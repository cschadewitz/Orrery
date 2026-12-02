/**
 * The user-memory home (#1394, incubating flag `project-memory`): one per OS account, outside
 * every workspace store, holding only its owner's entries placed everywhere.
 */
import { chmod, mkdir, mkdtemp, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { MemoryEntryInput, MemoryEventInput } from "@orca/core";
import { fileStores, openUserMemoryHome, userMemoryHomeDir, USER_MEMORY_HOME } from "@orca/store";

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
async function tmp(): Promise<string> {
  const d = await mkdtemp(join(tmpdir(), "orca-user-memory-"));
  dirs.push(d);
  return d;
}

const casey = { kind: "user", principal: "casey" } as const;
const added = (id: string, overrides: Partial<MemoryEntryInput> = {}): MemoryEventInput => ({
  type: "memory.added",
  origin: { kind: "person", actor: "casey" },
  payload: {
    entry: {
      id,
      kind: "preference",
      owner: casey,
      place: { kind: "everywhere" },
      text: `text of ${id}`,
      sources: [{ kind: "statement", ref: "casey" }],
      trust: "stated",
      level: "L1",
      status: "active",
      visibility: "private",
      validFrom: "2026-12-02T00:00:00Z",
      supersedes: [],
      copies: [],
      origin: { kind: "person", actor: "casey" },
      createdAt: "2026-12-02T00:00:00Z",
      updatedAt: "2026-12-02T00:00:00Z",
      ...overrides,
    } as never,
  },
});

describe("userMemoryHomeDir", () => {
  it("is the account's state directory on each platform, and nothing without an absolute base", () => {
    expect(userMemoryHomeDir({ platform: "linux", home: "/home/c", env: {} })).toBe(
      join("/home/c", ".local", "state", USER_MEMORY_HOME),
    );
    expect(userMemoryHomeDir({ platform: "linux", home: "/home/c", env: { XDG_STATE_HOME: "/s" } })).toBe(
      join("/s", USER_MEMORY_HOME),
    );
    expect(userMemoryHomeDir({ platform: "linux", home: "/home/c", env: { XDG_STATE_HOME: "rel" } })).toBe(
      join("/home/c", ".local", "state", USER_MEMORY_HOME),
    );
    expect(userMemoryHomeDir({ platform: "darwin", home: "/Users/c", env: {} })).toBe(
      join("/Users/c", "Library", "Application Support", USER_MEMORY_HOME),
    );
    expect(userMemoryHomeDir({ platform: "linux", home: "relative", env: {} })).toBeUndefined();
    expect(userMemoryHomeDir({ platform: "win32", home: "/x", env: {} })).toBeUndefined();
    expect(userMemoryHomeDir({ platform: "win32", home: "/x", env: { LOCALAPPDATA: "rel" } })).toBeUndefined();
  });
});

describe("the user-memory home", () => {
  it("lets every workspace of its owner read what one of them wrote, and keeps it out of their stores", async () => {
    const root = await tmp();
    const home = join(root, "state", USER_MEMORY_HOME);
    const [wsA, wsB] = [join(root, "ws-a"), join(root, "ws-b")];
    // Two daemons, one per workspace, each with its own store and its own handle on the home.
    const a = await openUserMemoryHome(home, "casey");
    const b = await openUserMemoryHome(home, "casey");
    expect(b.id).toBe(a.id);
    expect(a.id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    await fileStores(wsA).memory!.append("ws-a", added("mem_ws", { place: { kind: "project", workspace: "ws-a" } }));
    await a.append(added("mem_1"));
    await b.append(added("mem_2"));
    expect(Object.keys((await b.state()).entries).sort()).toEqual(["mem_1", "mem_2"]);
    expect(Object.keys((await a.state()).entries).sort()).toEqual(["mem_1", "mem_2"]);
    expect((await a.read()).map((e) => e.seq)).toEqual([0, 1]);
    expect(await readdir(join(home, "memory"))).toEqual([`${a.id}.jsonl`]);
    expect(await fileStores(wsB).memory!.list()).toEqual([]);
    expect(await fileStores(wsA).memory!.list()).toEqual(["ws-a"]);
  });

  it("is no other owner's: another principal is refused, and another account's home is its own", async () => {
    const root = await tmp();
    const home = join(root, USER_MEMORY_HOME);
    const mine = await openUserMemoryHome(home, "casey");
    await mine.append(added("mem_1"));
    await expect(openUserMemoryHome(home, "robin")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    await expect(openUserMemoryHome(home, "")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    await expect(openUserMemoryHome("relative/home", "casey")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    const theirs = await openUserMemoryHome(join(root, "other-account", USER_MEMORY_HOME), "robin");
    expect(theirs.id).not.toBe(mine.id);
    expect(await theirs.read()).toEqual([]);
    expect(Object.keys((await openUserMemoryHome(home, "casey").then((h) => h.state())).entries)).toEqual(["mem_1"]);
  });

  it("never rebinds an initialized home: lost or damaged metadata is refused, not treated as new", async () => {
    const root = await tmp();
    const damage: [string, (home: string) => Promise<void>][] = [
      ["a lost owner record", (home) => rm(join(home, "identity", "owner"))],
      ["an empty owner record", (home) => writeFile(join(home, "identity", "owner"), "", { mode: 0o600 })],
      ["a lost identity", (home) => rm(join(home, "identity", "id"))],
      ["a damaged identity", (home) => writeFile(join(home, "identity", "id"), "not-a-uuid\n", { mode: 0o600 })],
      ["a lost identity directory", (home) => rm(join(home, "identity"), { recursive: true })],
      ["a lost marker", (home) => rm(join(home, ".initialized"))],
    ];
    for (const [name, harm] of damage) {
      const home = join(root, name.replaceAll(" ", "-"));
      const opened = await openUserMemoryHome(home, "casey");
      await opened.append(added("mem_1"));
      await harm(home);
      for (const principal of ["casey", "robin"])
        await expect(openUserMemoryHome(home, principal), name).rejects.toMatchObject({
          code: "MEMORY_INVALID",
          details: { reason: "damaged" },
        });
      // The journal is still there, untouched, for an explicit repair.
      expect(await readdir(join(home, "memory")), name).toEqual([`${opened.id}.jsonl`]);
    }
  });

  it("fails closed after an interrupted first initialization", async () => {
    const root = await tmp();
    const steps: [string, (home: string) => Promise<void>][] = [
      ["marker only", async (home) => writeFile(join(home, ".initialized"), "1\n", { mode: 0o600 })],
      [
        "marker and identity directory",
        async (home) => {
          await writeFile(join(home, ".initialized"), "1\n", { mode: 0o600 });
          await mkdir(join(home, "identity"), { mode: 0o700 });
        },
      ],
      [
        "owner recorded, no identity yet",
        async (home) => {
          await writeFile(join(home, ".initialized"), "1\n", { mode: 0o600 });
          await mkdir(join(home, "identity"), { mode: 0o700 });
          await writeFile(join(home, "identity", "owner"), "casey\n", { mode: 0o600 });
        },
      ],
      ["a journal without a marker", (home) => mkdir(join(home, "memory"), { mode: 0o700 })],
      ["an identity without a marker", (home) => mkdir(join(home, "identity"), { mode: 0o700 })],
    ];
    for (const [name, leave] of steps) {
      const home = join(root, name.replaceAll(" ", "-").replaceAll(",", ""));
      await mkdir(home, { mode: 0o700 });
      await leave(home);
      await expect(openUserMemoryHome(home, "casey"), name).rejects.toMatchObject({
        code: "MEMORY_INVALID",
        details: { reason: "damaged" },
      });
    }
  });

  it("keeps only its owner's entries placed everywhere", async () => {
    const home = await openUserMemoryHome(join(await tmp(), USER_MEMORY_HOME), "casey");
    for (const overrides of [
      { owner: { kind: "shared" } },
      { owner: { kind: "user", principal: "robin" } },
      { place: { kind: "project", workspace: "ws-a" } },
      { place: { kind: "repo", repo: "github.com/o/r" } },
    ] as Partial<MemoryEntryInput>[])
      await expect(home.append(added("mem_x", overrides))).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    expect(await home.read()).toEqual([]);
    await home.append(added("mem_1"));
    await home.append({
      type: "memory.forgotten",
      origin: { kind: "person", actor: "casey" },
      payload: { entryId: "mem_1" },
    });
    expect(await home.purge("mem_1")).toBe(1);
    await home.append(added("mem_2", { text: "token sk-secret-value" }), { secrets: ["sk-secret-value"] });
    expect((await home.state()).entries.mem_2!.text).toBe("token [REDACTED]");
    expect(JSON.stringify(await home.read())).not.toContain("text of mem_1");
  });

  it("checks and appends one detached copy of the input", async () => {
    const home = await openUserMemoryHome(join(await tmp(), USER_MEMORY_HOME), "casey");
    const input = added("mem_1");
    let reads = 0;
    const shifty = {
      ...input,
      get payload() {
        const payload = structuredClone((input as Extract<MemoryEventInput, { type: "memory.added" }>).payload);
        if (reads++ > 0) payload.entry.owner = { kind: "user", principal: "robin" };
        return payload;
      },
    } as MemoryEventInput;
    await home.append(shifty);
    expect((await home.state()).entries.mem_1!.owner).toEqual(casey);
  });

  it.skipIf(process.platform === "win32")(
    "is closed to everyone but its owner, and refuses a home that is not",
    async () => {
      const root = await tmp();
      const home = join(root, USER_MEMORY_HOME);
      const opened = await openUserMemoryHome(home, "casey");
      await opened.append(added("mem_1"));
      expect((await stat(home)).mode & 0o077).toBe(0);
      expect((await stat(join(home, "identity"))).mode & 0o077).toBe(0);
      for (const file of ["identity/id", "identity/owner", ".initialized"])
        expect((await stat(join(home, file))).mode & 0o077).toBe(0);
      await chmod(home, 0o755);
      await expect(openUserMemoryHome(home, "casey")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
      await chmod(home, 0o700);
      await chmod(join(home, "identity", "owner"), 0o644);
      await expect(openUserMemoryHome(home, "casey")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    },
  );
});
