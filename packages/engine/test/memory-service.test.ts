/**
 * MemoryService (#1395): who a run works for, who may write what, where an entry is kept, one
 * writer per journal, and nothing with the flag off.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { checkConsolidation, memoryEntries, memorySessionPlace, OrreryError, RequestSchema } from "@orrery/core";
import { fileStores, memoryStores, openUserMemoryHome, type Stores } from "@orrery/store";
import {
  briefScope,
  createMemoryService,
  daemonOwnerPeople,
  MemoryService,
  requestEvidence,
  type MemoryChange,
  type MemoryWrite,
} from "../src/index.js";

const WORKSPACE = "0b8d5c2e-5a3f-4c4e-9f1a-2d6b7e8c9a01";
const OWNER = "local-owner";
const people = daemonOwnerPeople(OWNER, [OWNER, "local-unauthenticated"]);
const owner = { principalId: OWNER, credentialId: "cred-owner" };
const client = { principalId: "adapter-bot", credentialId: "cred-bot" };
const place = { workspace: WORKSPACE };
const ws = { hostId: "local", cwd: "/w" };

const note = (text: string, extra: Partial<MemoryWrite> = {}): MemoryWrite => ({
  kind: "preference",
  text,
  place: { kind: "project", workspace: WORKSPACE },
  ...extra,
});

/** Stores whose run logs seal each run's verified actor (memory stores' events are protected). */
const sealedStores = (): Stores => memoryStores();

/**
 * A run's `run.created`. With `actor`, sealed: its execution record holds the verified actor, as a
 * daemon-started run's does. With `publicActor`, a public-only log naming an actor nobody sealed.
 */
async function run(
  stores: Stores,
  runId: string,
  payload: {
    actor?: string;
    publicActor?: string;
    parentRunId?: string;
    vars?: Record<string, unknown>;
    origin?: boolean;
  } = {},
) {
  if (payload.actor || payload.parentRunId)
    await stores.execution.putInputs({
      runId,
      workflowId: "wf",
      workflowVersion: "1",
      vars: payload.vars ?? {},
      sensitiveNames: [],
      secrets: [],
    });
  const actor = payload.actor ?? payload.publicActor;
  await stores.events.append({
    type: "run.created",
    runId,
    payload: {
      workflowId: "wf",
      workflowVersion: "1",
      workspace: ws,
      vars: payload.vars ?? {},
      ...(actor ? { actor: { principalId: actor, credentialId: `cred-${actor}` } } : {}),
      ...(payload.parentRunId ? { parentRunId: payload.parentRunId } : {}),
      ...(payload.origin
        ? { origin: { workspaceId: "1a2b3c4d-1a2b-4c3d-8e9f-0a1b2c3d4e5f", runId: "run_01HZY0000000000000000000AA" } }
        : {}),
    },
  });
}

const code = async (promise: Promise<unknown>) => {
  try {
    await promise;
  } catch (error) {
    expect(error).toBeInstanceOf(OrreryError);
    return (error as OrreryError).details?.reason ?? (error as OrreryError).code;
  }
  throw new Error("expected a refusal");
};

let services: MemoryService[] = [];
const service = (stores: Stores, extra: Partial<ConstructorParameters<typeof MemoryService>[0]> = {}) => {
  const made = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people,
    ...extra,
  });
  services.push(made);
  return made;
};

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(() => {
  for (const made of services) made.close();
  services = [];
  vi.unstubAllEnvs();
});

