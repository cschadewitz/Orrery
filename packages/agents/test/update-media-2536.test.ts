/**
 * Pictures and recordings taken out of an agent's update before it is logged (#2536), from what
 * each of the three routes sends: an ACP agent's own updates, Claude Agent SDK messages and Codex
 * app-server items.
 */
import type * as acp from "@agentclientprotocol/sdk";
import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";
import { describe, expect, it } from "vitest";
import { codexItemUpdate, sessionUpdateEvent, sessionUpdates, summarizeUpdate, takeUpdateMedia } from "../src/index.js";

const PICTURE = Buffer.from("\x89PNG\r\n\x1a\nfirst picture".repeat(4), "latin1").toString("base64");
const OTHER = Buffer.from("\x89PNG\r\n\x1a\nanother picture".repeat(4), "latin1").toString("base64");
const SOUND = Buffer.from("ID3 a recording".repeat(4), "latin1").toString("base64");

const image = (data = PICTURE) => ({ type: "image" as const, data, mimeType: "image/png" });
const block = (content: acp.ContentBlock): acp.ToolCallContent => ({ type: "content", content });
const done = (over: Partial<acp.ToolCallUpdate>): acp.SessionUpdate => ({
  sessionUpdate: "tool_call_update",
  toolCallId: "t1",
  status: "completed",
  ...over,
});
/** The event for `update`, with a check that its loggable part holds nothing encoded. */
function eventOf(update: acp.SessionUpdate) {
  const event = sessionUpdateEvent("s", update, 1);
  const logged = JSON.stringify(event.summary);
  for (const data of [PICTURE, OTHER, SOUND]) expect(logged).not.toContain(data.slice(0, 24));
  expect(summarizeUpdate(update)).toEqual(event.summary);
  return event;
}

describe("an ACP agent's update", () => {
  it("keeps the text of a mixed result and leaves a note for each picture", () => {
    const update = done({
      content: [
        block({ type: "text", text: "before" }),
        block(image()),
        block({ type: "text", text: "after" }),
        block({ type: "audio", data: SOUND, mimeType: "audio/mpeg" }),
      ],
    });
    const event = eventOf(update);
    expect(event.media).toEqual([
      { data: PICTURE, mediaType: "image/png" },
      { data: SOUND, mediaType: "audio/mpeg" },
    ]);
    const text = event.summary.result!.text;
    expect(text).toContain("before");
    expect(text).toContain("after");
    expect(text).toContain("[image]");
    expect(text).toContain("[audio]");
    // The update itself is the session's: it is handed on as it came.
    expect(event.raw).toBe(update);
    expect(JSON.stringify(event.raw)).toContain(PICTURE);
  });

  it("hands on once what came both as raw output and as content, in any shape agents use", () => {
    const event = eventOf(
      done({
        rawOutput: [{ type: "image", source: { type: "base64", media_type: "image/png", data: PICTURE } }],
        content: [block(image()), block(image(OTHER))],
      }),
    );
    expect(event.media?.map((m) => "data" in m && m.data)).toEqual([PICTURE, OTHER]);
    expect(event.summary.result!.text).toContain("[image]");
  });

  it("names a picture sent as an embedded resource, without its folders", () => {
    const resource = { uri: "file:///home/someone/shots/my%20plot.png", mimeType: "image/png", blob: PICTURE };
    const event = eventOf(done({ content: [block({ type: "resource", resource })] }));
    expect(event.media).toEqual([{ data: PICTURE, mediaType: "image/png", name: "my plot.png" }]);
  });

  it("replaces another embedded file's bytes too, and does not hand them on", () => {
    const resource = { uri: "file:///a/report.pdf", mimeType: "application/pdf", blob: PICTURE };
    const event = eventOf(done({ content: [block({ type: "resource", resource })] }));
    expect(event.media).toBeUndefined();
    expect(event.summary.result!.text).toContain("[file]");
  });

  it("replaces what a tool was called with, and does not hand it on", () => {
    const event = eventOf({
      sessionUpdate: "tool_call",
      toolCallId: "t1",
      title: "Edit picture",
      rawInput: { source: `data:image/png;base64,${PICTURE}`, prompt: "brighter" },
    });
    expect(event.media).toBeUndefined();
    expect(event.summary.args!.text).toBe('{"source":"[image]","prompt":"brighter"}');
  });

  it("takes the picture in a message, which the log already named by its kind", () => {
    const event = eventOf({ sessionUpdate: "agent_message_chunk", content: image() });
    expect(event.summary).toEqual({ kind: "agent_message_chunk", text: "[image]" });
    expect(event.media).toEqual([{ data: PICTURE, mediaType: "image/png" }]);
    // A person's own message played back is not something the agent returned.
    expect(eventOf({ sessionUpdate: "user_message_chunk", content: image() }).media).toBeUndefined();
  });

  it("leaves a link to a picture, and text that only mentions one, as they are", () => {
    const update = done({
      rawOutput: { url: "https://example.test/a.png", type: "image", note: "see data:image/png;base64, below" },
    });
    const event = eventOf(update);
    expect(event.media).toBeUndefined();
    expect(event.summary.result!.text).toBe(JSON.stringify((update as { rawOutput: unknown }).rawOutput));
  });

  it("does not rebuild an update that holds none", () => {
    const rawOutput = { lines: ["a", { b: 1 }], none: null };
    const taken = takeUpdateMedia(done({ rawOutput })).update as { rawOutput: unknown };
    expect(taken.rawOutput).toBe(rawOutput);
  });

  it("drops a body nested too deeply to walk instead of failing the update", () => {
    let deep: unknown = image();
    for (let i = 0; i < 200_000; i++) deep = [deep];
    const event = eventOf(done({ rawOutput: deep }));
    expect(event.summary).toEqual({ kind: "tool_call_update", toolCallId: "t1", status: "completed" });
  });
});

