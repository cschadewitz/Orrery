// The MCP servers of a Codex app-server thread (#1163).
import {
  codexForeignMcpServer,
  codexForeignMcpServers,
  codexMcpServersConfig,
  codexMcpStartupProblem,
} from "../../../packages/agents/src/codex-app-server-mcp.js";

const server = (name, more = {}) => ({ name, command: "/bin/x", args: ["a"], env: {}, ...more });

export default {
  config: {
    run: (servers) => codexMcpServersConfig("codex", servers),
    cases: [
      { name: "none", input: [] },
      {
        name: "two, one with an environment and a secret",
        input: [server("files"), server("git-hub_2", { env: { A: "1", TOKEN: { secret: "t" }, B: "" } })],
      },
      { name: "only a secret", input: [server("s", { env: { TOKEN: { secret: "t" } } })] },
      {
        name: "a prototype's name",
        input: [JSON.parse('{"name":"__proto__","command":"x","args":[],"env":{}}'), server("constructor")],
      },
      { name: "a name Codex refuses", input: [server("a.b")] },
      { name: "no name", input: [server("")] },
      { name: "64 characters", input: [server("a".repeat(64))] },
      { name: "65 characters", input: [server("a".repeat(65))] },
      { name: "letters outside ASCII", input: [server("é")] },
      { name: "twice", input: [server("a"), server("a")] },
    ],
  },
  startup: {
    run: codexMcpStartupProblem,
    cases: [
      { name: "starting", input: { name: "a", status: "starting" } },
      { name: "ready", input: { name: "a", status: "ready", error: null } },
      { name: "failed", input: { name: "a", status: "failed", error: "why" } },
      { name: "cancelled", input: { name: "a", status: "cancelled" } },
      { name: "no name", input: { status: "ready" } },
      { name: "an empty name", input: { name: "", status: "ready" } },
      { name: "a name that is not text", input: { name: 1, status: "ready" } },
      { name: "an unknown status", input: { name: "a", status: "Ready" } },
      { name: "no status", input: { name: "a" } },
      { name: "a malformed error", input: { name: "a", status: "failed", error: { why: 1 } } },
    ],
  },
  foreign: {
    run: (answer) => codexForeignMcpServers("codex", answer, new Set(["files", "git-hub_2"])),
    cases: [
      { name: "none", input: { data: [], nextCursor: null } },
      { name: "own", input: { data: [{ name: "files" }, { name: "git-hub_2" }] } },
      { name: "others", input: { data: [{ name: "codex_apps" }, { name: "files" }, { name: "" }, { name: "x y" }] } },
      ...[
        null,
        [],
        "x",
        {},
        { data: null },
        { data: {} },
        { data: [null] },
        { data: [{ name: 1 }] },
        { data: [{ name: "files" }, {}] },
      ].map((input, i) => ({ name: `malformed ${i}`, input })),
    ],
  },
  refusal: {
    run: (names) => {
      const e = codexForeignMcpServer("codex", names);
      return [e.code, e.message, e.details];
    },
    cases: [
      { name: "one", input: ["other"] },
      { name: "two", input: ["other", "a b\nc"] },
      { name: "the connector server", input: ["codex_apps"] },
      { name: "it and another", input: ["x", "codex_apps"] },
    ],
  },
};
