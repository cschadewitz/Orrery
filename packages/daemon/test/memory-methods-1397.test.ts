/**
 * Project memory over the daemon (#1397): each method through the real transport and guard, with
 * the person decided from the exact credential (memory-people.ts). Synthetic credentials only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { MEMORY_PROMOTION_DEFAULTS, repoIdentity, type MemoryEntry } from "@orrery/core";
import { MEMORY_SUGGESTIONS_UNKNOWN, MemoryService } from "@orrery/engine";
import {
  MEMORY_CHANGED,
  MEMORY_HISTORY_MAX,
  MEMORY_METHODS,
  MEMORY_READ_METHODS,
  MemoryHistoryResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { ControlModel, memoryModel, memoryPeople, ReadModel, startDaemon, Subscription } from "@orrery/daemon";
import {
  Authorizer,
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  type Principal,
} from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const REPO = "https://github.com/acme/widgets";
const SECRET = "canary-secret-value-1397";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { readOnly?: boolean; memory?: boolean; repo?: string } = {}) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const issue = async (principal: string, preset: "owner" | "operator" | "viewer" | "client") =>
    (await credentials.issue({ principal, preset })).token;
  const tokens = {
    owner: await issue("laptop", "owner"),
    operator: await issue("ops", "operator"),
    viewer: await issue("viewer", "viewer"),
    client: await issue("bot", "client"),
    // Holds the memory grants by name, unrestricted, but is not an owner credential: nobody.
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["memory.read", "memory.write"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const stores = memoryStores();
  const service = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: memoryPeople(credentials),
    repo: () => repoIdentity(options.repo),
  });
  closers.push(() => service.close());
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    ...(options.memory === false
      ? {}
      : {
          memorySource: {
            service,
            workspace: WORKSPACE,
            repo: () => repoIdentity(options.repo),
            secrets: () => [SECRET],
            promotion: () => MEMORY_PROMOTION_DEFAULTS,
          },
        }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const entry = (answer: Answer) => {
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    return answer.result!.entry as MemoryEntry;
  };
  /** A store-wide socket subscription for `token`; its `memory.changed` frames, as they arrive. */
  const listen = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const changed: Record<string, unknown>[] = [];
    let subscribed: (() => void) | undefined;
    socket.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as {
        kind: string;
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
      };
      if (frame.kind === "response" && frame.id === 1) subscribed?.();
      if (frame.method === MEMORY_CHANGED) changed.push(frame.params!);
    });
    await new Promise<void>((resolve) => {
      subscribed = resolve;
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return changed;
  };
  return { call, tokens, entry, stores, listen, service };
}

