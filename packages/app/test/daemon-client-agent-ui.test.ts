/**
 * Agent-designed views on `DaemonClient` (#1970): `ui.data.query` sends a stored revision's id
 * as given and parses the answer against the protocol's schema. Tested at the client's `call`
 * seam: the daemon's own method is tested in `@orrery/daemon`.
 */
import { describe, expect, it, vi } from "vitest";
import { UI_DATA_QUERY_METHOD } from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const asOf = "2026-12-10T14:02:00.000Z";

describe("ui.data.query", () => {
  it("sends the revision and the bindings asked for, parsed against the protocol's schema", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    let answer: unknown = {
      viewId: "view_1",
      revision: 2,
      asOf,
      bindings: {
        slots: {
          state: "ok",
          record: { fields: { inUse: { type: "count" } }, values: { inUse: 3 } },
          asOf,
          refreshOn: ["agent.changed"],
        },
        week: { state: "forbidden", permission: "runs.read" },
      },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answer) : answer));
      });

    const result = await client.uiDataQuery({ viewId: "view_1", revision: 2, bindings: ["slots", "week"] });
    expect(result.bindings["slots"]).toMatchObject({ state: "ok", refreshOn: ["agent.changed"] });
    expect(result.bindings["week"]).toEqual({ state: "forbidden", permission: "runs.read" });
    expect(seen).toEqual([
      { method: UI_DATA_QUERY_METHOD, params: { viewId: "view_1", revision: 2, bindings: ["slots", "week"] } },
    ]);

    // A malformed answer is refused by the schema, not handed to the renderer.
    answer = { viewId: "view_1", revision: 2, asOf, bindings: { slots: { state: "ok", rows: "no" } } };
    await expect(client.uiDataQuery({ viewId: "view_1", revision: 2 })).rejects.toThrow();
    call.mockRestore();
  });
});
