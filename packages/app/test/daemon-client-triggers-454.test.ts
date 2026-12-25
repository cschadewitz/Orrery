/**
 * The feedback log's reads on `DaemonClient` (#454, experimental): each sends its params as given and
 * parses the answer against the protocol's schema. Tested at the client's `call` seam; the daemon's
 * own methods are tested in `@orrery/daemon` and, over real stores, in `feedback-control-454.test.ts`.
 */
import { describe, expect, it, vi } from "vitest";
import { INTAKE_GET_METHOD, INTAKE_LIST_METHOD } from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const listed = { bindingId: "fb_1", events: [], asOf: "2026-12-25T00:00:00.000Z" };

describe("the feedback log's reads", () => {
  it("send each method with its params as given, and refuse an answer the protocol does not know", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const seen: { method: string; params: unknown }[] = [];
    vi.spyOn(client, "call").mockImplementation(
      (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        // The one-observation read is answered with a list, which its schema must refuse.
        return Promise.resolve().then(() => (schema ? schema.parse(listed) : listed));
      },
    );
    expect(await client.intakeList({ bindingId: "fb_1", limit: 50 })).toMatchObject({ events: [] });
    await expect(client.intakeGet({ bindingId: "fb_1", eventId: "iev_1", payload: true })).rejects.toThrow();
    expect(seen).toEqual([
      { method: INTAKE_LIST_METHOD, params: { bindingId: "fb_1", limit: 50 } },
      { method: INTAKE_GET_METHOD, params: { bindingId: "fb_1", eventId: "iev_1", payload: true } },
    ]);
  });
});