describe("memory.history (#1407)", () => {
  const history = async (answer: Promise<Answer>) =>
    MemoryHistoryResultSchema.parse((await answer).result).moves.map((move) => move.kind);

  it("tells a reader the moves of a note they may see, and nothing of one they may not", async () => {
    const { call, tokens, entry } = await setup();
    const shared = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Lint first." }));
    await call(tokens.owner, "memory.pin", { id: shared.id, reason: `because ${SECRET}` });
    const mine = entry(await call(tokens.owner, "memory.add", { kind: "preference", text: "Short.", owner: "user" }));
    for (const token of [tokens.owner, tokens.reader]) {
      const answer = await call(token, "memory.history", { id: shared.id });
      expect(MemoryHistoryResultSchema.parse(answer.result)).toMatchObject({
        id: shared.id,
        earlier: 0,
        moves: [
          { kind: "written", status: "active", level: "L1", origin: { kind: "person" } },
          { kind: "level", from: "L1", to: "L3" },
        ],
      });
      expect(JSON.stringify(answer)).not.toContain(SECRET);
    }
    expect(await history(call(tokens.owner, "memory.history", { id: mine.id }))).toEqual(["written"]);
    // Another person's note, and a note that never was, are refused in the same words but the id.
    const refused = await call(tokens.reader, "memory.history", { id: mine.id });
    expect(refused).toMatchObject({ ok: false, error: { details: { reason: "not-found" } } });
    const never = await call(tokens.reader, "memory.history", { id: "mem_never" });
    expect(JSON.stringify(never).replaceAll("mem_never", mine.id)).toBe(JSON.stringify(refused));
    // Without the grant the read is not theirs at all.
    for (const token of [tokens.viewer, tokens.client])
      expect((await call(token, "memory.history", { id: shared.id })).ok).toBe(false);
  });

  it("ends with the note: a forgotten one has none", async () => {
    const { call, tokens, entry } = await setup();
    const { id } = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Lint first." }));
    await call(tokens.owner, "memory.forget", { id });
    expect(await call(tokens.owner, "memory.history", { id })).toMatchObject({
      ok: false,
      error: { details: { reason: "not-found" } },
    });
  });

  it.each(["still runs", "failed", "is done"])(
    "has none for a note forgotten after it was looked up, when its purge %s",
    async (purge) => {
      const { call, tokens, entry, stores } = await setup();
      const { id } = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Lint first." }));
      const journal = stores.memory!;
      await journal.append(WORKSPACE, {
        type: "memory.marked-stale",
        origin: { kind: "person", actor: "local-owner" },
        payload: { entryId: id, reason: "words of the note" },
      });
      let finish = () => {};
      const purged = vi.spyOn(journal, "purge");
      if (purge === "still runs")
        purged.mockImplementationOnce(() => new Promise((resolve) => (finish = () => resolve(0))));
      if (purge === "failed") purged.mockRejectedValueOnce(new Error("the disk is full"));
      // The note is looked up in the journal's state, which reads the journal too. Its moves come from
      // the first read after both lookups.
      const [read, state] = [journal.read.bind(journal), journal.state.bind(journal)];
      let lookups = 0;
      vi.spyOn(journal, "state").mockImplementation(async (journalId) => {
        const held = await state(journalId);
        lookups++;
        return held;
      });
      let forgetting: Promise<Answer> | undefined;
      vi.spyOn(journal, "read").mockImplementation(async (journalId) => {
        if (lookups < 2 || forgetting) return read(journalId);
        forgetting = call(tokens.owner, "memory.forget", { id });
        await vi.waitFor(() => expect(purged).toHaveBeenCalled());
        if (purge !== "still runs") await forgetting;
        return read(journalId);
      });
      const answer = await call(tokens.owner, "memory.history", { id });
      expect(forgetting).toBeDefined();
      expect(answer).toMatchObject({ ok: false, error: { details: { reason: "not-found" } } });
      expect(JSON.stringify(answer)).not.toContain("words of the note");
      expect(answer).toEqual(await call(tokens.owner, "memory.get", { id }));
      finish();
      await forgetting;
    },
  );

  it("carries the newest moves and counts the rest", async () => {
    const { call, tokens, entry, stores } = await setup();
    const { id } = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Lint first." }));
    for (let i = 0; i < MEMORY_HISTORY_MAX + 2; i++)
      await stores.memory!.append(WORKSPACE, {
        type: "memory.confirmed",
        origin: { kind: "system" },
        payload: { entryId: id },
      });
    const read = MemoryHistoryResultSchema.parse((await call(tokens.owner, "memory.history", { id })).result);
    expect(read.moves).toHaveLength(MEMORY_HISTORY_MAX);
    expect(read.earlier).toBe(3);
    expect(read.moves.every((move) => move.kind === "confirmed")).toBe(true);
  });
});