describe("who a run works for", () => {
  it("a child and a grandchild resolve to the root run's person", async () => {
    const stores = sealedStores();
    await run(stores, "run_root", { actor: OWNER });
    await run(stores, "run_child", { parentRunId: "run_root" });
    await run(stores, "run_grandchild", { parentRunId: "run_child", actor: "adapter-bot" });
    const memory = service(stores);
    expect(await memory.personForRun("run_root")).toBe(OWNER);
    expect(await memory.personForRun("run_child")).toBe(OWNER);
    expect(await memory.personForRun("run_grandchild")).toBe(OWNER);
  });

  it("a run a bounded client started works for nobody and is told shared entries only", async () => {
    const stores = sealedStores();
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
    const stores = sealedStores();
    await run(stores, "run_cli");
    await run(stores, "run_delegated", { actor: OWNER, origin: true });
    const memory = service(stores);
    expect(await memory.personForRun("run_cli")).toBeUndefined();
    expect(await memory.personForRun("run_delegated")).toBeUndefined();
    expect(await memory.personForRun("run_missing")).toBeUndefined();
  });

  it("a caller cannot name a person in vars or in a write", async () => {
    const stores = sealedStores();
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
    const stores = sealedStores();
    const memory = service(stores);
    const stated = await memory.add(owner, note("use pnpm"));
    expect(stated).toMatchObject({ status: "active", trust: "stated", origin: { kind: "person", actor: OWNER } });
    expect(stated.sources).toEqual([expect.objectContaining({ kind: "statement", ref: OWNER })]);
    const proposed = await memory.add(client, note("use yarn"));
    expect(proposed).toMatchObject({ status: "proposed", trust: "stated" });
    expect(await code(memory.add(client, note("mine", { owner: "user" })))).toBe("not-a-person");
  });

  it("journals every write with its actor", async () => {
    const stores = sealedStores();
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
    const stores = sealedStores();
    const memory = service(stores);
    const shared = await memory.add(owner, note("shared"));
    expect(await code(memory.pin(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.unpin(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.forget(client, shared.id))).toBe("not-a-person");
    expect(await code(memory.supersede(client, shared.id, note("x")))).toBe("not-a-person");
    const other = new MemoryService({
      journal: sealedStores().memory!,
      events: stores.events,
      execution: stores.execution,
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
    const memory = service(sealedStores());
    expect(await code(memory.add(owner, note("x", { place: { kind: "project", workspace: "other" } })))).toBe(
      "other-workspace",
    );
    expect(await code(memory.add(owner, note("x", { topic: "token-hunter2" }), { secrets: ["hunter2"] }))).toBe(
      "secret-in-metadata",
    );
    const redacted = await memory.add(owner, note("the token is hunter2"), { secrets: ["hunter2"] });
    expect(redacted.text).toBe("the token is [REDACTED]");
  });
});

describe("review fixes (#1395)", () => {
  it("decides from the sealed actor and its credential, never from a public-only log", async () => {
    const stores = sealedStores();
    await run(stores, "run_sealed", { actor: OWNER });
    await run(stores, "run_public", { publicActor: OWNER });
    const seen: unknown[] = [];
    const memory = service(stores, {
      people: { personFor: (actor) => (seen.push(actor), actor.principalId === OWNER ? OWNER : undefined) },
    });
    expect(await memory.personForRun("run_sealed")).toBe(OWNER);
    expect(await memory.personForRun("run_public")).toBeUndefined();
    expect(seen).toEqual([{ principalId: OWNER, credentialId: `cred-${OWNER}` }]);
  });

  it("places a repo entry only in the workspace's configured repository", async () => {
    const stores = sealedStores();
    const repo = "github.com/acme/app";
    const unconfigured = service(stores);
    const inRepo = (name: string) => note("x", { place: { kind: "repo", repo: name } });
    expect(await code(unconfigured.add(owner, inRepo(repo)))).toBe("other-repo");
    unconfigured.close();
    const configured = service(stores, { repo: () => repo });
    expect(await code(configured.add(owner, inRepo("github.com/acme/other")))).toBe("other-repo");
    expect((await configured.add(owner, inRepo(repo))).place).toEqual({ kind: "repo", repo });
  });

  it("refuses a secret in any stored metadata, and redacts a pin's reason", async () => {
    const stores = sealedStores();
    const memory = service(stores, { repo: () => "github.com/acme/hunter2" });
    const secrets = { secrets: ["hunter2"] };
    expect(await code(memory.add(owner, note("x", { topic: "hunter2-topic" }), secrets))).toBe("secret-in-metadata");
    expect(
      await code(memory.add(owner, note("x", { place: { kind: "repo", repo: "github.com/acme/hunter2" } }), secrets)),
    ).toBe("secret-in-metadata");
    expect(await code(memory.add({ principalId: "hunter2-bot" }, note("x"), secrets))).toBe("secret-in-metadata");
    const entry = await memory.add(owner, note("pin me"));
    await memory.pin(owner, entry.id, { reason: "pinned: the key is hunter2", ...secrets });
    await memory.unpin(owner, entry.id, { reason: "hunter2 again", ...secrets });
    const stored = JSON.stringify(await stores.memory!.read(WORKSPACE));
    expect(stored).not.toContain("hunter2");
    expect(stored).toContain("pinned: the key is [REDACTED]");
  });

  it("finishes a forget whose purge failed when asked again, without a second tombstone", async () => {
    const stores = sealedStores();
    const journal = stores.memory!;
    const purge = journal.purge.bind(journal);
    let fail = true;
    journal.purge = async (journalId, entryId) => {
      if (fail) {
        fail = false;
        throw new Error("disk went away");
      }
      return purge(journalId, entryId);
    };
    const memory = service(stores);
    const entry = await memory.add(owner, note("forget this text"));
    await expect(memory.forget(owner, entry.id)).rejects.toThrow("disk went away");
    expect(JSON.stringify(await journal.read(WORKSPACE))).toContain("forget this text");
    // A bounded client cannot finish it for the owner.
    expect(await code(memory.forget(client, entry.id))).toBe("not-a-person");
    expect(await memory.forget(owner, entry.id)).toEqual({ forgotten: false, purged: 1 });
    const events = await journal.read(WORKSPACE);
    expect(events.filter((e) => e.type === "memory.forgotten")).toHaveLength(1);
    expect(JSON.stringify(events)).not.toContain("forget this text");
    // Asking once more changes nothing.
    expect(await memory.forget(owner, entry.id)).toEqual({ forgotten: false, purged: 0 });
  });

  it("a home that cannot be opened never blocks forgetting a workspace entry, or finishing its purge", async () => {
    const stores = sealedStores();
    const journal = stores.memory!;
    const purge = journal.purge.bind(journal);
    let fail = true;
    journal.purge = async (journalId, entryId) => {
      if (fail) {
        fail = false;
        throw new Error("disk went away");
      }
      return purge(journalId, entryId);
    };
    const memory = service(stores, { home: () => Promise.reject(new Error("home is damaged")) });
    const entry = await memory.add(owner, note("workspace text"));
    await expect(memory.forget(owner, entry.id)).rejects.toThrow("disk went away");
    expect(await memory.forget(owner, entry.id)).toEqual({ forgotten: false, purged: 1 });
    expect(JSON.stringify(await journal.read(WORKSPACE))).not.toContain("workspace text");
    // An id in neither journal still has to look in the home, and says why it could not.
    await expect(memory.forget(owner, "mem_elsewhere")).rejects.toThrow("home is damaged");
  });

  it("does not let another person finish a forget of an entry that was not theirs", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const theirs = await stores.memory!.append(WORKSPACE, {
      type: "memory.added",
      origin: { kind: "person", actor: "someone-else" },
      payload: {
        entry: {
          id: "mem_theirs",
          kind: "preference",
          owner: { kind: "user", principal: "someone-else" },
          place: { kind: "project", workspace: WORKSPACE },
          text: "their text",
          sources: [{ kind: "statement", ref: "someone-else" }],
          trust: "stated",
          level: "L1",
          status: "active",
          visibility: "private",
          validFrom: "2026-12-01T00:00:00.000Z",
          supersedes: [],
          copies: [],
          origin: { kind: "person", actor: "someone-else" },
          createdAt: "2026-12-01T00:00:00.000Z",
          updatedAt: "2026-12-01T00:00:00.000Z",
        },
      },
    });
    await stores.memory!.append(WORKSPACE, {
      type: "memory.forgotten",
      origin: { kind: "person", actor: "someone-else" },
      payload: { entryId: "mem_theirs" },
    });
    expect(theirs.type).toBe("memory.added");
    expect(await code(memory.forget(owner, "mem_theirs"))).toBe("not-yours");
  });
});

describe("who hears of a change (#1397)", () => {
  it("names the owners each change touched, and only those may hear of it", async () => {
    const memory = service(sealedStores());
    const changes: MemoryChange[] = [];
    memory.onChange((change) => changes.push(change));
    const mine = await memory.add(owner, note("mine", { owner: "user" }));
    await memory.pin(owner, mine.id);
    const shared = await memory.add(owner, note("shared"));
    // Replacing a person's own entry with a shared one changes what both may see.
    await memory.supersede(owner, mine.id, note("now shared"));
    await memory.forget(owner, shared.id);
    const self = { kind: "user", principal: OWNER } as const;
    expect(changes.map((change) => change.owners)).toEqual([
      [self],
      [self],
      [{ kind: "shared" }],
      [{ kind: "shared" }, self],
      [{ kind: "shared" }],
      [{ kind: "shared" }],
    ]);
    // `client` is nobody: it hears only of changes touching a shared entry.
    expect(changes.map((change) => memory.sees(client, change))).toEqual([false, false, true, true, true, true]);
    expect(changes.every((change) => memory.sees(owner, change))).toBe(true);
    expect(memory.sees(undefined, changes[0]!)).toBe(false);
  });
});

describe("an agent's proposal (#1401)", () => {
  const proposal = { kind: "lesson" as const, text: "The suite needs a warm cache." };

  it("is the run person's own proposal: a shared-only reader never lists it", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    await run(stores, "run_p", { actor: OWNER });
    const entry = await memory.proposeFromRun("run_p", "claude-code", memorySessionPlace(WORKSPACE), proposal);
    expect(entry).toMatchObject({
      status: "proposed",
      trust: "inferred",
      owner: { kind: "user", principal: OWNER },
      visibility: "private",
      place: { kind: "project", workspace: WORKSPACE },
      sources: [{ kind: "run", ref: "run_p" }],
      origin: { kind: "agent", actor: "claude-code", runId: "run_p" },
    });
    expect((await memory.list(owner)).map((e) => e.id)).toContain(entry.id);
    // `client` reads shared entries only: the proposal, its text and its run are not among them.
    const seen = JSON.stringify(await memory.list(client));
    expect(seen).not.toContain(entry.id);
    expect(seen).not.toContain("warm cache");
    expect(seen).not.toContain("run_p");
    expect(await code(memory.get(client, entry.id))).toBe("not-found");
    // Nor does any brief or search tell it while it waits for a person.
    const at = memorySessionPlace(WORKSPACE);
    expect(await memory.briefForRun("run_p", at, { allowPrivate: true })).toBeUndefined();
    expect((await memory.searchForRun("run_p", at, { query: "cache", allowPrivate: true })).entries).toEqual([]);
  });

  it("is refused for a run that works for nobody", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    await run(stores, "run_bot", { actor: "adapter-bot" });
    expect(await code(memory.proposeFromRun("run_bot", "x", memorySessionPlace(WORKSPACE), proposal))).toBe(
      "not-a-person",
    );
    expect(await code(memory.proposeFromRun("run_none", "x", memorySessionPlace(WORKSPACE), proposal))).toBe(
      "not-a-person",
    );
    expect(memoryEntries(await stores.memory!.state(WORKSPACE))).toEqual([]);
  });

  it("writes nothing when its guard refuses under the lock, even after a delay in line", async () => {
    const stores = sealedStores();
    const journal = stores.memory!;
    // A slow journal: each append waits in line before it starts.
    const append = journal.append.bind(journal);
    journal.append = async (...args) => {
      await new Promise((resolve) => setTimeout(resolve, 50));
      return append(...args);
    };
    const memory = service(stores);
    await run(stores, "run_g", { actor: OWNER });
    const call = new AbortController();
    const pending = memory.proposeFromRun("run_g", "x", memorySessionPlace(WORKSPACE), proposal, {
      guard: () => {
        if (call.signal.aborted) throw new Error("the call ended before it was written");
      },
    });
    // The turn ends while the append waits.
    call.abort();
    await expect(pending).rejects.toThrow(/ended before it was written/);
    expect(memoryEntries(await journal.state(WORKSPACE))).toEqual([]);
  });
});

describe("where an entry is kept", () => {
  let dir: string;
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-memory-service-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it("a user's entry placed everywhere goes to their home; everything else to the workspace", async () => {
    const stores = sealedStores();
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
    const memory = service(sealedStores());
    expect(await code(memory.add(owner, note("x", { owner: "user", place: { kind: "everywhere" } })))).toBe("no-home");
  });
});

describe("one writer, and only with the flag on", () => {
  it("refuses a second writer on the same journal until the first is closed", async () => {
    const stores = sealedStores();
    const first = service(stores);
    expect(
      () =>
        new MemoryService({
          journal: stores.memory!,
          events: stores.events,
          execution: stores.execution,
          workspace: WORKSPACE,
          people,
        }),
    ).toThrow(/already has a writer/);
    first.close();
    service(stores);
    expect(await code(first.add(owner, note("after close")))).toBe("closed");
  });

  it("is not constructed with the flag off", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const stores = sealedStores();
    expect(
      createMemoryService({
        journal: stores.memory,
        events: stores.events,
        execution: stores.execution,
        workspace: WORKSPACE,
        people,
      }),
    ).toBe(undefined);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const made = createMemoryService({
      journal: stores.memory,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people,
    });
    expect(made).toBeInstanceOf(MemoryService);
    made!.close();
  });
});

