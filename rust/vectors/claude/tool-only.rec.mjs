// What a tool-only session starts with, accepts and sends, from packages/agents/src/claude-sdk/tool-only.ts.
import {
  CLAUDE_SDK_TOOL_ONLY_SETTINGS,
  claudeSdkToolOnlyBreach,
  claudeSdkToolOnlyOptions,
  claudeSdkToolOnlyProblem,
  claudeSdkToolOnlyText,
} from "../../../packages/agents/src/claude-sdk/tool-only.js";

const LIST_RUNS = "mcp__orrery-coordinator__list_runs";
const own = { tools: [LIST_RUNS], mcp_servers: [{ name: "orrery-coordinator" }], plugins: [] };
const tool = { name: "list_runs", description: "Lists runs.", inputSchema: { type: "object" } };
const none = {
  orreryRead: false,
  mcpServers: 0,
  subagents: 0,
  outputSchema: false,
  fileCheckpoints: false,
  fork: false,
  remote: false,
};
const server = (name, ...tools) => ({ name, tools });

export default {
  launch: {
    run: () => ({ options: claudeSdkToolOnlyOptions({}), settings: CLAUDE_SDK_TOOL_ONLY_SETTINGS }),
    cases: [{ input: {} }],
  },
  problem: {
    run: ({ asked, servers }) => {
      const problem = claudeSdkToolOnlyProblem("coord", { servers }, { ...none, ...asked });
      if (problem) throw problem;
    },
    cases: [
      { input: { asked: {}, servers: [server("orrery-coordinator", tool)] } },
      ...["remote", "orreryRead", "outputSchema", "fileCheckpoints", "fork"].map((asked) => ({
        input: { asked: { [asked]: true }, servers: [] },
      })),
      ...["mcpServers", "subagents"].map((asked) => ({ input: { asked: { [asked]: 1 }, servers: [] } })),
      ...["orrery", "a__b", "a b", "-_", "x".repeat(65), ""].map((name) => ({
        input: { asked: {}, servers: [server(name, tool)] },
      })),
      { input: { asked: {}, servers: [server("a"), server("a")] } },
      { input: { asked: {}, servers: [server("a", { ...tool, name: "no spaces" })] } },
      { input: { asked: {}, servers: [server("a", { ...tool, name: "x".repeat(65) })] } },
    ],
  },
  breach: {
    run: ({ init }) => claudeSdkToolOnlyBreach(init, new Set([LIST_RUNS]), ["orrery-coordinator"]),
    cases: [
      own,
      {},
      { tools: "Bash", mcp_servers: {}, plugins: null },
      { ...own, tools: [LIST_RUNS, "Bash", 7, null, { a: 1 }, ["b", null, 2]] },
      { ...own, tools: [], mcp_servers: [{ name: "x" }] },
      { ...own, mcp_servers: [null, "orrery-coordinator", {}, { name: 3 }, { name: "orrery-coordinator" }] },
      { ...own, plugins: [{ name: "p", path: "/p" }, null, "q", { name: true }] },
      { ...own, tools: Array.from({ length: 12 }, (_, i) => `T${i}`) },
    ].map((init) => ({ input: { init } })),
  },
  text: {
    run: ({ text }) => claudeSdkToolOnlyText(text),
    cases: ["  /compact", "/init now", "what is running?", "\ufeff\u00a0/x", "a /b", ""].map((text) => ({
      input: { text },
    })),
  },
};
