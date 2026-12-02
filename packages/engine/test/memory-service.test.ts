/**
 * MemoryService (#1395): who a run works for, who may write what, where an entry is kept, one
 * writer per journal, and nothing with the flag off.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrcaError } from "@orca/core";
import { memoryStores, openUserMemoryHome, type Stores } from "@orca/store";
import { createMemoryService, daemonOwnerPeople, MemoryService, type MemoryWrite } from "../src/index.js";

const WORKSPACE = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";
const OWNER = "local-owner";
const people = daemonOwnerPeople(OWNER, [OWNER, "local-unauthenticated"]);
const owner = { principalId: OWNER };
const client = { principalId: "adapter-bot" };
const place = { workspace: WORKSPACE };
const ws = { hostId: "local", cwd: "/w" };

const note = (text: string, extra: Partial<MemoryWrite> = {}): MemoryWrite => ({
  kind: "preference",
  text,
  place: { kind: "project", workspace: WORKSPACE },
  ...extra,
});

async function run(
  stores: Stores,
  runId: string,
  payload: { actor?: string; parentRunId?: string; vars?: Record<string, unknown>; origin?: boolean } = {},
) {
  await stores.events.append({
    type: "run.created",
    runId,
    payload: {
      workflowId: "wf",
      workflowVersion: "1",
      workspace: ws,
      vars: payload.vars ?? {},
      ...(payload.actor ? { actor: { principalId: payload.actor } } : {}),
      ...(payload.parentRunId ? { parentRunId: payload.parentRunId } : {}),
      ...(payload.origin
        ? { origin: { workspaceId: "ws_01HZY0000000000000000000AA", runId: "run_01HZY0000000000000000000AA" } }
        : {}),
    },
  });
}

const code = async (promise: Promise<unknown>) => {
  try {
    await promise;
  } catch (error) {
    expect(error).toBeInstanceOf(OrcaError);
    return (error as OrcaError).details?.reason ?? (error as OrcaError).code;
  }
  throw new Error("expected a refusal");
};

let services: MemoryService[] = [];
const service = (stores: Stores, extra: Partial<ConstructorParameters<typeof MemoryService>[0]> = {}) => {
  const made = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    workspace: WORKSPACE,
    people,
    ...extra,
  });
  services.push(made);
  return made;
};

beforeEach(() => vi.stubEnv("ORCA_INCUBATING", "project-memory"));
afterEach(() => {
  for (const made of services) made.close();
  services = [];
  vi.unstubAllEnvs();
});

describe("who a run works for", () => {
  it("a child and a grandchild resolve to the root run's person", async () => {
    const stores = memoryStores();
    await run(stores, "run_root", { actor: OWNER });
    await run(stores, "run_child", { parentRunId: "run_root" });
    await run(stores, "run_grandchild", { parentRunId: "run_child", actor: "adapter-bot" });
    const memory = service(stores);
    expect(await memory.personForRun("run_root")).toBe(OWNER);
    expect(await memory.personForRun("run_child")).toBe(OWNER);
    expect(await memory.personForRun("run_grandchild")).toBe(OWNER);
  });

  it("a run a bounded client started works for nobody and is told shared entries only", async () => {
    const stores = memoryStores();
    await run(stores, "run_bot", { actor: "adapter-bot" });
    await run(stores, "run_bot_child", { parentRunId: "run_bot" });
    await run(stores, "run_owner", { actor: OWNER });
    const memory = service(stores);
    const shared = await memory.add(owner, note("shared note"));
    const mine = await memory.add(owner, note("my note", { owner: "user" }));
    expect(await memory.personForRun("run_bot")).toBeUndefined();
    expect((await memory.forRun("run_bot_child", place)).entries.map((e) => e.id)).toEqual([shared.id]);
    expect((await memory.forRun("run_owner", place)).entries.map((e) => e.id)).toEqual([shared.id, mine.id]);
  });

  it("a run with no actor, a delegated run and an unknown run work for nobody", async () => {
    const stores = memoryStores();
    await run(stores, "run_cli");
    await run(stores, "run_delegated", { actor: OWNER, origin: true });
    const memory = service(stores);
    expect(await memory.personForRun("run_cli")).toBeUndefined();
    expect(await memory.personForRun("run_delegated")).toBeUndefined();
    expect(await memory.personForRun("run_missing")).toBeUndefined();
  });

  it("a caller cannot name a person in vars or in a write", async () => {
    const stores = memoryStores();
    await run(stores, "run_bot", { actor: "adapter-bot", vars: { person: OWNER, actor: OWNER, principalId: OWNER } });
    const memory = service(stores);
    const mine = await memory.add(owner, note("the owner's own", { owner: "user" }));
    expect(await memory.personForRun("run_bot")).toBeUndefined();
    expect((await memory.forRun("run_bot", place)).entries.map((e) => e.id)).not.toContain(mine.id);
    // An owner object in place of "user" or "shared", and extra fields naming a principal, are ignored.
    const forged = await memory.add(client, {
      ...note("forged"),
      owner: { kind: "user", principal: OWNER },
      person: OWNER,
      principal: OWNER,
    } as unknown as MemoryWrite);
    expect(forged.owner).toEqual({ kind: "shared" });
    expect(forged.status).toBe("proposed");
    expect(forged.origin).toEqual({ kind: "person", actor: "adapter-bot" });
  });
});

describe("writes", () => {
  it("a person's entry is active at once with trust stated; anyone else's is a proposal", async () => {
    const stores = memoryStores();
    const memory = service(stores);
    const stated = await memory.add(owner, note("use pnpm"));
    expect(stated).toMatchObject({ status: "active", trust: "stated", origin: { kind: "person", actor: OWNER } });
    expect(stated.sources).toEqual([expect.objectContaining({ kind: "statement", ref: OWNER })]);
    const proposed = await memory.add(client, note("use yarn"));
    expect(proposed).toMatchObject({ status: "proposed", trust: "stated" });
    expect(await code(memory.add(client, note("mine", { owner: "user" })))).toBe("not-a-person");
  });

  it("journals every write with its actor", async () => {
    const stores = memoryStores();
    const memory = service(stores);
    const a = await memory.add(owner, note("first", { topic: "pkg-manager" }));
    const b = await memory.supersede(owner, a.id, note("second", { topic: "pkg-manager" }));
    await memory.pin(owner, b.id);
    await memory.unpin(owner, b.id);
    await memory.add(client, note("proposal"));
    const before = await stores.memory!.read(WORKSPACE);
    expect(before.map((e) => [e.type, e.origin.actor])).toEqual([
      ["memory.added", OWNER],
      ["memory.added", OWNER],
      ["memory.level-moved", OWNER],
      ["memory.level-moved", OWNER],
      ["memory.added", "adapter-bot"],
    ]);
    expect(JSON.stringify(before)).toContain("second");
    await memory.forget(owner, b.id);
    // Forget purges: the forgotten entry's content is gone from the stored journal, and every
    // event, the tombstone too, still names its actor.
    const after = await stores.memory!.read(WORKSPACE);
    expect(after.map((e) => [e.type, e.origin.actor])).toEqual([
      ["memory.added", OWNER],
      ["memory.redacted", OWNER],
      ["memory.redacted", OWNER],
      ["memory.redacted", OWNER],
      ["memory.added", "adapter-bot"],
      ["memory.forgotten", OWNER],
    ]);
    expect(JSON.stringify(after)).not.toContain("second");
    const state = await stores.memory!.state(WORKSPACE);
    expect(state.entries[a.id]).toMatchObject({ status: "superseded", supersededBy: b.id });
    expect(state.forgotten[b.id]).toBeDefined();
  });

  it("only a person changes an entry, and only a shared one or their own", async () => {
    const stores = memoryStores();
    const memory = service(stores);
    const shared = await memory.add(owner, note("shared"));
    expect(await code(memory.pin(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.unpin(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.forget(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.supersede(client, shared.id, note("x")))).toBe("not-a-person");
    const other = new MemoryService({
      journal: memoryStores().memory!,
      events: stores.events,
      workspace: WORKSPACE,
      people: daemonOwnerPeople("someone-else", ["someone-else"]),
    });
    services.push(other);
    // Another person's entry, written straight to the journal.
    const theirs = await stores.memory!.append(WORKSPACE, {
      type: "memory.added",
      origin: { kind: "person", actor: "someone-else" },
      payload: {
        entry: {
          ...shared,
          id: "mem_theirs",
          owner: { kind: "user", principal: "someone-else" },
          supersedes: [],
          copies: [],
        },
      },
    });
    expect(theirs.type).toBe("memory.added");
    expect(await code(memory.forget(owner, "mem_theirs"))).toBe("not-yours");
    expect(await code(memory.pin(owner, "mem_theirs"))).toBe("not-yours");
    expect(await code(memory.pin(owner, "mem_missing"))).toBe("not-found");
  });

  it("refuses a project place in another workspace and a topic holding a secret", async () => {
    const memory = service(memoryStores());
    expect(await code(memory.add(owner, note("x", { place: { kind: "project", workspace: "other" } })))).toBe(
      "other-workspace",
    );
    expect(await code(memory.add(owner, note("x", { topic: "token-hunter2" }), { secrets: ["hunter2"] }))).toBe(
      "secret-in-topic",
    );
    const redacted = await memory.add(owner, note("the token is hunter2"), { secrets: ["hunter2"] });
    expect(redacted.text).toBe("the token is [REDACTED]");
  });
});

describe("where an entry is kept", () => {
  let dir: string;
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orca-memory-service-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it("a user's entry placed everywhere goes to their home; everything else to the workspace", async () => {
    const stores = memoryStores();
    const homeDir = join(dir, "home");
    const opened = vi.fn(() => openUserMemoryHome(homeDir, OWNER));
    const memory = service(stores, { home: opened });
    await run(stores, "run_owner", { actor: OWNER });
    await run(stores, "run_bot", { actor: "adapter-bot" });
    const everywhere = await memory.add(owner, note("terse replies", { owner: "user", place: { kind: "everywhere" } }));
    const project = await memory.add(owner, note("this repo uses pnpm", { owner: "user" }));
    const sharedEverywhere = await memory.add(owner, note("shared everywhere", { place: { kind: "everywhere" } }));
    expect(opened).toHaveBeenCalledTimes(1);
    const home = await openUserMemoryHome(homeDir, OWNER);
    expect(Object.keys((await home.state()).entries)).toEqual([everywhere.id]);
    expect(Object.keys((await stores.memory!.state(WORKSPACE)).entries).sort()).toEqual(
      [project.id, sharedEverywhere.id].sort(),
    );
    expect((await memory.forRun("run_owner", place)).entries.map((e) => e.id)).toContain(everywhere.id);
    expect((await memory.forRun("run_bot", place)).entries.map((e) => e.id)).toEqual([sharedEverywhere.id]);
    await memory.pin(owner, everywhere.id);
    expect((await home.state()).entries[everywhere.id]?.level).toBe("L3");
    // A replacement stays in the journal of the entry it replaces.
    expect(await code(memory.supersede(owner, everywhere.id, note("narrower", { owner: "user" })))).toBe(
      "other-journal",
    );
    await memory.forget(owner, everywhere.id);
    expect(JSON.stringify(await home.read())).not.toContain("terse replies");
  });

  it("without a home, a user's entry placed everywhere is refused", async () => {
    const memory = service(memoryStores());
    expect(await code(memory.add(owner, note("x", { owner: "user", place: { kind: "everywhere" } })))).toBe("no-home");
  });
});

describe("one writer, and only with the flag on", () => {
  it("refuses a second writer on the same journal until the first is closed", async () => {
    const stores = memoryStores();
    const first = service(stores);
    expect(
      () => new MemoryService({ journal: stores.memory!, events: stores.events, workspace: WORKSPACE, people }),
    ).toThrow(/already has a writer/);
    first.close();
    service(stores);
    expect(await code(first.add(owner, note("after close")))).toBe("closed");
  });

  it("is not constructed with the flag off", () => {
    vi.stubEnv("ORCA_INCUBATING", "");
    const stores = memoryStores();
    expect(createMemoryService({ journal: stores.memory, events: stores.events, workspace: WORKSPACE, people })).toBe(
      undefined,
    );
    vi.stubEnv("ORCA_INCUBATING", "project-memory");
    const made = createMemoryService({ journal: stores.memory, events: stores.events, workspace: WORKSPACE, people });
    expect(made).toBeInstanceOf(MemoryService);
    made!.close();
  });
});