describe("briefScope (#1396)", () => {
  const A = "https://github.com/acme/a";
  const B = "https://github.com/acme/b";
  const scope = (run: Parameters<typeof briefScope>[1], live: Parameters<typeof briefScope>[2]) =>
    briefScope(WORKSPACE, run, live, 1500);

  it("is never wider than what the run was admitted with, nor than the live settings", () => {
    // Same repo both times: that repo.
    expect(scope({ memory: { repo: A } }, { repo: A }).place).toEqual({
      workspace: WORKSPACE,
      repo: "github.com/acme/a",
    });
    // The owner repointed the workspace after admission: neither repo.
    expect(scope({ memory: { repo: A } }, { repo: B }).place).toEqual({ workspace: WORKSPACE });
    // A repo added after admission is not the run's.
    expect(scope({ memory: {} }, { repo: A }).place).toEqual({ workspace: WORKSPACE });
    // A run admitted under no generation gets no repo.
    expect(scope(undefined, { repo: A }).place).toEqual({ workspace: WORKSPACE });
    // A repo the live settings dropped is gone.
    expect(scope({ memory: { repo: A } }, undefined).place).toEqual({ workspace: WORKSPACE });
  });

  it("allows private entries only when both allow them, and takes the smaller budget", () => {
    expect(scope({ memory: { privateEntries: true } }, { privateEntries: true }).allowPrivate).toBe(true);
    // A private opt-in after admission does not reach the run.
    expect(scope({ memory: {} }, { privateEntries: true }).allowPrivate).toBe(false);
    expect(scope({ memory: { privateEntries: true } }, { privateEntries: false }).allowPrivate).toBe(false);
    expect(scope(undefined, { privateEntries: true }).allowPrivate).toBe(false);
    expect(scope({ memory: { briefTokens: 800 } }, { briefTokens: 4000 }).budgetTokens).toBe(800);
    expect(scope({ memory: { briefTokens: 4000 } }, { briefTokens: 600 }).budgetTokens).toBe(600);
    expect(scope(undefined, undefined).budgetTokens).toBe(1500);
  });

  it("allows memory_search only when both opt in (#1398)", () => {
    expect(scope({ memory: { search: true } }, { search: true }).search).toBe(true);
    expect(scope({ memory: {} }, { search: true }).search).toBe(false);
    expect(scope({ memory: { search: true } }, { search: false }).search).toBe(false);
    expect(scope({ memory: { search: true } }, undefined).search).toBe(false);
    expect(scope(undefined, { search: true }).search).toBe(false);
  });

  it("allows marks and proposals only when both opt in, apart from search (#1401)", () => {
    expect(scope({ memory: { marks: true } }, { marks: true }).marks).toBe(true);
    expect(scope({ memory: { marks: true } }, { marks: true }).search).toBe(false);
    expect(scope({ memory: {} }, { marks: true }).marks).toBe(false);
    expect(scope({ memory: { marks: true } }, { marks: false }).marks).toBe(false);
    expect(scope(undefined, { marks: true }).marks).toBe(false);
  });
});

