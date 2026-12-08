/**
 * The user-memory home (#1394, incubating flag `project-memory`): one per OS account, outside
 * every workspace store, holding only its owner's entries placed everywhere.
 */
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { MemoryEntryInput, MemoryEventInput } from "@orrery/core";
import {
  fileStores,
  openUserMemoryHome,
  restoreUserMemoryHome,
  userMemoryHomeDir,
  USER_MEMORY_HOME,
  type PrivateCopyBackend,
} from "@orrery/store";

const dirs: string[] = [];
afterEach(async () => {
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
async function tmp(): Promise<string> {
  const d = await mkdtemp(join(tmpdir(), "orrery-user-memory-"));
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

/**
 * The Windows rules, with a recording stand-in for the native boundary. What Windows itself
 * assigns and refuses is proven natively by .github/workflows/windows-user-memory-home.yml.
 */
describe("the user-memory home's privacy backend (Windows rules)", () => {
  function standIn(refuse: (path: string) => boolean = () => false) {
    const calls: string[] = [];
    const privacy: PrivateCopyBackend = {
      async mkdir(path) {
        calls.push(`mkdir ${path}`);
        await mkdir(path); // create-only, as the boundary is
      },
      privateRoot(path) {
        calls.push(`root ${path}`);
        return Promise.resolve(!refuse(path));
      },
      privateEntry(path, kind) {
        calls.push(`${kind} ${path}`);
        return Promise.resolve(!refuse(path));
      },
    };
    return { calls, privacy };
  }

  it("refuses to open or restore a Windows home without the boundary, creating nothing", async () => {
    const root = await tmp();
    const home = join(root, USER_MEMORY_HOME);
    await expect(openUserMemoryHome(home, "casey", { platform: "win32" })).rejects.toMatchObject({
      code: "MEMORY_INVALID",
      details: { reason: "unverified" },
    });
    const file = join(root, "home.backup");
    await (await openUserMemoryHome(join(root, "src", USER_MEMORY_HOME), "casey")).backup(file);
    await expect(restoreUserMemoryHome(file, home, "casey", { platform: "win32" })).rejects.toMatchObject({
      details: { reason: "unverified" },
    });
    expect((await readdir(root)).sort()).toEqual(["home.backup", "src"]);
  });

  it("creates every home directory through the boundary and checks each part on every open", async () => {
    const root = await tmp();
    const home = join(root, "Local", USER_MEMORY_HOME);
    const { calls, privacy } = standIn();
    const opened = await openUserMemoryHome(home, "casey", { platform: "win32", privacy });
    await opened.append(added("mem_1"));
    expect(calls.filter((call) => call.startsWith("mkdir"))).toEqual([
      `mkdir ${home}`,
      `mkdir ${join(home, "identity")}`,
    ]);
    calls.length = 0;
    const again = await openUserMemoryHome(home, "casey", { platform: "win32", privacy });
    expect(again.id).toBe(opened.id);
    expect(calls).toEqual([
      `root ${home}`,
      `file ${join(home, ".initialized")}`,
      `dir ${join(home, "identity")}`,
      `file ${join(home, "identity", "owner")}`,
      `file ${join(home, "identity", "id")}`,
    ]);
  });

  it("refuses a home, or any part of it, that the boundary says is not private", async () => {
    const root = await tmp();
    const home = join(root, USER_MEMORY_HOME);
    await openUserMemoryHome(home, "casey", { platform: "win32", privacy: standIn().privacy });
    for (const part of ["", ".initialized", "identity", join("identity", "owner"), join("identity", "id")]) {
      const bad = join(home, part).replace(/[\\/]$/, "");
      const { privacy } = standIn((path) => path === bad);
      await expect(openUserMemoryHome(home, "casey", { platform: "win32", privacy }), part).rejects.toMatchObject({
        code: "MEMORY_INVALID",
      });
    }
  });

  it("adopts nothing: an existing directory is checked, never created over", async () => {
    const root = await tmp();
    const home = join(root, USER_MEMORY_HOME);
    await mkdir(home);
    const { calls, privacy } = standIn((path) => path === home);
    await expect(openUserMemoryHome(home, "casey", { platform: "win32", privacy })).rejects.toMatchObject({
      code: "MEMORY_INVALID",
    });
    expect(calls).toEqual([`root ${home}`]);
  });

  it("restores through the boundary: the staging home and its folders are made private", async () => {
    const root = await tmp();
    const source = await openUserMemoryHome(join(root, "a", USER_MEMORY_HOME), "casey");
    await source.append(added("mem_1"));
    const file = join(root, "home.backup");
    await source.backup(file);
    const { calls, privacy } = standIn();
    const target = join(root, "b", USER_MEMORY_HOME);
    const restored = await restoreUserMemoryHome(file, target, "casey", { platform: "win32", privacy });
    expect(await restored.read()).toEqual(await source.read());
    const made = calls.filter((call) => call.startsWith("mkdir")).map((call) => call.slice(6));
    expect(made).toHaveLength(3);
    expect(made[0]).toMatch(new RegExp(`${USER_MEMORY_HOME}\\.restore-[0-9a-f-]{36}$`));
    expect(made.slice(1)).toEqual([join(made[0]!, "identity"), join(made[0]!, "memory")]);
    expect(calls).toContain(`root ${target}`);
  });
});

describe("backing up and restoring the user-memory home", () => {
  it("round-trips owner, identity and journal, owner-only, into a new place", async () => {
    const root = await tmp();
    const home = await openUserMemoryHome(join(root, "a", USER_MEMORY_HOME), "casey");
    await home.append(added("mem_1"));
    await home.append(added("mem_2", { text: "kept" }));
    await home.append({
      type: "memory.forgotten",
      origin: { kind: "person", actor: "casey" },
      payload: { entryId: "mem_1" },
    });
    await home.purge("mem_1");
    const file = join(root, "home.backup");
    await home.backup(file);
    if (process.platform !== "win32") expect((await stat(file)).mode & 0o077).toBe(0);
    expect(await readFile(file, "utf8")).not.toContain("text of mem_1");
    // The original is lost; the backup brings back the same home.
    const target = join(root, "b", USER_MEMORY_HOME);
    const restored = await restoreUserMemoryHome(file, target, "casey");
    expect(restored.id).toBe(home.id);
    expect(await restored.read()).toEqual(await home.read());
    expect(await restored.state()).toEqual(await home.state());
    await restored.append(added("mem_3"));
    expect((await restored.read()).map((e) => e.seq)).toEqual([0, 1, 2, 3]);
    if (process.platform !== "win32")
      for (const path of ["", "identity", "identity/owner", "identity/id", "memory", `memory/${home.id}.jsonl`])
        expect((await stat(join(target, path))).mode & 0o077, path).toBe(0);
    expect((await readdir(join(root, "b"))).sort()).toEqual([USER_MEMORY_HOME]);
    // A later purge of the live home does not reach the backup taken before it.
    await home.append({
      type: "memory.forgotten",
      origin: { kind: "person", actor: "casey" },
      payload: { entryId: "mem_2" },
    });
    await home.purge("mem_2");
    expect(await readFile(file, "utf8")).toContain("kept");
  });

  it("never overwrites a backup file, and refuses another owner, a non-empty target or a bad file", async () => {
    const root = await tmp();
    const home = await openUserMemoryHome(join(root, "a", USER_MEMORY_HOME), "casey");
    await home.append(added("mem_1"));
    const file = join(root, "home.backup");
    await home.backup(file);
    const before = await readFile(file);
    await expect(home.backup(file)).rejects.toMatchObject({ code: "EEXIST" });
    expect(await readFile(file)).toEqual(before);
    await expect(restoreUserMemoryHome(file, join(root, "x"), "robin")).rejects.toMatchObject({
      code: "MEMORY_INVALID",
    });
    await expect(restoreUserMemoryHome(file, home.dir, "casey")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    const bad = join(root, "bad.backup");
    for (const text of ["not json", JSON.stringify({ format: "other" })]) {
      await writeFile(bad, text, { mode: 0o600 });
      await expect(restoreUserMemoryHome(bad, join(root, "y"), "casey")).rejects.toMatchObject({
        code: "MEMORY_INVALID",
      });
    }
    const parsed = JSON.parse(before.toString("utf8")) as { events: { seq: number }[] };
    parsed.events[0]!.seq = 5;
    await writeFile(bad, JSON.stringify(parsed), { mode: 0o600 });
    await expect(restoreUserMemoryHome(bad, join(root, "z"), "casey")).rejects.toMatchObject({
      code: "MEMORY_INVALID",
    });
    // Nothing was put in place by a refused restore.
    expect((await readdir(root)).sort()).toEqual(["a", "bad.backup", "home.backup"]);
    // An empty directory is a place to restore into.
    await mkdir(join(root, "empty"), { mode: 0o700 });
    expect((await restoreUserMemoryHome(file, join(root, "empty"), "casey")).id).toBe(home.id);
  });

  it("takes a backup no concurrent append lands halfway through", async () => {
    const root = await tmp();
    const dir = join(root, USER_MEMORY_HOME);
    const home = await openUserMemoryHome(dir, "casey");
    const other = await openUserMemoryHome(dir, "casey");
    const files = Array.from({ length: 4 }, (_, i) => join(root, `b${i}.backup`));
    await Promise.all([
      ...Array.from({ length: 8 }, (_, i) => other.append(added(`mem_${i}`))),
      ...files.map((file) => home.backup(file)),
    ]);
    for (const [i, file] of files.entries()) {
      const restored = await restoreUserMemoryHome(file, join(root, `r${i}`), "casey");
      const events = await restored.read();
      expect(events.map((e) => e.seq)).toEqual(events.map((_, seq) => seq));
    }
  });
});

describe("what a home backup may hold", () => {
  it("refuses, before publishing anything, a backup with an entry a home does not keep", async () => {
    const root = await tmp();
    const home = await openUserMemoryHome(join(root, "a", USER_MEMORY_HOME), "casey");
    await home.append(added("mem_1"));
    await home.append({
      type: "memory.forgotten",
      origin: { kind: "person", actor: "casey" },
      payload: { entryId: "mem_1" },
    });
    await home.purge("mem_1");
    const file = join(root, "home.backup");
    await home.backup(file);
    const valid = JSON.parse(await readFile(file, "utf8")) as { events: Record<string, unknown>[] };
    const foreign = (overrides: Partial<MemoryEntryInput>) => ({
      ...added("mem_x", overrides),
      id: "mev_x",
      seq: valid.events.length,
      at: "2026-12-02T00:00:00.000Z",
    });
    const variants: Record<string, unknown>[][] = [
      [...valid.events, foreign({ owner: { kind: "shared" } })],
      [...valid.events, foreign({ owner: { kind: "user", principal: "robin" } })],
      [...valid.events, foreign({ place: { kind: "project", workspace: "ws-a" } })],
      [...valid.events, foreign({ place: { kind: "repo", repo: "github.com/o/r" } })],
      // A purged add keeps its owner: one naming someone else is not this home's.
      valid.events.map((event, i) =>
        i === 0
          ? {
              ...event,
              payload: {
                ...(event.payload as Record<string, unknown>),
                entry: {
                  ...((event.payload as Record<string, unknown>).entry as Record<string, unknown>),
                  owner: { kind: "user", principal: "robin" },
                },
              },
            }
          : event,
      ),
    ];
    expect((valid.events[0] as { type: string }).type).toBe("memory.redacted");
    for (const [i, events] of variants.entries()) {
      const bad = join(root, `bad-${i}.backup`);
      await writeFile(bad, JSON.stringify({ ...valid, events }), { mode: 0o600 });
      await expect(
        restoreUserMemoryHome(bad, join(root, `target-${i}`), "casey"),
        `variant ${i}`,
      ).rejects.toMatchObject({
        code: "MEMORY_INVALID",
      });
    }
    // Nothing was staged or published by any refused restore.
    expect((await readdir(root)).filter((name) => !name.endsWith(".backup")).sort()).toEqual(["a"]);
  });

  it("restores the time it was taken: an older backup never replaces the home that moved on", async () => {
    const root = await tmp();
    const home = await openUserMemoryHome(join(root, "live", USER_MEMORY_HOME), "casey");
    await home.append(added("mem_1", { text: "remember the zebra" }));
    await home.append(added("mem_2", { text: "kept as it was" }));
    const before = join(root, "before-forget.backup");
    await home.backup(before);
    await home.append({
      type: "memory.forgotten",
      origin: { kind: "person", actor: "casey" },
      payload: { entryId: "mem_1" },
    });
    await home.purge("mem_1");
    const after = join(root, "after-purge.backup");
    await home.backup(after);
    // The older archive cannot replace the live home.
    await expect(restoreUserMemoryHome(before, home.dir, "casey")).rejects.toMatchObject({ code: "MEMORY_INVALID" });
    expect(Object.keys((await home.state()).forgotten)).toEqual(["mem_1"]);
    // The post-purge archive restores the untouched entry, and not the forgotten text.
    const fresh = await restoreUserMemoryHome(after, join(root, "fresh", USER_MEMORY_HOME), "casey");
    expect(Object.keys((await fresh.state()).entries)).toEqual(["mem_2"]);
    expect(Object.keys((await fresh.state()).forgotten)).toEqual(["mem_1"]);
    expect(await readFile(after, "utf8")).not.toContain("zebra");
    // A pre-forget archive restored into an empty place is that earlier time: the entry is back.
    const earlier = await restoreUserMemoryHome(before, join(root, "earlier", USER_MEMORY_HOME), "casey");
    expect((await earlier.state()).entries.mem_1!.text).toBe("remember the zebra");
  });
});
