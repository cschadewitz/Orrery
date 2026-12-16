/**
 * The model behind the native peer qualification (#1856, `peers-native-1856.test.ts`): a scripted
 * Anthropic Messages endpoint that real Claude Code processes talk to, one per collaborating step.
 * It decides nothing about delivery. It plays each agent's part from the conversation Claude Code
 * sends it, so every peer tool call is one the real Claude Code made through Orrery's in-process
 * `orrery` server, and every message an agent "reads" is one that came back to it as a tool result
 * or in a prompt Orrery composed.
 *
 * A step's prompt names its part as `ROLE:<name>`; each part is a small script over the tool
 * results so far (the ids it needs come from earlier results). Every request is kept, with the
 * part that made it, so the test can say what the model was shown.
 */
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";

export type Block = {
  type: string;
  text?: string;
  id?: string;
  name?: string;
  input?: unknown;
  tool_use_id?: string;
  content?: unknown;
  is_error?: boolean;
};
export type Message = { role: string; content: string | Block[] };
export interface MessagesRequest {
  model: string;
  messages: Message[];
  tools?: { name: string }[];
  system?: unknown;
}

/** The next thing the model does: call a tool, or answer with text and end the turn. */
export type Move =
  | { call: string; input: Record<string, unknown> }
  | { text: string }
  /** Answer only once `until` resolves (or the request goes away): a turn held open. */
  | { hold: Promise<unknown>; then: Move };

/** What a part's script sees of the conversation since its turn's prompt. */
export interface TurnView {
  /** The role from `ROLE:<name>` in the first prompt of the session. */
  role: string;
  /** The text of this turn's prompt (the last user message that is not a tool result). */
  prompt: string;
  /** Every prompt of the session so far, in order; the last is `prompt`. */
  prompts: string[];
  /** This turn's tool calls and their results so far, in order. */
  steps: { name: string; input: unknown; result: string; isError: boolean }[];
  /** Text Claude Code added beside the tool results of this turn (hook context, reminders). */
  besideResults: string[];
  /** The tool names Claude Code offered. */
  tools: string[];
  /** Everything Claude Code sent for this turn after its prompt, as JSON: to find text anywhere in it. */
  raw: string;
}

export type Script = (view: TurnView) => Move;

export interface ModelStandIn {
  server: Server;
  url: string;
  /** Every main request (one that offered tools), with its part. */
  requests: { role: string; request: MessagesRequest; view: TurnView }[];
  close(): Promise<void>;
}

const blocks = (m: Message): Block[] =>
  typeof m.content === "string" ? [{ type: "text", text: m.content }] : m.content;

const resultText = (block: Block): string =>
  typeof block.content === "string"
    ? block.content
    : Array.isArray(block.content)
      ? (block.content as Block[]).map((b) => b.text ?? "").join("")
      : JSON.stringify(block.content ?? "");

/** Read the conversation the way a part's script needs it. */
export function viewOf(request: MessagesRequest): TurnView {
  const isPrompt = (m: Message) => m.role === "user" && !blocks(m).some((b) => b.type === "tool_result");
  const prompts = request.messages.filter(isPrompt).map((m) =>
    blocks(m)
      .filter((b) => b.type === "text")
      .map((b) => b.text ?? "")
      .join("\n"),
  );
  let start = -1;
  request.messages.forEach((m, i) => {
    if (isPrompt(m)) start = i;
  });
  const steps: TurnView["steps"] = [];
  const besideResults: string[] = [];
  const pending = new Map<string, { name: string; input: unknown }>();
  for (const m of request.messages.slice(start + 1)) {
    for (const b of blocks(m)) {
      if (m.role === "assistant" && b.type === "tool_use") pending.set(b.id!, { name: b.name!, input: b.input });
      if (m.role === "user" && b.type === "tool_result") {
        const call = pending.get(b.tool_use_id!);
        steps.push({
          name: call?.name ?? "?",
          input: call?.input,
          result: resultText(b),
          isError: b.is_error === true,
        });
      }
      if (m.role === "user" && b.type === "text" && b.text) besideResults.push(b.text);
    }
  }
  const all = prompts.join("\n");
  const role = /ROLE:([a-z-]+)/.exec(all)?.[1] ?? "?";
  return {
    role,
    prompt: prompts[prompts.length - 1] ?? "",
    prompts,
    steps,
    besideResults,
    tools: (request.tools ?? []).map((t) => t.name),
    raw: JSON.stringify(request.messages.slice(start + 1)),
  };
}

