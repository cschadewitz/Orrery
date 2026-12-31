// The switch Orrery sets for an agent's own memory, from packages/agents/src/agent-profiles/own-memory.ts.
import { AgentSpecSchema } from "../../../packages/core/src/index.js";
import {
  claudeOwnMemorySettings,
  codexOwnMemoryConfig,
  OWN_MEMORY_ACCEPTANCE_PAIRS,
  ownMemoryLaunch,
  ownMemoryRecord,
} from "../../../packages/agents/src/agent-profiles/own-memory.js";

const CLAUDE = { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" };
const CODEX = { name: "@agentclientprotocol/codex-acp", version: "2.18.0" };
const SDK = { name: "@anthropic-ai/claude-agent-sdk", version: "0.3.357" };
const infos = [
  undefined,
  CLAUDE,
  { ...CLAUDE, version: "0.110.0" },
  { name: "@zed-industries/claude-code-acp", version: "0.109.1" },
  CODEX,
  { ...CODEX, version: "2.10.0" },
  { name: "@zed-industries/codex-acp", version: "2.18.0" },
  SDK,
  { name: "gemini-cli", version: "0.40.0" },
];
const agent = (env) => AgentSpecSchema.parse({ id: "a", command: "agent", env });
const says = (from) => ({ CODEX_CONFIG: JSON.stringify({ from }) });
const modes = ["off", "on"];

export default {
  claude: {
    run: ({ mode }) => claudeOwnMemorySettings(mode),
    cases: modes.map((mode) => ({ input: { mode } })),
  },
  codex: {
    run: ({ base, mode }) => codexOwnMemoryConfig(base, mode),
    cases: [
      undefined,
      "",
      "{",
      "[]",
      "null",
      '"text"',
      "3",
      '{"features":[]}',
      '{"features":null,"b":1}',
      '{"model":"m","features":{"other":true,"memories":true,"last":1},"2":1,"1":"\\u00e9"}',
    ].flatMap((base) => modes.map((mode) => ({ input: { base, mode } }))),
  },
  record: {
    run: ({ mode, info, set }) => ownMemoryRecord(mode, info, set),
    cases: infos.flatMap((info) =>
      modes.flatMap((mode) => [true, false].map((set) => ({ input: { mode, info, set } }))),
    ),
  },
  pairs: { run: () => OWN_MEMORY_ACCEPTANCE_PAIRS, cases: [{ input: {} }] },
  launch: {
    run: ({ agent, mode, local, env, daemonEnv }) => {
      const launch = ownMemoryLaunch({ agent, mode, local, env, daemonEnv });
      return { env: launch.env, record: launch.record() };
    },
    cases: [
      { agent: agent(says("agent")), env: says("session"), daemonEnv: says("daemon") },
      { agent: agent(says("agent")), daemonEnv: says("daemon") },
      { agent: agent({}), env: { OTHER: "1" }, daemonEnv: says("daemon") },
      { agent: agent({}), daemonEnv: {} },
      { agent: agent({}) },
      { agent: agent({ CODEX_CONFIG: { secret: "codex-config" } }), daemonEnv: says("daemon") },
      { agent: agent({ CODEX_CONFIG: { secret: "codex-config" } }), env: says("session") },
      { agent: agent({ CODEX_CONFIG: "[]" }), daemonEnv: says("daemon") },
    ].flatMap((given) => [true, false].map((local) => ({ input: { ...given, mode: "off", local } }))),
  },
};