describe("a Claude Agent SDK tool result", () => {
  const result = (content: unknown) =>
    sessionUpdates(
      {
        type: "user",
        parent_tool_use_id: null,
        session_id: "s",
        message: { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content }] },
      } as unknown as SDKMessage,
      new Map([["t1", "Read"]]),
    );
  const base64 = (data: string) => ({ type: "image", source: { type: "base64", media_type: "image/png", data } });

  it("keeps its pictures between its text, in order", () => {
    const [update] = result([
      { type: "text", text: "one" },
      { type: "text", text: "two" },
      base64(PICTURE),
      base64(OTHER),
    ]);
    const event = eventOf(update!);
    expect(event.media?.map((m) => "data" in m && m.data)).toEqual([PICTURE, OTHER]);
    expect(event.summary.result!.text).toContain("one\\ntwo");
  });

  it("leaves a note for a picture given by address or file id, and fetches nothing", () => {
    const [update] = result([
      { type: "image", source: { type: "url", url: "https://example.test/a.png" } },
      { type: "image", source: { type: "file", file_id: "file_1" } },
    ]);
    expect(update).toMatchObject({ content: [block({ type: "text", text: "[image]\n[image]" })] });
    expect(eventOf(update!).media).toBeUndefined();
  });

  it("logs a result that is only text exactly as before", () => {
    const text = (t: string) => [block({ type: "text", text: t })];
    expect(result("plain")[0]).toMatchObject({ content: text("plain") });
    expect(
      result([
        { type: "text", text: "a" },
        { type: "text", text: "b" },
      ])[0],
    ).toMatchObject({ content: text("a\nb") });
    for (const none of ["", [], [{ type: "text", text: "" }], undefined])
      expect(result(none)[0]).not.toHaveProperty("content");
  });
});

describe("a Codex app-server item", () => {
  const completed = (item: Record<string, unknown>) => codexItemUpdate({ id: "c1", ...item } as never, "completed")!;

  it("gives the pictures an MCP tool returned", () => {
    const update = completed({
      type: "mcpToolCall",
      status: "completed",
      result: { content: [{ type: "text", text: "shot" }, image()], structuredContent: null, _meta: null },
    });
    const event = eventOf(update);
    expect(event.media).toEqual([{ data: PICTURE, mediaType: "image/png" }]);
    expect(event.summary.result!.text).toContain("shot");
  });

  it("gives the pictures and recordings of a function's output, and nothing else of it", () => {
    const update = completed({
      type: "functionCallOutput",
      name: "screenshot",
      namespace: null,
      output: [
        { type: "input_text", text: "kept out as before" },
        { type: "input_image", image_url: `data:image/png;base64,${PICTURE}` },
        { type: "input_image", file_id: "file_1" },
        { type: "input_image", image_url: "https://example.test/a.png?token=t" },
        null,
        { type: "input_audio", audio_url: `data:audio/mpeg;base64,${SOUND}` },
      ],
    });
    const event = eventOf(update);
    expect(event.media).toEqual([
      { data: PICTURE, mediaType: "image/png" },
      { data: SOUND, mediaType: "audio/mpeg" },
    ]);
    expect(event.summary.result!.text).toBe(
      '[{"type":"input_image","image_url":"[image]"},{"type":"input_audio","audio_url":"[audio]"}]',
    );
    expect(completed({ type: "functionCallOutput", output: "only text" })).toEqual({
      sessionUpdate: "tool_call_update",
      toolCallId: "c1",
      status: "completed",
    });
  });

  it("gives the picture Codex made, and never the path it saved it to", () => {
    const made = { type: "imageGeneration", status: "completed", result: PICTURE, savedPath: "/home/someone/a.png" };
    const event = eventOf(completed(made));
    expect(event.media).toEqual([{ data: PICTURE, mediaType: "image/*" }]);
    expect(JSON.stringify(event.summary)).not.toContain("someone");
    expect(completed({ type: "imageGeneration", status: "failed", result: "" })).toEqual({
      sessionUpdate: "tool_call_update",
      toolCallId: "c1",
      status: "failed",
    });
  });

  it("names a viewed picture only by what Codex calls the item: its path is not read", () => {
    const event = eventOf(completed({ type: "imageView", path: "/home/someone/a.png" }));
    expect(event).toMatchObject({ summary: { status: "completed" } });
    expect(event.media).toBeUndefined();
  });
});