describe("consolidation (#1402)", () => {
  /** A request whose program run (by the owner) spawned an item run where the owner corrected the agent twice. */
  async function corrected(stores: Stores, actor: string | undefined = OWNER) {
    await run(stores, "run_req", actor ? { actor } : {});
    await run(stores, "run_item", { parentRunId: "run_req" });
    await stores.requests.put(
      RequestSchema.parse({
        id: "req_c",
        title: "Add CI",
        body: "Add a CI workflow.",
        programRunId: "run_req",
        createdAt: "2026-12-02T00:00:00.000Z",
        updatedAt: "2026-12-02T00:00:00.000Z",
      }),
    );
    await stores.events.append({
      type: "child.spawned",
      runId: "run_req",
      payload: { stepRunId: "s0", childRunId: "run_item" },
    });
    const answers: string[] = [];
    for (const [i, note] of ["Use pnpm, not npm.", "Again: pnpm, not npm."].entries()) {
      await stores.events.append({
        type: "human.requested",
        runId: "run_item",
        payload: {
          stepRunId: `s${i}`,
          requestId: `hr${i}`,
          kind: "decision",
          question: "Approve the plan?",
          options: [
            { id: "approve", label: "Approve" },
            { id: "reject", label: "Reject" },
          ],
          context: {},
        },
      });
      const answered = await stores.events.append({
        type: "human.answered",
        runId: "run_item",
        payload: { stepRunId: `s${i}`, requestId: `hr${i}`, answer: "reject", note, actor: { principalId: OWNER } },
      });
      answers.push(answered.id);
    }
    return answers;
  }
  const at = memorySessionPlace(WORKSPACE);
  const by = { agentId: "claude-code", consolidationRunId: "run_consolidate" };
  /** The record, the reader and the check of `candidates`, as a consolidation would make them. */
  async function checked(memory: MemoryService, stores: Stores, candidates: unknown[]) {
    const reader = (await memory.consolidationReader("run_req", at))!;
    const record = (await requestEvidence(stores, "req_c", { requestBy: reader.person }))!;
    const check = checkConsolidation(candidates, record.evidence.items, reader.entries, { writable: reader.writable });
    return { check, key: record.evidence.key };
  }

  it("proposes a note citing both of a person's corrections, private to them until admitted", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first, second] = await corrected(stores);
    expect((await requestEvidence(stores, "req_c"))!.runIds).toEqual(["run_req", "run_item"]);
    const { check, key } = await checked(memory, stores, [
      {
        action: "add",
        kind: "convention",
        text: "Use pnpm, not npm.",
        topic: "package-manager",
        citations: [
          { event: first, kind: "human.answered", quote: "pnpm, not npm" },
          { event: second, kind: "human.answered", quote: "pnpm, not npm" },
        ],
      },
    ]);
    const written = await memory.consolidate("run_req", at, check, { ...by, key });
    expect(written).toMatchObject({ confirmed: [], refused: [], replayed: false });
    const [proposal] = memoryEntries(await stores.memory!.state(WORKSPACE));
    expect(proposal).toMatchObject({
      id: written.proposed[0],
      status: "proposed",
      trust: "inferred",
      visibility: "private",
      owner: { kind: "user", principal: OWNER },
      place: { kind: "project", workspace: WORKSPACE },
      topic: "package-manager",
      sources: [
        { kind: "event", ref: first, quote: "pnpm, not npm" },
        { kind: "event", ref: second, quote: "pnpm, not npm" },
      ],
      origin: { kind: "agent", actor: "claude-code", runId: "run_consolidate" },
    });
    expect(JSON.stringify(await memory.list(client))).not.toContain("pnpm");
  });

  it("confirms an active note it repeats, and proposes a replacement that changes nothing yet", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first] = await corrected(stores);
    const npm = await memory.add(owner, note("Use npm."));
    const same = await memory.add(owner, note("Run lint before a push."));
    const citations = [{ event: first, kind: "human.answered" }];
    const { check, key } = await checked(memory, stores, [
      { action: "supersede", entry: npm.id, kind: "convention", text: "Use pnpm.", citations },
      { action: "add", kind: "preference", text: "run lint before a push", citations },
    ]);
    const written = await memory.consolidate("run_req", at, check, { ...by, key });
    expect(written.confirmed).toEqual([same.id]);
    const state = await stores.memory!.state(WORKSPACE);
    expect(state.entries[written.proposed[0]!]).toMatchObject({ status: "proposed", replaces: npm.id });
    expect(state.entries[npm.id]!.status).toBe("active");
    // An agent's confirmation records when, never makes a stated note anyone's confirmed one.
    expect(state.entries[same.id]).toMatchObject({ trust: "stated", lastConfirmed: expect.any(String) });
  });

  it("consolidates nobody's request for no one", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first] = await corrected(stores, "adapter-bot");
    expect(await memory.consolidationReader("run_req", at)).toBeUndefined();
    const record = (await requestEvidence(stores, "req_c"))!;
    const check = checkConsolidation(
      [{ action: "add", kind: "convention", text: "x", citations: [{ event: first, kind: "human.answered" }] }],
      record.evidence.items,
      [],
    );
    expect(await code(memory.consolidate("run_req", at, check, { ...by, key: record.evidence.key }))).toBe(
      "not-a-person",
    );
    expect(memoryEntries(await stores.memory!.state(WORKSPACE))).toEqual([]);
  });

  it("writes neither a proposal nor a confirmation when it is stopped before the write", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first] = await corrected(stores);
    const same = await memory.add(owner, note("Lint first."));
    const citations = [{ event: first, kind: "human.answered" }];
    const { check, key } = await checked(memory, stores, [
      { action: "add", kind: "convention", text: "Use pnpm.", citations },
      { action: "add", kind: "convention", text: "Lint first.", citations },
    ]);
    const before = await stores.memory!.read(WORKSPACE);
    const cancelled = new AbortController();
    cancelled.abort();
    await expect(
      memory.consolidate("run_req", at, check, {
        ...by,
        key,
        guard: () => {
          if (cancelled.signal.aborted) throw new Error("the consolidation was cancelled");
        },
      }),
    ).rejects.toThrow(/cancelled/);
    expect(await stores.memory!.read(WORKSPACE)).toEqual(before);
    expect((await stores.memory!.state(WORKSPACE)).entries[same.id]!.lastConfirmed).toBeUndefined();
  });

  it("changes nothing when replayed after it was written but before it was acknowledged", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first] = await corrected(stores);
    await memory.add(owner, note("Lint first."));
    const citations = [{ event: first, kind: "human.answered" }];
    const candidates = [
      { action: "add", kind: "convention", text: "Use pnpm.", citations },
      { action: "add", kind: "convention", text: "Lint first.", citations },
    ];
    const once = await checked(memory, stores, candidates);
    // Written, and then the process stops before anyone hears of it.
    expect((await memory.consolidate("run_req", at, once.check, { ...by, key: once.key })).replayed).toBe(false);
    const written = await stores.memory!.read(WORKSPACE);
    // The retry checks the same record again: the proposal is now a note it repeats.
    const again = await checked(memory, stores, candidates);
    expect(again.key).toBe(once.key);
    expect(await memory.consolidate("run_req", at, once.check, { ...by, key: again.key })).toEqual({
      proposed: [],
      confirmed: [],
      refused: [],
      replayed: true,
    });
    expect(await stores.memory!.read(WORKSPACE)).toEqual(written);
  });

  it("leaves out a candidate whose note changed meanwhile and writes the rest", async () => {
    const stores = sealedStores();
    const memory = service(stores);
    const [first] = await corrected(stores);
    const old = await memory.add(owner, note("Use npm."));
    const citations = [{ event: first, kind: "human.answered" }];
    const { check, key } = await checked(memory, stores, [
      { action: "update", entry: old.id, kind: "convention", text: "Use pnpm.", citations },
      { action: "add", kind: "convention", text: "Lint first.", citations },
    ]);
    // The note it would replace is replaced meanwhile.
    await memory.supersede(owner, old.id, note("Use yarn."));
    const written = await memory.consolidate("run_req", at, check, { ...by, key });
    expect(written.refused).toEqual([{ index: 0, reason: `entry ${old.id} is superseded` }]);
    expect(written.proposed).toHaveLength(1);
  });

  describe("on disk, across a restart", () => {
    let dir: string;
    beforeEach(async () => {
      dir = await mkdtemp(join(tmpdir(), "orrery-consolidation-"));
    });
    afterEach(async () => {
      await rm(dir, { recursive: true, force: true });
    });
    /** A daemon's stores and memory over `dir`, as a restart opens them again. */
    const reopen = () => {
      const stores = fileStores(dir);
      return { stores, memory: service(stores) };
    };
    const journalFile = () => join(dir, "memory", `${WORKSPACE}.jsonl`);
    async function prepared() {
      const { stores, memory } = reopen();
      const [first] = await corrected(stores);
      const lint = await memory.add(owner, note("Lint first."));
      const citations = [{ event: first, kind: "human.answered" }];
      const { check, key } = await checked(memory, stores, [
        { action: "add", kind: "convention", text: "Use pnpm.", citations },
        { action: "add", kind: "convention", text: "Lint first.", citations },
      ]);
      memory.close();
      return { check, key, lint: lint.id };
    }

    it("leaves neither the proposal nor the confirmation when stopped before the commit", async () => {
      const { check, key, lint } = await prepared();
      const before = await readFile(journalFile(), "utf8");
      const first = reopen();
      await expect(
        first.memory.consolidate("run_req", at, check, {
          ...by,
          key,
          guard: () => {
            throw new Error("the daemon is stopping");
          },
        }),
      ).rejects.toThrow(/stopping/);
      first.memory.close();
      const { stores } = reopen();
      expect(await readFile(journalFile(), "utf8")).toBe(before);
      const state = await stores.memory!.state(WORKSPACE);
      expect(state.consolidated).toEqual({});
      expect(memoryEntries(state).map((e) => e.text)).toEqual(["Lint first."]);
      expect(state.entries[lint]!.lastConfirmed).toBeUndefined();
    });

    it.each([
      ["with its line whole", false],
      ["with its line's newline lost", true],
    ])("replays a committed consolidation whose acknowledgment was lost, %s, changing nothing", async (_, torn) => {
      const { check, key, lint } = await prepared();
      const first = reopen();
      const done = await first.memory.consolidate("run_req", at, check, { ...by, key });
      expect(done.replayed).toBe(false);
      first.memory.close();
      const committed = await readFile(journalFile(), "utf8");
      // The process stops after the commit and before anyone hears of it (perhaps mid-newline).
      if (torn) await writeFile(journalFile(), committed.slice(0, -1));
      const { stores, memory } = reopen();
      expect(await memory.consolidate("run_req", at, check, { ...by, key })).toEqual({
        proposed: [],
        confirmed: [],
        refused: [],
        replayed: true,
      });
      expect(await readFile(journalFile(), "utf8")).toBe(committed);
      const state = await stores.memory!.state(WORKSPACE);
      expect(state.entries[done.proposed[0]!]).toMatchObject({ text: "Use pnpm.", status: "proposed" });
      expect(state.entries[lint]!.lastConfirmed).toBe(state.consolidated[key]);
    });
  });
});