describe("memory methods", () => {
  it("the daemon owner states entries, sees them, pins, replaces and forgets them", async () => {
    const { call, tokens, entry } = await setup({ repo: REPO });
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...MEMORY_METHODS]));

    const shared = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Run pnpm lint first." }));
    expect(shared).toMatchObject({ status: "active", trust: "stated", owner: { kind: "shared" } });
    expect(shared.place).toEqual({ kind: "project", workspace: WORKSPACE });
    const mine = entry(
      await call(tokens.owner, "memory.add", { kind: "preference", text: "Short PRs.", owner: "user", place: "repo" }),
    );
    expect(mine.owner).toEqual({ kind: "user", principal: "local-owner" });
    expect(mine.place).toEqual({ kind: "repo", repo: repoIdentity(REPO) });

    const listed = await call(tokens.owner, "memory.list");
    expect((listed.result!.entries as MemoryEntry[]).map((e) => e.id).sort()).toEqual([shared.id, mine.id].sort());
    expect(entry(await call(tokens.owner, "memory.get", { id: mine.id })).text).toBe("Short PRs.");

    expect(entry(await call(tokens.owner, "memory.pin", { id: shared.id, reason: "always" })).level).toBe("L3");
    expect(entry(await call(tokens.owner, "memory.unpin", { id: shared.id })).level).toBe("L1");

    const next = entry(
      await call(tokens.owner, "memory.supersede", { id: shared.id, kind: "convention", text: "Run pnpm check." }),
    );
    expect(next.supersedes).toEqual([shared.id]);
    expect(entry(await call(tokens.owner, "memory.get", { id: shared.id })).status).toBe("superseded");
    const active = await call(tokens.owner, "memory.list", { status: ["active"] });
    expect((active.result!.entries as MemoryEntry[]).map((e) => e.id).sort()).toEqual([mine.id, next.id].sort());

    const forgot = await call(tokens.owner, "memory.forget", { id: mine.id });
    expect(forgot.result).toMatchObject({ forgotten: true });
    expect(forgot.result!.purged).toBeGreaterThan(0);
    expect((forgot.result!.remains as string[]).length).toBeGreaterThan(0);
    expect(await call(tokens.owner, "memory.get", { id: mine.id })).toMatchObject({
      ok: false,
      error: { code: "MEMORY_INVALID", details: { reason: "not-found" } },
    });
    // Asking again finishes nothing new and is not an error.
    expect((await call(tokens.owner, "memory.forget", { id: mine.id })).result).toMatchObject({ forgotten: false });
  });

  it("a caller that is nobody sees shared entries only, may only propose, and changes nothing", async () => {
    const { call, tokens, entry } = await setup();
    const mine = entry(await call(tokens.owner, "memory.add", { kind: "preference", text: "Mine.", owner: "user" }));
    const shared = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Shared." }));
    const proposed = entry(await call(tokens.reader, "memory.add", { kind: "lesson", text: "A proposal." }));
    expect(proposed).toMatchObject({ status: "proposed", owner: { kind: "shared" } });
    const seen = (await call(tokens.reader, "memory.list")).result!.entries as MemoryEntry[];
    // Oldest first, ties by id: two adds in one millisecond may come back in either order.
    expect(seen.map((e) => e.id).sort()).toEqual([shared.id, proposed.id].sort());
    expect(await call(tokens.reader, "memory.get", { id: mine.id })).toMatchObject({
      error: { details: { reason: "not-found" } },
    });
    for (const method of ["memory.pin", "memory.unpin", "memory.forget"])
      expect(await call(tokens.reader, method, { id: shared.id })).toMatchObject({
        ok: false,
        error: { code: "MEMORY_INVALID", details: { reason: "not-a-person" } },
      });
    expect(await call(tokens.reader, "memory.add", { kind: "lesson", text: "Mine too.", owner: "user" })).toMatchObject(
      { error: { details: { reason: "not-a-person" } } },
    );
  });

  it("is forbidden to every preset but the owner's, before the params are looked at", async () => {
    const { call, tokens } = await setup();
    for (const token of [tokens.operator, tokens.viewer, tokens.client])
      for (const method of MEMORY_METHODS)
        expect(await call(token, method, { not: "checked" })).toMatchObject({
          ok: false,
          error: { code: "AUTH_FORBIDDEN" },
        });
  });

  it("fills in the place itself: the configured repository or none, never a caller's string", async () => {
    const { call, tokens } = await setup();
    expect(await call(tokens.owner, "memory.add", { kind: "context", text: "x", place: "repo" })).toMatchObject({
      error: { code: "MEMORY_INVALID", details: { reason: "no-repo" } },
    });
    // A caller's own workspace or repo is not a field: the strict params refuse it.
    expect(
      await call(tokens.owner, "memory.add", { kind: "context", text: "x", place: { kind: "repo", repo: "evil" } }),
    ).toMatchObject({ ok: false });
    expect(await call(tokens.owner, "memory.add", { kind: "context", text: "x", workspace: "other" })).toMatchObject({
      ok: false,
    });
  });

  it("redacts the configured secrets from what it stores", async () => {
    const { call, tokens, entry, stores } = await setup();
    const added = entry(await call(tokens.owner, "memory.add", { kind: "context", text: `The key is ${SECRET}.` }));
    expect(added.text).not.toContain(SECRET);
    expect(JSON.stringify(await stores.memory!.read(WORKSPACE))).not.toContain(SECRET);
  });

  it("a --read-only daemon offers the reads only", async () => {
    const { call, tokens } = await setup({ readOnly: true });
    const methods = (await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!
      .methods as string[];
    expect(methods.filter((m) => m.startsWith("memory."))).toEqual([...MEMORY_READ_METHODS]);
  });

  it("without project memory the methods are unknown, as before", async () => {
    const { call, tokens } = await setup({ memory: false });
    const methods = (await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!
      .methods as string[];
    expect(methods.some((m) => m.startsWith("memory."))).toBe(false);
    const unknown = await call(tokens.owner, "nothing.here");
    expect(await call(tokens.owner, "memory.list")).toMatchObject({ ok: false, error: { code: unknown.error!.code } });
  });
});

