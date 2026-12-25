// `orrery mcp --toolset peers` as its client sees it: a client's lines, written out one by one, the
// lines the server writes back in their own bytes, the calls it makes to the daemon, and what it says
// on stderr. The server is left alone until it has nothing more to do between one step and the next.
import { PassThrough } from "node:stream";
import { StdioServerTransport } from "../../../packages/integrations/node_modules/@modelcontextprotocol/server/dist/stdio.mjs";
import { serveSessionToolsetStdio } from "../../../packages/integrations/src/mcp/session.js";
import { OrreryError } from "@orrery/core";

const settle = async () => {
  for (let i = 0; i < 20; i++) await new Promise((resolve) => setImmediate(resolve));
};

const tools = [
  {
    name: "inbox_read",
    description: "Read “your” inbox.",
    inputSchema: {
      type: "object",
      properties: { limit: { type: "integer", minimum: 1 } },
      additionalProperties: false,
    },
  },
  { name: "peer_send", description: "Send.", inputSchema: { $schema: "x", required: ["to"], type: "object" } },
];

/** What the daemon answers a call of a tool, by the tool's name. */
const answers = {
  inbox_read: async () => ({ text: '{"messages":[]}' }),
  refused: async () => ({ text: "no", isError: true }),
  not_error: async () => ({ text: "", isError: false }),
  lost: async () => {
    throw new Error("connection reset");
  },
  ended: async () => {
    throw new OrreryError("AGENT_TRANSPORT", "this session's access has ended", { code: "AUTH_INVALID" });
  },
  other: async () => {
    throw new OrreryError("AGENT_TRANSPORT", "the daemon refused the call", { code: "AUTH_FORBIDDEN" });
  },
  waits: (signal) =>
    new Promise((resolve, reject) => {
      signal.addEventListener("abort", () => reject(new Error("aborted")));
    }),
  late: (signal) =>
    new Promise((resolve) => {
      signal.addEventListener("abort", () => resolve({ text: "late" }));
    }),
};

async function play({ steps, list }) {
  const input = new PassThrough();
  const output = new PassThrough();
  let written = "";
  output.on("data", (chunk) => (written += chunk));
  let errors = 0;
  const write = process.stderr.write;
  process.stderr.write = (text) => {
    if (text !== "Orrery session MCP transport error\n") throw new Error(`stderr: ${text}`);
    errors += 1;
    return true;
  };
  const calls = [];
  const nonces = [];
  const backend = {
    list: async () => {
      calls.push("list");
      if (list === "fails") throw new OrreryError("AGENT_TRANSPORT", "the daemon is unavailable");
      if (list === "plain") throw new Error("plain words");
      return tools;
    },
    call: async (tool, callId, args, signal) => {
      const nonce = callId.slice(0, 36);
      if (!nonces.includes(nonce)) nonces.push(nonce);
      const call = { tool, callId: `${nonces.indexOf(nonce)}${callId.slice(36)}`, args };
      calls.push(call);
      signal.addEventListener("abort", () => (call.aborted = true));
      return answers[tool](signal);
    },
  };
  const transport = new StdioServerTransport(input, output);
  const served = serveSessionToolsetStdio("peers", backend, transport);
  const seen = [];
  try {
    await settle();
    for (const step of steps) {
      written = "";
      const before = errors;
      if (step === "end") input.end();
      else input.write(typeof step === "string" ? step : `${JSON.stringify(step)}\n`);
      await settle();
      seen.push({ written, errors: errors - before });
    }
    return { seen, calls };
  } finally {
    await served.close();
    process.stderr.write = write;
  }
}

const request = (id, method, params) => ({ jsonrpc: "2.0", id, method, ...(params === undefined ? {} : { params }) });
const notification = (method, params) => ({ jsonrpc: "2.0", method, ...(params === undefined ? {} : { params }) });
const initialize = (protocolVersion, id = 0) =>
  request(id, "initialize", { protocolVersion, capabilities: {}, clientInfo: { name: "agent", version: "1" } });
const initialized = notification("notifications/initialized");
const call = (id, name, args) =>
  request(id, "tools/call", { name, ...(args === undefined ? {} : { arguments: args }) });