function sse(
  res: ServerResponse,
  model: string,
  id: string,
  move: { call: string; input: unknown } | { text: string },
) {
  const events: [string, unknown][] = [
    [
      "message_start",
      {
        type: "message_start",
        message: {
          id,
          type: "message",
          role: "assistant",
          model,
          content: [],
          stop_reason: null,
          stop_sequence: null,
          usage: { input_tokens: 1, output_tokens: 1 },
        },
      },
    ],
  ];
  let stop = "end_turn";
  if ("call" in move) {
    stop = "tool_use";
    events.push(
      [
        "content_block_start",
        {
          type: "content_block_start",
          index: 0,
          content_block: { type: "tool_use", id: `toolu_${id}`, name: move.call, input: {} },
        },
      ],
      [
        "content_block_delta",
        {
          type: "content_block_delta",
          index: 0,
          delta: { type: "input_json_delta", partial_json: JSON.stringify(move.input) },
        },
      ],
    );
  } else
    events.push(
      ["content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }],
      [
        "content_block_delta",
        { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: move.text } },
      ],
    );
  events.push(
    ["content_block_stop", { type: "content_block_stop", index: 0 }],
    [
      "message_delta",
      { type: "message_delta", delta: { stop_reason: stop, stop_sequence: null }, usage: { output_tokens: 1 } },
    ],
    ["message_stop", { type: "message_stop" }],
  );
  res.writeHead(200, { "content-type": "text/event-stream" });
  for (const [event, data] of events) res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
  res.end();
}

/** Start the endpoint. `scripts` plays each part; a part with no script answers "done". */
export function modelStandIn(scripts: Record<string, Script>): Promise<ModelStandIn> {
  const requests: ModelStandIn["requests"] = [];
  // The scripted parts, fixed when the endpoint starts.
  const scripted: readonly (readonly [string, Script])[] = Object.entries(scripts);
  let n = 0;
  const answer = async (req: IncomingMessage, res: ServerResponse, body: string) => {
    if (!req.url?.startsWith("/v1/messages") || req.url.includes("count_tokens")) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ input_tokens: 1 }));
      return;
    }
    const request = JSON.parse(body) as MessagesRequest;
    const id = `msg_${++n}`;
    // Claude Code's side requests (titles, summaries) carry no tools: answer them plainly.
    if (!(request.tools?.length ?? 0)) return sse(res, request.model, id, { text: "ok" });
    const view = viewOf(request);
    requests.push({ role: view.role, request, view });
    // The role comes from the request, so it never names a property: it is compared against the
    // finite list of parts this test scripted, and an unknown role gets the plain "done" answer.
    const script = scripted.find(([role]) => role === view.role)?.[1];
    let move: Move = script ? script(view) : { text: "done" };
    while ("hold" in move) {
      const held = move;
      const gone = new Promise<void>((resolve) => res.once("close", () => resolve()));
      await Promise.race([held.hold, gone]);
      if (res.destroyed || res.writableEnded) return;
      move = held.then;
    }
    sse(res, request.model, id, move);
  };
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (d: Buffer) => (body += d.toString()));
    req.on("end", () => {
      answer(req, res, body).catch((error: unknown) => {
        if (!res.headersSent) res.writeHead(500, { "content-type": "application/json" });
        res.end(JSON.stringify({ type: "error", error: { type: "api_error", message: String(error) } }));
      });
    });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () =>
      resolve({
        server,
        url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
        requests,
        close: () =>
          new Promise<void>((done) => {
            server.closeAllConnections();
            server.close(() => done());
          }),
      }),
    ),
  );
}

/** A tool result as JSON, or undefined when it is not (a refusal is text). */
export function json<T = Record<string, unknown>>(text: string): T | undefined {
  try {
    return JSON.parse(text) as T;
  } catch {
    return undefined;
  }
}
