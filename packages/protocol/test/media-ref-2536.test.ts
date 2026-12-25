/** What an agent returned, on the wire (#2536): the `media` file ref and the fields that name it. */
import { describe, expect, it } from "vitest";
import { OrreryEventSchema } from "@orrery/core/schemas";
import { FileRefSchema } from "@orrery/protocol";

describe("the media file ref", () => {
  const ref = { kind: "media", runId: "run_a", mediaId: "med_a" };

  it("names a run and the media in it, and nothing else", () => {
    expect(FileRefSchema.parse(ref)).toEqual(ref);
    for (const wrong of [
      { kind: "media", mediaId: "med_a" },
      { ...ref, runId: "" },
      { ...ref, mediaId: "" },
      { ...ref, path: "/etc/passwd" },
      { ...ref, kind: "medium" },
    ])
      expect(FileRefSchema.safeParse(wrong).success, JSON.stringify(wrong)).toBe(false);
  });
});

describe("an agent.update event", () => {
  const event = (update: Record<string, unknown>) => ({
    id: "evt_a",
    seq: 0,
    at: "2026-12-24T00:00:00.000Z",
    runId: "run_a",
    type: "agent.update",
    payload: { stepRunId: "s1", sessionId: "a1", update: { kind: "agent_message_chunk", text: "[image]", ...update } },
  });

  it("carries what names the media to a client, and is read without it", () => {
    const media = [{ id: "med_a", mediaType: "image/png", size: 3, contentHash: "0".repeat(64), name: "a.png" }];
    const mediaOmitted = [{ reason: "tooLarge", detail: "A picture was left out." }];
    expect(OrreryEventSchema.parse(event({ media, mediaOmitted }))).toEqual(event({ media, mediaOmitted }));
    expect(OrreryEventSchema.parse(event({}))).toEqual(event({}));
  });
});