const legacy = [initialize("2025-06-18"), initialized];

const envelope = (version = "2026-07-28") => ({
  "io.modelcontextprotocol/protocolVersion": version,
  "io.modelcontextprotocol/clientInfo": { name: "agent", version: "1" },
  "io.modelcontextprotocol/clientCapabilities": {},
});
const modern = (id, method, params = {}, meta = envelope()) => request(id, method, { ...params, _meta: meta });
const without = (key) => {
  const meta = envelope();
  delete meta[`io.modelcontextprotocol/${key}`];
  return meta;
};

export default {
  play: {
    run: play,
    cases: [
      ...["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07", "2026-07-28", "1.0", ""].map(
        (version) => ({ name: `initialize ${version}`, input: { steps: [initialize(version)] } }),
      ),
      {
        name: "a session",
        input: {
          steps: [
            ...legacy,
            request(1, "ping"),
            request(2, "tools/list"),
            request("three", "tools/list", { cursor: "x" }),
            call(4, "inbox_read"),
            call("five", "inbox_read", { limit: 2, deep: { é: [1.5, null] } }),
            call(6, "refused", {}),
            call(7, "not_error", {}),
            call(8, "lost", {}),
            call(9, "ended", {}),
            call(10, "other", {}),
            "end",
          ],
        },
      },
      { name: "the list fails", input: { list: "fails", steps: [...legacy, request(1, "tools/list")] } },
      { name: "the list fails otherwise", input: { list: "plain", steps: [...legacy, request(1, "tools/list")] } },
      {
        name: "arguments that are too large",
        input: {
          steps: [
            ...legacy,
            call(1, "inbox_read", { a: "é".repeat(32 * 1024) }),
            call(2, "inbox_read", { a: "x".repeat(64 * 1024 - 8) }),
          ],
        },
      },
      {
        name: "requests that are not whole",
        input: {
          steps: [
            ...legacy,
            request(1, "tools/call"),
            request(2, "tools/call", {}),
            request(3, "tools/call", { name: 5 }),
            request(4, "tools/call", { name: "inbox_read", arguments: [] }),
            request(5, "tools/call", { name: "inbox_read", arguments: null }),
            request(6, "tools/call", { name: "inbox_read", arguments: "x" }),
            request(7, "tools/call", { name: "inbox_read", _meta: { progressToken: 4, other: { a: 1 } } }),
            request(8, "tools/call", { name: "inbox_read", _meta: { progressToken: {} } }),
            request(9, "tools/call", { name: "inbox_read", _meta: 4 }),
            request(10, "tools/call", { name: "inbox_read", task: { ttl: 5 } }),
            request(11, "tools/call", { name: "inbox_read", extra: 1 }),
            request(12, "tools/call", { name: "inbox_read", task: 5 }),
            request(13, "tools/list", { cursor: 5 }),
            request(14, "tools/list", { _meta: { progressToken: 1 } }),
            request(15, "ping", { a: 1 }),
          ],
        },
      },
      {
        name: "methods it does not serve",
        input: {
          steps: [
            ...legacy,
            request(1, "resources/list"),
            request(2, "prompts/list"),
            request(3, "logging/setLevel", { level: "debug" }),
            request(4, "completion/complete", {}),
            request(5, "nothing"),
            request(6, ""),
            request(7, "server/discover"),
            request(8, "subscriptions/listen", {}),
            request(9, "tasks/list"),
            request(10, "tasks/get", { taskId: "x" }),
            notification("nothing"),
            notification("notifications/roots/list_changed"),
            notification("notifications/progress", { progressToken: 1, progress: 1 }),
          ],
        },
      },
      {
        name: "lines that are not messages",
        input: {
          steps: [
            ...legacy,
            "\n",
            "  \n",
            "not json\n",
            "[]\n",
            "{}\n",
            "4\n",
            'null\n{"jsonrpc":"2.0","id":1,"method":"ping"}\n',
            '{"jsonrpc":"1.0","id":2,"method":"ping"}\n',
            '{"id":3,"method":"ping"}\n',
            '{"jsonrpc":"2.0","id":null,"method":"ping"}\n',
            '{"jsonrpc":"2.0","id":1.5,"method":"ping"}\n',
            '{"jsonrpc":"2.0","id":{},"method":"ping"}\n',
            '{"jsonrpc":"2.0","id":4,"method":5}\n',
            '{"jsonrpc":"2.0","id":5,"method":"ping","params":[]}\n',
            '{"jsonrpc":"2.0","id":6,"method":"ping","params":null}\n',
            '{"jsonrpc":"2.0","id":7,"method":"ping","extra":1}\n',
            '{"jsonrpc":"2.0","id":8,"result":{}}\n',
            '{"jsonrpc":"2.0","id":9,"error":{"code":1,"message":"x"}}\n',
            '{"jsonrpc":"2.0","error":{"code":1,"message":"x"}}\n',
            '[{"jsonrpc":"2.0","id":10,"method":"ping"}]\n',
            '{"jsonrpc":"2.0","id":11,"method":"ping"}\r\n',
            '{"jsonrpc":"2.0","id":12,"meth',
            'od":"ping"}\n{"jsonrpc":"2.0","id":13,"method":"ping"}\n{"jsonrpc"',
            ':"2.0","id":14,"method":"ping"}',
            "end",
          ],
        },
      },
      {
        name: "calls that are cancelled",
        input: {
          steps: [
            ...legacy,
            call(1, "waits", {}),
            request(2, "ping"),
            notification("notifications/cancelled", { requestId: 1, reason: "no longer needed" }),
            call("a", "late", {}),
            notification("notifications/cancelled", { requestId: 5 }),
            notification("notifications/cancelled", {}),
            notification("notifications/cancelled", { requestId: "a" }),
            notification("notifications/cancelled"),
            call(1, "inbox_read"),
          ],
        },
      },
      {
        name: "calls that the end of input finds unanswered",
        input: { steps: [...legacy, call(1, "waits", {}), call(2, "late", {}), "end"] },
      },
      {
        name: "a call with an id in use",
        input: {
          steps: [
            ...legacy,
            call(1, "waits", {}),
            call(1, "inbox_read"),
            notification("notifications/cancelled", { requestId: 1 }),
          ],
        },
      },
      {
        name: "two messages in one write",
        input: {
          steps: [
            [...legacy, call(1, "inbox_read"), request(2, "ping")]
              .map((message) => `${JSON.stringify(message)}\n`)
              .join(""),
          ],
        },
      },
      {
        name: "a call with no handshake",
        input: { steps: [call(1, "inbox_read", {}), request(2, "tools/list"), initialize("2025-06-18", 3)] },
      },
      {
        name: "a second handshake",
        input: { steps: [...legacy, initialize("2025-11-25", 1), request(2, "tools/list")] },
      },
      {
        name: "a handshake that is not whole",
        input: {
          steps: [
            request(1, "initialize"),
            request(2, "initialize", { protocolVersion: "2025-06-18" }),
            request(3, "initialize", { protocolVersion: 5, capabilities: {}, clientInfo: { name: "a", version: "1" } }),
            request(4, "initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "a" } }),
            initialize("2025-06-18", 5),
          ],
        },
      },
      { name: "a notification first", input: { steps: [initialized, initialize("2025-06-18")] } },
      { name: "an answer first", input: { steps: [{ jsonrpc: "2.0", id: 1, result: {} }, initialize("2025-06-18")] } },
      { name: "nothing but the end", input: { steps: ["end"] } },
      {
        name: "a session of the stateless revision",
        input: {
          steps: [
            modern(1, "server/discover"),
            modern(2, "tools/list"),
            modern(3, "tools/call", { name: "inbox_read", arguments: { limit: 1 } }),
            modern("four", "tools/call", { name: "refused" }),
            modern(5, "tools/call", { name: "lost" }),
            modern(6, "tools/call", { name: "ended" }),
            modern(7, "tools/call", {}),
            modern(8, "tools/call", { name: "inbox_read", arguments: [] }),
            modern(9, "ping"),
            modern(10, "resources/list"),
            modern(11, "nothing"),
            modern(12, "server/discover"),
            modern(13, "initialize", {
              protocolVersion: "2026-07-28",
              capabilities: {},
              clientInfo: { name: "a", version: "1" },
            }),
            modern(14, "logging/setLevel", { level: "debug" }),
            initialize("2025-06-18", 15),
            request(16, "tools/list"),
            request(17, "tools/list", {}),
            request(18, "server/discover", {}),
            "end",
          ],
        },
      },
      {
        name: "calls that go on from a state",
        input: {
          steps: [
            modern(1, "server/discover"),
            modern(2, "tools/call", { name: "inbox_read", requestState: 6 }),
            modern(3, "tools/call", { name: "inbox_read", requestState: null }),
            modern(4, "tools/call", { name: "inbox_read", requestState: "a state", inputResponses: 5 }),
            modern(5, "tools/call", { name: 5, requestState: 6 }),
            modern(6, "tools/list", { requestState: 6 }),
          ],
        },
      },
      {
        name: "calls that go on from a state, of an older revision",
        input: { steps: [...legacy, request(1, "tools/call", { name: "inbox_read", requestState: 6 })] },
      },
      {
        name: "problems that are too long to tell whole",
        input: {
          steps: ["", "a"].map((start) =>
            request(1, "initialize", {
              protocolVersion: "2025-06-18",
              capabilities: { experimental: { [start + "😀".repeat(5_000)]: 5 } },
              clientInfo: { name: "agent", version: "1" },
            }),
          ),
        },
      },
      {
        name: "the stateless revision without discovery",
        input: { steps: [modern(1, "tools/list"), modern(2, "server/discover")] },
      },
      {
        name: "a probe, then the older handshake",
        input: {
          steps: [
            modern(1, "server/discover"),
            initialize("2025-06-18", 2),
            initialized,
            call(3, "inbox_read"),
            modern(4, "tools/list"),
          ],
        },
      },
      {
        name: "two probes",
        input: { steps: [modern(1, "server/discover"), modern(2, "server/discover"), modern(3, "tools/list")] },
      },
      {
        name: "envelopes that are not whole",
        input: {
          steps: [
            modern(1, "server/discover", {}, without("clientInfo")),
            modern(2, "server/discover", {}, without("clientCapabilities")),
            modern(3, "server/discover", {}, { ...envelope(), "io.modelcontextprotocol/protocolVersion": 5 }),
            modern(4, "server/discover", {}, { ...envelope(), "io.modelcontextprotocol/clientInfo": { name: 5 } }),
            modern(5, "server/discover", {}, { ...envelope(), "io.modelcontextprotocol/clientCapabilities": [] }),
            modern(6, "server/discover", {}, envelope("2027-01-01")),
            modern(7, "server/discover", {}, envelope("2025-06-18")),
            modern(8, "tools/list", {}, envelope("2027-01-01")),
            { ...notification("nothing", { _meta: envelope("2027-01-01") }) },
            { ...notification("nothing", { _meta: without("clientCapabilities") }) },
            modern(9, "tools/list"),
            modern(10, "tools/list", {}, envelope("2027-01-01")),
            modern(11, "tools/list", {}, without("clientCapabilities")),
            modern(12, "tools/list", {}, { ...envelope(), "io.modelcontextprotocol/clientInfo": 5 }),
          ],
        },
      },
      {
        name: "subscriptions of the stateless revision",
        input: {
          steps: [
            modern(1, "tools/list"),
            modern(2, "subscriptions/listen", { notifications: { toolsListChanged: true } }),
            modern(3, "subscriptions/listen", {}),
            modern(4, "subscriptions/listen", { notifications: { resourceSubscriptions: ["a"] } }),
            request(5, "subscriptions/listen", { notifications: {} }),
            notification("notifications/cancelled", { requestId: 2 }),
            notification("notifications/cancelled", { requestId: 4, _meta: envelope() }),
            modern(4, "subscriptions/listen", { notifications: {} }),
            "end",
          ],
        },
      },
      {
        name: "calls of the stateless revision that are cancelled",
        input: {
          steps: [
            modern(1, "tools/call", { name: "waits" }),
            notification("notifications/cancelled", { requestId: 1, _meta: envelope() }),
            modern(2, "tools/call", { name: "late" }),
            notification("notifications/cancelled", { requestId: 2 }),
          ],
        },
      },
    ],
  },
};
