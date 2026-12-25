// What a judge is prepared under: the disclosure query, the sender and the budget key, from
// packages/agents/src/review-judge/{plain-rule-connection,plain-rule-agent,https-sender,judge-budget}.ts.
import { AgentSpecSchema } from "../../../packages/core/src/index.js";
import { createHttpsJudgeSender } from "../../../packages/agents/src/review-judge/https-sender.js";
import { judgeBudgetKey } from "../../../packages/agents/src/review-judge/judge-budget.js";
import { plainRuleAgentOf } from "../../../packages/agents/src/review-judge/plain-rule-agent.js";
import { plainRuleDisclosureQuery } from "../../../packages/agents/src/review-judge/plain-rule-connection.js";
import { PLAIN_RULE_ACTION_CLASSES } from "../../../packages/agents/src/review-judge/plain-rule.js";

const DESTINATION = "https://api.anthropic.com/v1/messages";
const hosted = (more = {}) => ({
  provider: { kind: "anthropic" },
  destination: DESTINATION,
  credential: "judge-key",
  ...more,
});

const claude = { id: "claude", driver: "claude-agent-sdk", command: "" };
const codex = { id: "codex", driver: "codex-app-server", command: "codex" };
const other = {
  id: "other",
  command: "agent",
  args: ["--acp"],
  env: { ZONE: "é", REGION: "a", "\uffff": "1", "😀": "2" },
};
const specs = (agents) => agents.map((agent) => AgentSpecSchema.parse(agent));
const AGENTS = specs([claude, codex, other]);
const onClaude = { kind: "claude-agent-sdk", agent: "claude", model: "claude-haiku-5-5" };
const onCodex = { kind: "codex-app-server", agent: "codex", model: "gpt-6-luna" };
const onAcp = { kind: "acp", agent: "other", billing: "unverified" };
const on = (provider, more = {}) => ({ provider, ...more });

const configs = [
  undefined,
  null,
  "judge",
  {},
  hosted(),
  hosted({ provider: { kind: "openai-compatible", model: "small" } }),
  hosted({ provider: { kind: "other" } }),
  hosted({ provider: undefined }),
  hosted({ destination: "http://127.0.0.1/v1" }),
  hosted({ destination: "" }),
  hosted({ destination: "https://user:pw@x.example/v1" }),
  hosted({ destination: "https://JUDGE.example/v1" }),
  hosted({ credential: "a b" }),
  hosted({ credential: "" }),
  hosted({ credential: "x".repeat(129) }),
  hosted({ extra: 1 }),
  ...[
    {},
    null,
    [],
    { cache: 1 },
    { maxCallsPerDay: 0 },
    { maxCallsPerDay: 100_000 },
    { maxCallsPerDay: 100_001 },
    { timeoutMs: 600_000 },
    { timeoutMs: 60_000 },
    { timeoutMs: null },
    { timeoutMs: 1.5 },
    { timeoutMs: "5" },
  ].flatMap((limits) => [hosted({ limits }), on(onClaude, { limits })]),
  on(onClaude),
  on(onCodex),
  on(onAcp),
  on({ ...onAcp, model: "small[1m]", effort: "low" }),
  on({ ...onClaude, agent: "nobody" }),
  on({ ...onClaude, agent: "codex" }),
  on({ ...onClaude, agent: "" }),
  on({ kind: "claude-agent-sdk", agent: "claude" }),
  on({ kind: "acp", agent: "other" }),
  on({ ...onClaude, billing: "unverified" }),
  on({ ...onAcp, billing: "plan" }),
  on({ ...onClaude, tools: true }),
  on({ ...onClaude, model: "a b" }),
  on({ ...onClaude, effort: 1 }),
  on({ ...onClaude, effort: "x".repeat(129) }),
  on(onClaude, { destination: DESTINATION }),
  on(onClaude, { credential: "judge-key" }),
];

export default {
  disclosure: {
    run: ({ config, actionClass, agents }) => {
      const agent = plainRuleAgentOf(config, agents);
      return {
        query: plainRuleDisclosureQuery(config, actionClass, agents) ?? null,
        agent: agent ? agent.agent : null,
      };
    },
    cases: [
      ...configs.map((config) => ({ config, actionClass: "read", agents: AGENTS })),
      ...[hosted(), on(onClaude), on(onAcp)].flatMap((config) =>
        PLAIN_RULE_ACTION_CLASSES.map((actionClass) => ({ config, actionClass, agents: AGENTS })),
      ),
      ...[
        { ...other, command: "another" },
        { ...other, args: [] },
        { ...other, env: {} },
        { ...other, name: "Other" },
        { ...other, hostId: "box" },
        { ...other, env: { KEY: { secret: "k" } } },
      ].map((agent) => ({ config: on(onAcp), actionClass: "read", agents: specs([agent]) })),
    ].map((input) => ({ input })),
  },
  sender: {
    run: ({ destination, auth, headers }) => {
      const made = createHttpsJudgeSender({
        destination,
        headers,
        auth: auth === "bearer" ? { scheme: "bearer" } : { header: "x-api-key" },
      });
      return made.status === "ready" ? { version: made.sender.version } : { reason: made.reason };
    },
    cases: [
      ...[
        DESTINATION,
        "https://judge.example",
        "https://judge.example/",
        "https://judge.example:8443/v1",
        "https://127.0.0.1/v1",
        "https://[::1]/v1",
        "https://judge.example/~a/b_c-d.e//f/",
        "http://judge.example/v1",
        "https://u:p@judge.example/v1",
        "https://u@judge.example/v1",
        "https://:@judge.example/v1",
        "https://judge.example/v1?x=1",
        "https://judge.example/v1?",
        "https://judge.example/v1#x",
        "https://judge.example/v1#",
        "https://judge.example/v1/../admin",
        "https://judge.example/v1/%2e%2e/admin",
        "https://judge.example/v1/./a",
        "https://JUDGE.example/v1",
        "https://judge.example:443/v1",
        "judge.example",
        "",
        "https://",
        "https://é.example/v1",
        "https://judge.example/é",
        " https://judge.example/v1",
        "https://judge.example\\v1",
        "https:judge.example/v1",
        `https://judge.example/${"a".repeat(255)}`,
        `https://judge.example/${"a".repeat(256)}`,
        "https://127.1/v1",
      ].map((destination) => ({ destination, auth: "bearer", headers: {} })),
      ...[
        { "provider-version": "2026-01-01" },
        { b: "2", a: "1", "a-b": "3", a0: "," },
        { authorization: "Bearer x" },
        { "content-length": "1" },
        { "x-api-key": "k" },
        { "provider-version": "1\r\nx: y" },
        { "Provider-Version": "1" },
        { a: "" },
        { a: "x".repeat(257) },
        { a: "é" },
        { "-a": "1" },
      ].flatMap((headers) => ["bearer", "x-api-key"].map((auth) => ({ destination: DESTINATION, auth, headers }))),
    ].map((input) => ({ input })),
  },
  "budget-key": {
    run: ([destination, ref]) => judgeBudgetKey(destination, ref),
    cases: [
      [DESTINATION, "secret:judge-key"],
      ["agent:acp:é", "agent-sign-in"],
      ["", ""],
    ].map((input) => ({ input })),
  },
};
