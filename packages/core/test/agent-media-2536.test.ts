/**
 * Pictures and recordings an agent returned, as a run's log names them (#2536): the declared type is
 * checked against the first bytes, and the log's schema still reads what was written before.
 */
import { describe, expect, it } from "vitest";
import { AGENT_MEDIA_ID, AgentUpdateSummarySchema, checkedMediaType, newId } from "@orrery/core";

const bytes = (...parts: (string | number[])[]): Uint8Array =>
  Buffer.concat(parts.map((p) => (typeof p === "string" ? Buffer.from(p, "latin1") : Buffer.from(p))));

const SAMPLES: Record<string, Uint8Array> = {
  "image/png": bytes([0x89], "PNG\r\n\x1a\n", [0, 0, 0, 13]),
  "image/jpeg": bytes([0xff, 0xd8, 0xff, 0xe0]),
  "image/gif": bytes("GIF89a", [1, 0, 1, 0]),
  "image/webp": bytes("RIFF", [4, 0, 0, 0], "WEBP"),
  "audio/wav": bytes("RIFF", [4, 0, 0, 0], "WAVE"),
  "audio/ogg": bytes("OggS", [0, 2]),
  "audio/mpeg": bytes("ID3", [4, 0]),
};

describe("checkedMediaType", () => {
  it.each(Object.entries(SAMPLES))("keeps %s when the first bytes agree", (type, sample) => {
    expect(checkedMediaType(type, sample)).toBe(type);
    expect(checkedMediaType(type.toUpperCase(), sample)).toBe(type);
  });

  it("knows an MP3 without a tag by its frame header, and not another MPEG layer", () => {
    expect(checkedMediaType("audio/mpeg", bytes([0xff, 0xfb, 0x90, 0x00]))).toBe("audio/mpeg");
    expect(checkedMediaType("audio/mpeg", bytes([0xff, 0xfd, 0x90, 0x00]))).toBe("application/octet-stream");
  });

  it("knows the other names of the same type", () => {
    expect(checkedMediaType("image/jpg", SAMPLES["image/jpeg"]!)).toBe("image/jpeg");
    expect(checkedMediaType("audio/mp3", SAMPLES["audio/mpeg"]!)).toBe("audio/mpeg");
    expect(checkedMediaType("audio/x-wav; rate=8000", SAMPLES["audio/wav"]!)).toBe("audio/wav");
  });

  it.each([
    ["image/png", SAMPLES["image/jpeg"]!],
    ["image/svg+xml", bytes("<svg onload=alert(1)>")],
    ["text/html", SAMPLES["image/png"]!],
    ["image/png", bytes("<html>")],
    ["image/png", bytes([])],
    ["image/tiff", bytes("II*\0")],
    ["image/*", SAMPLES["audio/wav"]!],
  ])("makes bytes declared %s but showing something else opaque", (type, sample) => {
    expect(checkedMediaType(type, sample)).toBe("application/octet-stream");
  });

  it("takes the type the bytes show when only a range, or nothing, was declared", () => {
    expect(checkedMediaType("image/*", SAMPLES["image/webp"]!)).toBe("image/webp");
    expect(checkedMediaType(undefined, SAMPLES["image/png"]!)).toBe("image/png");
  });
});

describe("the log's agent update", () => {
  it("loads one written before media existed, and one with a reason added later", () => {
    const old = { kind: "tool_call_update", toolCallId: "t", result: { text: "x", length: 1 } };
    expect(AgentUpdateSummarySchema.parse(old)).toEqual(old);
    const later = { ...old, mediaOmitted: [{ reason: "somethingNew", detail: "Left out." }] };
    expect(AgentUpdateSummarySchema.parse(later)).toEqual(later);
  });

  it("is read by an Orrery from before media, without the new fields", () => {
    const before = AgentUpdateSummarySchema.omit({ media: true, mediaOmitted: true });
    const update = { kind: "agent_message_chunk", text: "[image]" };
    const media = [{ id: newId("med"), mediaType: "image/png", size: 1, contentHash: "0".repeat(64) }];
    expect(AgentUpdateSummarySchema.parse({ ...update, media })).toEqual({ ...update, media });
    expect(before.parse({ ...update, media, mediaOmitted: [] })).toEqual(update);
  });

  it("names media by an id made for it", () => {
    expect(newId("med")).toMatch(AGENT_MEDIA_ID);
  });
});
