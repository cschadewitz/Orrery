/**
 * Project memory's review on `DaemonClient` (#1403): `memory.digest`, `accept`, `reject` and
 * `undo` send their params as given and parse the answer against the protocol's schemas. Tested
 * at the client's `call` seam: the daemon's own memory methods are tested in `@orrery/daemon`.
 */
import { describe, expect, it, vi } from "vitest";
import {
  MEMORY_ACCEPT_METHOD,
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
});
