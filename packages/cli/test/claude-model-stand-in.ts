/**
 * A local endpoint that plays the model for a real Claude Code, so the acceptance suites
 * (`claude-sdk-acceptance-1120.test.ts`, `claude-sdk-windows-1803.test.ts`) need no account or key.
 */
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";

type Block = { type: string; text?: string; content?: unknown; is_error?: boolean };
type Message = { role: string; content: string | Block[] };
export interface Request {
  model: string;
  messages: Message[];
  tools?: { name: string }[];
  output_config?: { effort?: string };
  thinking?: unknown;
}

/**
 * A Messages endpoint. A prompt holding `CALL:{...}` is answered with that tool call, and one
 * holding `LOOP:{...}` with that call every time; `TOKENS:<n>` reports n input tokens a call. Anything
 * after a tool result, or any other prompt, with "done: " and the last tool result's text. Claude Code
 * can add `system` messages of its own after either (what the sandbox allows now). A
 * prompt holding `SLOW` is answered only after a long wait (or never, when the turn is cancelled
 * and the request goes away). Every request body is kept.
 */
export function modelStandIn(): Promise<{ server: Server; url: string; requests: Request[] }> {
  const requests: Request[] = [];
  let n = 0;
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (d: Buffer) => (body += d.toString()));
    req.on("end", () => {
      if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ input_tokens: 1 }));
        return;
      }
      const request = JSON.parse(body) as Request;
      const blocks = (m: Message): Block[] =>
        typeof m.content === "string" ? [{ type: "text", text: m.content }] : m.content;
      const userText = request.messages
        .filter((m) => m.role === "user")
        .flatMap(blocks)
        .filter((b) => b.type === "text")
        .map((b) => b.text ?? "")
        .join("\n");
      // Claude Code's side requests (titles, summaries) carry no tools: answer them plainly.
      const main = (request.tools?.length ?? 0) > 0;
      if (main) requests.push(request);
      const last = request.messages.findLast((m) => m.role !== "system")!;
      const result = blocks(last).find((b) => b.type === "tool_result");
      const calls = [...userText.matchAll(/CALL:(\{.*\})/g)];
      // `LOOP:{...}` asks for that call again after every result, so the turn never ends by itself.
      const loop = /LOOP:(\{.*\})/.exec(userText);
      const call = !main
        ? undefined
        : loop
          ? (JSON.parse(loop[1]!) as { name: string; input: unknown })
          : !result && calls.length
            ? (JSON.parse(calls[calls.length - 1]![1]!) as { name: string; input: unknown })
            : undefined;
      // `TOKENS:<n>` reports that many input tokens per call, so each call has a price (#1138).
      const tokens = Number(/TOKENS:(\d+)/.exec(userText)?.[1] ?? 1);
      const resultText = result
        ? typeof result.content === "string"
          ? result.content
          : JSON.stringify(result.content)
        : "";
      const id = `msg_${++n}`;
      const events: [string, unknown][] = [
        [
          "message_start",
          {
            type: "message_start",
            message: {
              id,
              type: "message",
              role: "assistant",
              model: request.model,
              content: [],
              stop_reason: null,
              stop_sequence: null,
              usage: { input_tokens: tokens, output_tokens: 1 },
            },
          },
        ],
      ];
      let stop = "end_turn";
      if (call) {
        stop = "tool_use";
        events.push(
          [
            "content_block_start",
            {
              type: "content_block_start",
              index: 0,
              content_block: { type: "tool_use", id: `toolu_${n}`, name: call.name, input: {} },
            },
          ],
          [
            "content_block_delta",
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "input_json_delta", partial_json: JSON.stringify(call.input) },
            },
          ],
        );
      } else {
        const text = `done: ${resultText}`.slice(0, 2000);
        events.push(
          ["content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }],
          ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } }],
        );
      }
      events.push(
        ["content_block_stop", { type: "content_block_stop", index: 0 }],
        [
          "message_delta",
          { type: "message_delta", delta: { stop_reason: stop, stop_sequence: null }, usage: { output_tokens: 1 } },
        ],
        ["message_stop", { type: "message_stop" }],
      );
      const send = () => {
        if (res.destroyed) return;
        res.writeHead(200, { "content-type": "text/event-stream" });
        for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
        res.end();
      };
      if (main && /\bSLOW\b/.test(userText) && !result) setTimeout(send, 60_000).unref();
      else send();
    });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () =>
      resolve({ server, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, requests }),
    ),
  );
}
