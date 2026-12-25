// What packages/agents/src/claude-sdk/live-controls.ts makes of Claude Code's own reports.
import {
  LiveTaskSet,
  liveCommands,
  liveContextUsage,
  liveMcpServers,
} from "../../../packages/agents/src/claude-sdk/live-controls.js";

const changed = (...tasks) => ({ type: "system", subtype: "background_tasks_changed", tasks });
const task = (task_id, o = {}) => ({ task_id, task_type: "shell", description: `runs ${task_id}`, ...o });

export default {
  commands: {
    run: liveCommands,
    cases: [
      { name: "not a list", input: { name: "x" } },
      {
        name: "rows",
        input: [
          null,
          7,
          { name: "/bad" },
          { name: "compact", description: "Compacts\nthe session", argumentHint: "" },
          { name: "compact", description: "again" },
          { name: "ns:skill/x", argumentHint: "<file> ".repeat(20) },
          { name: "a".repeat(81) },
        ],
      },
      { name: "too many", input: Array.from({ length: 210 }, (_, i) => ({ name: `c${i}` })) },
    ],
  },
  context: {
    run: liveContextUsage,
    cases: [
      null,
      {},
      { totalTokens: 5 },
      { totalTokens: 5.9, maxTokens: 0 },
      { totalTokens: 50, maxTokens: 200 },
      { totalTokens: 300, maxTokens: 200, categories: "no" },
      { totalTokens: 1, maxTokens: 3 },
      { totalTokens: 50, maxTokens: 200, percentage: 140 },
      { totalTokens: 50, maxTokens: 200, percentage: -3 },
      {
        totalTokens: 50,
        maxTokens: 200,
        percentage: 25.5,
        categories: [
          null,
          { id: "messages", name: "Messages", tokens: 40.2, kind: "used" },
          { id: "secret_id", name: "Other\u0000", tokens: 1, kind: "deferred" },
          { name: "Free", tokens: 150, kind: "free" },
          { name: "Bad kind", tokens: 1, kind: "odd" },
          { name: "", tokens: 1, kind: "used" },
          { name: "Below", tokens: -1, kind: "buffer" },
        ],
      },
      {
        totalTokens: 1,
        maxTokens: 2,
        percentage: 50,
        categories: Array.from({ length: 40 }, (_, i) => ({ name: `c${i}`, tokens: i, kind: "buffer" })),
      },
    ].map((input) => ({ input })),
  },
  servers: {
    run: ({ rows, given }) => liveMcpServers(rows, given),
    cases: [
      { name: "no answer", input: { rows: null, given: ["a"] } },
      {
        name: "answers",
        input: {
          rows: [
            { name: "a", status: "connected", tools: [1, 2] },
            { name: "b", status: "failed", tools: [1], error: "SECRET" },
            { name: "c", status: "odd" },
            { name: "d", status: "connected" },
            { name: "foreign", status: "connected" },
            { name: "e", status: "disabled" },
            { name: "e", status: "needs-auth" },
            null,
            { name: 3 },
          ],
          given: ["e", "d", "c", "b", "a", "f"],
        },
      },
    ],
  },
  tasks: {
    run: (messages) => {
      const set = new LiveTaskSet();
      return messages.map((m) => (set.handle(m), set.list()));
    },
    cases: [
      {
        name: "come and go",
        input: [
          changed(task("a"), task("b", { ambient: true }), task("-c"), task("d", { task_type: "", description: null })),
          { type: "assistant" },
          { type: "system", subtype: "task_notification", task_id: "a" },
          { type: "system", subtype: "task_notification", task_id: "gone" },
          changed(task("e"), task("e", { description: "again" })),
          changed(),
        ],
      },
      {
        name: "too many",
        input: [changed(...Array.from({ length: 70 }, (_, i) => task(`t${i}`)), task("t1", { task_type: "x" }))],
      },
    ],
  },
};