describe("memory.changed", () => {
  it("is pushed to a store-wide subscription, naming no entry, and only to a memory reader", async () => {
    const stores = memoryStores();
    const credentials = new CredentialStore();
    const service = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people: memoryPeople(credentials),
    });
    closers.push(() => service.close());
    const model = memoryModel({ service, workspace: WORKSPACE, repo: () => undefined });
    const sent: { method: string; params: Record<string, unknown> }[] = [];
    const { orchestrator: orc } = emptyFixture();
    const owner = {
      principalId: "laptop",
      credentialId: (await credentials.issue({ principal: "laptop", preset: "owner" })).credential.id,
    };
    const subscription = new Subscription({
      id: "sub-1",
      params: {},
      source: orc,
      memory: model.changesFor(() => owner),
      send: (message) => sent.push(message as never),
    });
    await subscription.start();
    closers.push(() => subscription.stop());
    await model.add({ kind: "lesson", text: "Learned." }, owner);
    const frames = sent.filter((m) => m.method === MEMORY_CHANGED);
    expect(frames.length).toBeGreaterThan(0);
    expect(Object.keys(frames[0]!.params).sort()).toEqual(["at", "subscriptionId"]);

    const authorizer = new Authorizer({
      resolver: orchestratorResolver(orc),
      ownership: new OwnershipStore(),
      audit: new MemoryAuditSink(),
    });
    const principalOf = (token: string): Principal => {
      const found = credentials.authenticate(token);
      if (!found.ok) throw new Error("no principal");
      return found.principal;
    };
    const ownerToken = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
    const viewerToken = (await credentials.issue({ principal: "viewer", preset: "viewer" })).token;
    expect(await authorizer.allowsNotification(principalOf(ownerToken), MEMORY_CHANGED, frames[0]!.params)).toBe(true);
    expect(await authorizer.allowsNotification(principalOf(viewerToken), MEMORY_CHANGED, frames[0]!.params)).toBe(
      false,
    );
  });

  it("tells a shared-only reader nothing of a person's own entries, and of a shared one", async () => {
    const { call, tokens, entry, listen } = await setup();
    const owner = await listen(tokens.owner);
    const reader = await listen(tokens.reader);

    const mine = entry(await call(tokens.owner, "memory.add", { kind: "preference", text: "Mine.", owner: "user" }));
    entry(await call(tokens.owner, "memory.pin", { id: mine.id }));
    const replaced = entry(
      await call(tokens.owner, "memory.supersede", {
        id: mine.id,
        kind: "preference",
        text: "Still mine.",
        owner: "user",
      }),
    );
    expect((await call(tokens.owner, "memory.forget", { id: replaced.id })).ok).toBe(true);
    // An add, a pin, a replacement, and a forget with its purge: five changes, all the owner's own.
    await vi.waitFor(() => expect(owner).toHaveLength(5));

    entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Shared." }));
    await vi.waitFor(() => expect(owner).toHaveLength(6));
    // Frames on a connection keep their order, so the reader's first frame is the shared add:
    // none of the five before it reached them, not even as a time.
    await vi.waitFor(() => expect(reader).toHaveLength(1));
    expect(Object.keys(reader[0]!).sort()).toEqual(["at", "subscriptionId"]);
    expect(reader[0]!.at).toBe(owner[5]!.at);
  });
});

