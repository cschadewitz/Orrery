/**
 * Project memory's review on `DaemonClient` (#1403): `memory.digest`, `accept`, `reject` and
 * `undo` send their params as given and parse the answer against the protocol's schemas. Tested
 * at the client's `call` seam: the daemon's own memory methods are tested in `@orrery/daemon`.
 */
import { describe, expect, it, vi } from "vitest";
import {
  MEMORY_ACCEPT_METHOD,
  MEMORY_ADD_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_HISTORY_METHOD,
  MEMORY_LIST_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_UNPIN_METHOD,
  MEMORY_DECLINE_PIN_METHOD,
  MEMORY_DIGEST_METHOD,
  MEMORY_PIN_METHOD,
  MEMORY_REJECT_METHOD,
  MEMORY_UNDO_METHOD,
  MemoryEntryViewSchema,
} from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const asOf = "2026-12-03T09:00:00.000Z";
const entry = MemoryEntryViewSchema.parse({
  id: "mem_1",
  kind: "convention",
  owner: { kind: "user", principal: "casey" },
  place: { kind: "repo", repo: "github.com/acme/widgets" },
  text: "Use pnpm, not npm.",
  sources: [{ kind: "event", ref: "ev_1", quote: "Use pnpm, not npm." }],
  trust: "inferred",
  status: "proposed",
  visibility: "private",
  validFrom: asOf,
  origin: { kind: "agent", actor: "keeper" },
  createdAt: asOf,
  updatedAt: asOf,
});
const forgot = { forgotten: true, purged: 1, remains: [], asOf };

describe("the memory review methods", () => {
  it("send each method with its params as given, parsed against the protocol's schema", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const answers: Record<string, unknown> = {
      [MEMORY_DIGEST_METHOD]: { since: asOf, until: asOf, admitted: [], waiting: [entry], asOf },
      [MEMORY_ACCEPT_METHOD]: { entry: { ...entry, status: "active", trust: "confirmed" }, asOf },
      [MEMORY_REJECT_METHOD]: forgot,
      [MEMORY_UNDO_METHOD]: forgot,
      [MEMORY_PIN_METHOD]: { entry: { ...entry, status: "active", level: "L3" }, asOf },
      [MEMORY_DECLINE_PIN_METHOD]: { declined: true, asOf },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      });
    expect((await client.memoryDigest()).waiting.map((e) => e.id)).toEqual(["mem_1"]);
    expect((await client.memoryAccept({ id: "mem_1", text: "Always use pnpm." })).entry.trust).toBe("confirmed");
    expect(await client.memoryReject({ id: "mem_2" })).toEqual(forgot);
    expect(await client.memoryUndo({ id: "mem_3" })).toEqual(forgot);
    expect((await client.memoryPin({ id: "mem_4", reason: "pinned from a suggestion" })).entry.level).toBe("L3");
    expect(await client.memoryDeclinePin({ id: "mem_5" })).toEqual({ declined: true, asOf });
    expect(seen).toEqual([
      { method: MEMORY_DIGEST_METHOD, params: {} },
      { method: MEMORY_ACCEPT_METHOD, params: { id: "mem_1", text: "Always use pnpm." } },
      { method: MEMORY_REJECT_METHOD, params: { id: "mem_2" } },
      { method: MEMORY_UNDO_METHOD, params: { id: "mem_3" } },
      { method: MEMORY_PIN_METHOD, params: { id: "mem_4", reason: "pinned from a suggestion" } },
      { method: MEMORY_DECLINE_PIN_METHOD, params: { id: "mem_5" } },
    ]);
    // A malformed answer is refused by the schema, not handed to the renderer.
    answers[MEMORY_DIGEST_METHOD] = { waiting: "no" };
    await expect(client.memoryDigest()).rejects.toThrow();
    call.mockRestore();
  });

  it("read and change notes for the Memory surface the same way (#1407)", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const active = { ...entry, status: "active" };
    const answers: Record<string, unknown> = {
      [MEMORY_LIST_METHOD]: { entries: [entry], asOf },
      [MEMORY_HISTORY_METHOD]: {
        id: "mem_1",
        moves: [{ at: asOf, origin: entry.origin, kind: "later" }],
        earlier: 0,
        asOf,
      },
      [MEMORY_ADD_METHOD]: { entry: active, asOf },
      [MEMORY_SUPERSEDE_METHOD]: { entry: { ...active, id: "mem_9", supersedes: ["mem_1"] }, asOf },
      [MEMORY_UNPIN_METHOD]: { entry: active, asOf },
      [MEMORY_FORGET_METHOD]: { ...forgot, remains: ["Backups made before now may hold it."] },
    };
    const seen: { method: string; params: unknown }[] = [];
    vi.spyOn(client, "call").mockImplementation(
      (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      },
    );
    const text = "Use pnpm here.";
    expect((await client.memoryList()).entries.map((e) => e.id)).toEqual(["mem_1"]);
    // A kind of move this app does not know is kept, not refused.
    expect((await client.memoryHistory({ id: "mem_1" })).moves.map((move) => move.kind)).toEqual(["later"]);
    expect((await client.memoryAdd({ kind: "convention", text })).entry.status).toBe("active");
    expect((await client.memorySupersede({ id: "mem_1", kind: "convention", text })).entry.supersedes).toEqual([
      "mem_1",
    ]);
    expect((await client.memoryUnpin({ id: "mem_1" })).entry.level).toBe("L1");
    expect((await client.memoryForget({ id: "mem_1" })).remains).toEqual(["Backups made before now may hold it."]);
    expect(seen).toEqual([
      { method: MEMORY_LIST_METHOD, params: {} },
      { method: MEMORY_HISTORY_METHOD, params: { id: "mem_1" } },
      { method: MEMORY_ADD_METHOD, params: { kind: "convention", text } },
      { method: MEMORY_SUPERSEDE_METHOD, params: { id: "mem_1", kind: "convention", text } },
      { method: MEMORY_UNPIN_METHOD, params: { id: "mem_1" } },
      { method: MEMORY_FORGET_METHOD, params: { id: "mem_1" } },
    ]);
    answers[MEMORY_LIST_METHOD] = { entries: "no" };
    await expect(client.memoryList()).rejects.toThrow();
  });
});