describe("admission's methods (#1403)", () => {
  const OWNER_PERSON = "local-owner";

  it("lists what waits, and the owner accepts, rejects and accepts in their own words; nobody else may", async () => {
    const { call, tokens, entry } = await setup();
    const proposed = entry(await call(tokens.reader, "memory.add", { kind: "convention", text: "Run lint first." }));
    const other = entry(await call(tokens.reader, "memory.add", { kind: "lesson", text: "Flaky test in ci." }));
    const third = entry(await call(tokens.reader, "memory.add", { kind: "convention", text: "Squash merges." }));
    expect(proposed.status).toBe("proposed");
    const digest = await call(tokens.owner, "memory.digest");
    expect(digest.ok).toBe(true);
    // Oldest first, ties by id: three adds in one millisecond may come back in any order of theirs.
    expect((digest.result!.waiting as MemoryEntry[]).map((e) => e.id).sort()).toEqual(
      [proposed.id, other.id, third.id].sort(),
    );
    expect(digest.result!.admitted).toEqual([]);

    // Only a person answers a proposal.
    const refused = await call(tokens.reader, "memory.accept", { id: proposed.id });
    expect(refused.ok).toBe(false);
    expect(refused.error!.details!.reason).toBe("not-a-person");

    const accepted = entry(await call(tokens.owner, "memory.accept", { id: proposed.id }));
    expect(accepted).toMatchObject({ status: "active", trust: "confirmed" });
    const reworded = entry(
      await call(tokens.owner, "memory.accept", { id: third.id, text: `Squash merges, token ${SECRET}.` }),
    );
    expect(reworded).toMatchObject({ status: "active", trust: "stated", supersedes: [third.id] });
    expect(reworded.text).not.toContain(SECRET);
    const rejected = await call(tokens.owner, "memory.reject", { id: other.id });
    expect(rejected.result).toMatchObject({ forgotten: true });
    expect((await call(tokens.owner, "memory.get", { id: other.id })).ok).toBe(false);
    // Undo is for the policy's own admissions only.
    const undo = await call(tokens.owner, "memory.undo", { id: proposed.id });
    expect(undo.ok).toBe(false);
    expect(undo.error!.details!.reason).toBe("not-admitted");
    expect((await call(tokens.owner, "memory.digest")).result!.waiting).toEqual([]);
  });

  it("lists pin suggestions for a person, who pins one or declines it (#1404)", async () => {
    const { call, tokens, entry, stores } = await setup();
    const note = entry(await call(tokens.owner, "memory.add", { kind: "convention", text: "Run lint first." }));
    for (let i = 0; i < 2; i++)
      await stores.memory!.append(WORKSPACE, {
        type: "memory.confirmed",
        origin: { kind: "system" },
        payload: { entryId: note.id },
      });
    for (let i = 0; i < 5; i++)
      await stores.memory!.usage.record(WORKSPACE, [note.id], new Date().toISOString(), new Set([note.id]));
    const digest = await call(tokens.owner, "memory.digest");
    expect(digest.result!.suggestions).toEqual([
      {
        entry: expect.objectContaining({ id: note.id }),
        reason: "read 5 times and confirmed 2 times; pinning a convention is a person's choice",
        reads: 5,
        confirmations: 2,
      },
    ]);
    // Nobody pins, so nobody is offered one, and nobody may decline one.
    expect((await call(tokens.reader, "memory.digest")).result!.suggestions).toEqual([]);
    const refused = await call(tokens.reader, "memory.declinePin", { id: note.id });
    expect(refused.error!.details!.reason).toBe("not-a-person");
    expect((await call(tokens.viewer, "memory.declinePin", { id: note.id })).ok).toBe(false);

    const before = entry(await call(tokens.owner, "memory.get", { id: note.id }));
    const declined = await call(tokens.owner, "memory.declinePin", { id: note.id });
    expect(declined.result).toMatchObject({ declined: true });
    expect((await call(tokens.owner, "memory.digest")).result!.suggestions).toEqual([]);
    // Kept beside the journal: the note itself is unchanged.
    expect(entry(await call(tokens.owner, "memory.get", { id: note.id }))).toEqual(before);
  });

  it("says it cannot suggest when the counters cannot be read, in a sentence that names no daemon path", async () => {
    const { call, tokens, stores } = await setup();
    const internal = "/srv/orrery-internal-7f3a/store/memory/usage/ws.json";
    vi.spyOn(stores.memory!.usage, "read").mockRejectedValue(
      new Error(`the memory read counters in ${internal} cannot be read`),
    );
    const digest = await call(tokens.owner, "memory.digest");
    expect(digest.result).toMatchObject({ suggestions: [], suggestionsUnknown: MEMORY_SUGGESTIONS_UNKNOWN });
    // Nothing of the daemon's own storage reaches the caller.
    expect(JSON.stringify(digest)).not.toContain("orrery-internal-7f3a");
  });

  it("undoes an admission the policy made, from the digest", async () => {
    const { call, tokens, stores, service } = await setup();
    const now = new Date().toISOString();
    const id = "mem_admitted";
    await stores.memory!.append(WORKSPACE, {
      type: "memory.added",
      origin: { kind: "agent", actor: "keeper", runId: "run_c" },
      payload: {
        entry: {
          id,
          kind: "convention",
          owner: { kind: "user", principal: OWNER_PERSON },
          place: { kind: "project", workspace: WORKSPACE },
          text: "Use pnpm.",
          sources: [
            { kind: "event", ref: "ev_1", quote: "Use pnpm" },
            { kind: "event", ref: "ev_2", quote: "Use pnpm" },
          ],
          trust: "inferred",
          level: "L1",
          status: "proposed",
          visibility: "private",
          validFrom: now,
          supersedes: [],
          copies: [],
          origin: { kind: "agent", actor: "keeper", runId: "run_c" },
          createdAt: now,
          updatedAt: now,
        },
      },
    });
    const said = (id: string, text: string) => ({
      id,
      kind: "human.answered",
      origin: "person" as const,
      actor: "owner-principal",
      at: now,
      text,
    });
    const context = {
      place: { workspace: WORKSPACE },
      evidence: [said("ev_1", "Use pnpm."), said("ev_2", "Use pnpm.")],
      owner: { person: OWNER_PERSON, principal: "owner-principal" },
    };
    expect(await service.admit([id], context, { consolidationRunId: "run_c", method: "ask" })).toMatchObject({
      admitted: [],
      waiting: [{ entryId: id, reason: expect.stringMatching(/set to ask/) }],
    });
    expect(await service.admit([id], context, { consolidationRunId: "run_c", method: "auto" })).toEqual({
      admitted: [id],
      waiting: [],
    });
    const digest = await call(tokens.owner, "memory.digest");
    expect(digest.result!.admitted).toMatchObject([{ entryId: id, undoable: true, entry: { text: "Use pnpm." } }]);
    // Another principal, who is nobody, sees no one's own notes in a digest.
    expect((await call(tokens.reader, "memory.digest")).result!.admitted).toEqual([]);
    expect((await call(tokens.owner, "memory.undo", { id })).result).toMatchObject({ forgotten: true });
    expect((await call(tokens.owner, "memory.digest")).result!.admitted).toEqual([
      { entryId: id, at: expect.any(String), undoable: false },
    ]);
    // Purged, its owner is still known: whom it was hidden from before does not learn of it now.
    expect((await call(tokens.reader, "memory.digest")).result!.admitted).toEqual([]);
  });

  it("offers the digest on a read-only daemon, and none of the answers", async () => {
    const { call, tokens } = await setup({ readOnly: true });
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    const methods = hello.result!.methods as string[];
    expect(methods).toContain("memory.digest");
    for (const method of ["memory.accept", "memory.reject", "memory.undo"]) expect(methods).not.toContain(method);
  });
});
