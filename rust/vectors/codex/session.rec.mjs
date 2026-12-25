// How a Codex app-server session tells of its items, plans and usage, from
// packages/agents/src/codex-app-server-session.ts.
import {
  codexFileDiffReports,
  codexForkRefusal,
  codexHistoryUpdates,
  codexHookRunReport,
  codexItemProblem,
  codexItemUpdate,
  codexPlanProblem,
  codexPlanUpdate,
  codexReviewTarget,
  codexStopReason,
  codexSubagentReview,
  codexSubagentUpdate,
  codexTokenUsageProblem,
  commandExecAnswerProblem,
  commandGrantable,
  commandStepAuthority,
  declineNote,
  isCodexExecutorOverride,
  personGuidance,
  stripShellPrefix,
} from "../../../packages/agents/src/codex-app-server-session.ts";

const named = (inputs) => Object.entries(inputs).map(([name, input]) => ({ name, input }));

const COMMAND = {
  type: "commandExecution",
  id: "c1",
  command: "/bin/bash -lc 'npm test'",
  cwd: "/w",
  commandActions: [],
  status: "inProgress",
};
const act = (...commandActions) => ({ ...COMMAND, commandActions });
const CHANGES = [
  { path: "/w/a", kind: { type: "add" }, diff: "new\n" },
  { path: "/w/b", kind: { type: "delete" }, diff: "old\n" },
  { path: "/w/c", kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-a\n+b\n" },
];
const FILES = { type: "fileChange", id: "f1", changes: CHANGES, status: "completed" };
const MCP = {
  type: "mcpToolCall",
  id: "m1",
  server: "files",
  tool: "read",
  arguments: { path: "/w/a" },
  status: "completed",
  result: { content: [] },
  error: null,
};
const SUB = {
  type: "subAgentActivity",
  id: "s1",
  agentThreadId: "sub",
  agentPath: "/root/worker",
  kind: "started",
  model: "gpt",
};
const TOOL = { type: "dynamicToolCall", id: "d1", namespace: "orrery", tool: "read_file", status: "completed" };
const without = (object, key) => Object.fromEntries(Object.entries(object).filter(([name]) => name !== key));

const items = {
  "an agent message": { type: "agentMessage", id: "a", text: "Hello" },
  "an empty agent message": { type: "agentMessage", id: "a", text: "" },
  "an agent message without text": { type: "agentMessage", id: "a" },
  "a user message": {
    type: "userMessage",
    id: "u",
    content: [
      { type: "text", text: "do it" },
      { type: "text", text: "" },
      { type: "image", url: "x" },
      { type: "text", text: "now" },
    ],
  },
  "a user message with a bad part": { type: "userMessage", id: "u", content: [{ type: "text" }] },
  "a user message with a part of no type": { type: "userMessage", id: "u", content: [{}] },
  "a user message with a part that is no object": { type: "userMessage", id: "u", content: ["x"] },
  "a user message without content": { type: "userMessage", id: "u" },
  reasoning: { type: "reasoning", id: "r", summary: ["First", "", "Then"], content: ["raw"] },
  "reasoning without a summary": { type: "reasoning", id: "r" },
  "reasoning with a bad summary": { type: "reasoning", id: "r", summary: ["a", 1] },
  "a hook prompt": { type: "hookPrompt", id: "h", fragments: [] },
  "a plan": { type: "plan", id: "p", text: "x" },
  compaction: { type: "contextCompaction", id: "x" },
  "a command running": COMMAND,
  "a command that ended": { ...COMMAND, status: "completed", exitCode: 0, aggregatedOutput: "ok\n" },
  "a command that failed quietly": { ...COMMAND, status: "failed", exitCode: 1, aggregatedOutput: "" },
  "a command declined": { ...COMMAND, status: "declined", exitCode: null, aggregatedOutput: null },
  "a command with no status": without(COMMAND, "status"),
  "a command that read a file": act({ type: "read", command: "cat a", name: "a", path: "/w/a" }),
  "a command that searched for text in a path": act({ type: "search", command: "rg x src", query: "x", path: "src" }),
  "a command that searched for text": act({ type: "search", command: "rg x", query: "x", path: null }),
  "a command that searched a path": act({ type: "search", command: "rg", query: "", path: "src" }),
  "a command that searched": act({ type: "search", command: "rg" }),
  "a command that listed a path": act({ type: "listFiles", command: "ls src", path: "src" }),
  "a command that listed files": act({ type: "listFiles", command: "ls", path: null }),
  "a command of two actions": act(
    { type: "read", command: "cat a", name: "a", path: "/w/a" },
    { type: "listFiles", command: "ls" },
  ),
  "a command of an unknown action": act({ type: "unknown", command: "make" }),
  "a command without its text": without(COMMAND, "command"),
  "a command without its directory": { ...COMMAND, cwd: 1 },
  "a command without actions": { ...COMMAND, commandActions: null },
  "a command with a bad status": { ...COMMAND, status: 1 },
  "a command with a null status": { ...COMMAND, status: null },
  "a command with bad output": { ...COMMAND, aggregatedOutput: 1 },
  "a command with a bad exit code": { ...COMMAND, exitCode: "0" },
  "a command action without a type": act({}),
  "a command action that is no object": act("read"),
  "a read without its path": act({ type: "read" }),
  "a list with a bad path": act({ type: "listFiles", path: 1 }),
  "a search with a bad query": act({ type: "search", query: 1 }),
  "a file change": FILES,
  "a file change of nothing": { ...FILES, changes: [], status: "failed" },
  "a file change running": { ...FILES, status: "inProgress" },
  "a file change without a status": without(FILES, "status"),
  "a file change without changes": { ...FILES, changes: null },
  "a file change without a kind": { ...FILES, changes: [{ path: "a", diff: "" }] },
  "a file change with a bare kind": { ...FILES, changes: [{ path: "a", diff: "", kind: "add" }] },
  "an MCP call": MCP,
  "an MCP call that failed": { ...MCP, status: "failed", result: null, error: { message: "no" } },
  "an MCP call with neither": { type: "mcpToolCall", id: "m1", server: "files", tool: "read", status: "inProgress" },
  "an MCP call with null arguments": { ...MCP, arguments: null, error: "" },
  "an MCP call without its server": without(MCP, "server"),
  "a subagent started": SUB,
  "a subagent started with no model": without(SUB, "model"),
  "a subagent that completed": { ...SUB, kind: "completed" },
  "a subagent interrupted": { ...SUB, kind: "interrupted" },
  "a subagent messaged": { ...SUB, kind: "interacted" },
  "a subagent of no thread": { ...SUB, agentThreadId: "" },
  "a subagent of no path": without(SUB, "agentPath"),
  "Orrery's read": TOOL,
  "another tool of that name": { ...TOOL, namespace: null },
  "Orrery's plan tool": { ...TOOL, tool: "update_plan", status: "failed" },
  "a tool with a bad namespace": { ...TOOL, namespace: 1 },
  "a web search": { type: "webSearch", id: "w", query: "x" },
  "an image view": { type: "imageView", id: "i", path: "/w/a.png" },
  "something newer": { type: "teleport", id: "t", status: "declined" },
  "something newer, running": { type: "teleport", id: "t", status: "inProgress" },
  "something newer with a bad status": { type: "teleport", id: "t", status: {} },
  "a review that began": { type: "enteredReviewMode", id: "v", review: "changes" },
  "a review that ended without its text": { type: "exitedReviewMode", id: "v" },
  "no id": { type: "webSearch" },
  "an empty id": { type: "webSearch", id: "" },
  "no type": { id: "x" },
  null: null,
  "a list": [],
  text: "x",
};

const usage = {
  totalTokens: 6,
  inputTokens: 1,
  cachedInputTokens: 2,
  cacheWriteInputTokens: 0,
  outputTokens: 3,
  reasoningOutputTokens: 0,
};
const run = { eventName: "preToolUse", status: "completed", statusMessage: "ok", sourcePath: "/h", durationMs: 12.5 };
const review = {
  sessionId: "s",
  options: [],
  toolCall: {
    toolCallId: "c",
    title: "npm test",
    kind: "execute",
    content: [{ type: "content", content: { type: "text", text: "why" } }],
    _meta: { a: 1 },
  },
};

export default {
  item: {
    run: (item) => {
      const problem = codexItemProblem(item);
      if (problem) return { problem };
      const started = codexItemUpdate(item, "started") ?? null;
      const completed = codexItemUpdate(item, "completed") ?? null;
      const sub = { threadId: "sub", path: "/root/worker" };
      return {
        started,
        completed,
        history: codexHistoryUpdates(item),
        subagent: [started, completed].map((update) => update && codexSubagentUpdate(update, sub)),
        diffs: codexFileDiffReports(item, "t1"),
      };
    },
    cases: named(items),
  },
  subagent: {
    run: ({ request, update }) => {
      const sub = { threadId: "sub", path: "/root/worker" };
      return request ? codexSubagentReview(request, sub) : codexSubagentUpdate(update, sub);
    },
    cases: named({
      "an ask": { request: review },
      "an ask with no title": { request: { ...review, toolCall: { toolCallId: "c" } } },
      "an update with its own _meta": {
        update: { sessionUpdate: "tool_call_update", toolCallId: "c", _meta: { b: 2, orrery: 1 }, title: "" },
      },
      "a message": { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "hi" } } },
    }),
  },
  shell: {
    run: stripShellPrefix,
    cases: [
      "npm test",
      "/bin/bash -lc 'npm test'",
      "bash -lc 'a' 'b'",
      "bash -lc npm",
      'zsh -lc "echo \\"hi\\" \\$HOME \\`x\\` \\\\ \\n"',
      'sh -c "a\\\nb"',
      'sh -c "a" "b"',
      'sh -c "a',
      "sh  script.sh",
      "sh -x run",
      "sh -l -c 'x'",
      "/usr/bin/env bash -c x",
      "/usr/local/bin/bash -c 'é😀'",
      "/bash 'x\ny'",
      "bash",
      "bashful x",
      "",
    ].map((input, i) => ({ name: `${i}`, input })),
  },
  plan: {
    run: (plan) => codexPlanProblem(plan) ?? codexPlanUpdate(plan),
    cases: named({
      steps: [
        { step: "a", status: "completed" },
        { step: "b", status: "inProgress" },
        { step: "", status: "pending" },
      ],
      "no steps": [],
      "no list": null,
      "an unknown status": [{ step: "a", status: "in_progress" }],
      "no status": [{ step: "a" }],
      "no text": [{ status: "pending" }],
      "no object": [1],
    }),
  },
  usage: {
    run: (value) => codexTokenUsageProblem(value) ?? null,
    cases: named({
      "both counts": { total: usage, last: usage },
      "a context window": { total: usage, last: usage, modelContextWindow: 400000 },
      "a null context window": { total: usage, last: usage, modelContextWindow: null },
      "a bad context window": { total: usage, last: usage, modelContextWindow: "x" },
      "no last": { total: usage },
      "a count missing": { total: usage, last: without(usage, "cacheWriteInputTokens") },
      "a count that is no number": { total: { ...usage, totalTokens: null }, last: usage },
      nothing: null,
    }),
  },
  hook: {
    run: (params) => codexHookRunReport(params) ?? null,
    cases: named({
      "a hook that ran": { turnId: "t1", run },
      "a deciding hook that failed": { turnId: null, run: { ...run, status: "failed", statusMessage: null } },
      "a deciding hook that stopped": { run: { eventName: "permissionRequest", status: "stopped", durationMs: -1 } },
      "a deciding hook that blocked": { run: { eventName: "preToolUse", status: "blocked", durationMs: 0 } },
      "another hook that failed": { run: { eventName: "postToolUse", status: "failed", durationMs: null } },
      "a hook still running": { run: { ...run, status: "running" } },
      "a hook of no event": { run: { status: "completed" } },
      "no run": { turnId: "t1" },
    }),
  },
  diffs: {
    run: ({ item, turnId }) => codexFileDiffReports(item, turnId),
    cases: named({
      "without a turn": { item: { id: "f1", changes: CHANGES } },
      "changes that cannot be read": {
        item: {
          id: "f1",
          changes: [
            1,
            {},
            { path: "a" },
            { path: "a", diff: "", kind: "add" },
            { path: "a", diff: "", kind: { type: "rename" } },
            CHANGES[0],
          ],
        },
        turnId: "t1",
      },
      "no changes": { item: { id: "f1" }, turnId: "t1" },
    }),
  },
  stop: {
    run: ({ turn, limits }) => codexStopReason("codex", turn, limits),
    cases: named({
      completed: { turn: { status: "completed" } },
      interrupted: { turn: { status: "interrupted" } },
      failed: { turn: { status: "failed", error: { message: "model error" } } },
      "failed without a reason": { turn: { status: "failed", error: null } },
      "failed with an empty reason": { turn: { status: "failed", error: { message: "" } } },
      "failed on the usage limit": {
        turn: { status: "failed", error: { message: "x", codexErrorInfo: "usageLimitExceeded" } },
        limits: [
          {
            limitId: "codex",
            limitName: null,
            primary: { usedPercent: 100, windowDurationMins: 300, resetsAt: 1900000000 },
            secondary: null,
            planType: "plus",
          },
        ],
      },
      "still running": { turn: { status: "inProgress" } },
      "running on a limit": { turn: { status: "inProgress", error: { codexErrorInfo: "usageLimitExceeded" } } },
      "no status": { turn: {} },
      "no turn": { turn: null },
      "a list": { turn: [] },
      "a status that is no text": { turn: { status: { a: 1 } } },
    }),
  },
  review: {
    run: (target) => codexReviewTarget("codex", target),
    cases: named({
      changes: { type: "uncommittedChanges" },
      "a branch": { type: "baseBranch", branch: " main" },
      "a blank branch": { type: "baseBranch", branch: " \u00a0" },
      "a branch that is an option": { type: "baseBranch", branch: "--upload-pack=x" },
      "a commit": { type: "commit", sha: "abcDEF12" },
      "a commit with its title": { type: "commit", sha: "abcd", title: "Fix" },
      "a short commit": { type: "commit", sha: "abc" },
      "a commit that is no hash": { type: "commit", sha: "HEAD~1" },
      "a commit with a line end": { type: "commit", sha: "abcd\n" },
    }),
  },
  command: {
    run: ({ decision, rule }) => ({
      authority: commandStepAuthority({ decision, rule }),
      grantable: commandGrantable(decision),
    }),
    cases: named({
      "a person's allow": { decision: "ask:allow_once" },
      "a config rule": { decision: "allow", rule: { basis: "rule", layer: "config" } },
      "a sidecar rule": { decision: "allow", rule: { basis: "rule", layer: "sidecar" } },
      "a default rule": { decision: "allow", rule: { basis: "rule", layer: "default" } },
      "a rule of no layer": { decision: "allow", rule: { basis: "rule" } },
      "a judged rule": { decision: "allow", rule: { basis: "rule", layer: "config", judge: { verdict: "allow" } } },
      "the fallthrough": { decision: "allow", rule: { basis: "default" } },
      "no rule": { decision: "allow" },
      "a deny": { decision: "deny", rule: { basis: "rule", layer: "config" } },
      "nobody to ask": { decision: "ask:no-answerer" },
      "a cancelled ask": { decision: "ask:cancelled" },
      "a person's always": { decision: "ask:allow_always" },
    }),
  },
  answer: {
    run: (answer) => commandExecAnswerProblem(answer) ?? null,
    cases: named({
      "a result": { exitCode: 0, stdout: "", stderr: "" },
      "a negative exit code": { exitCode: -1, stdout: "", stderr: "" },
      "half an exit code": { exitCode: 0.5, stdout: "", stderr: "" },
      "a null exit code": { exitCode: null, stdout: "", stderr: "" },
      "no output": { exitCode: 0, stdout: "" },
      null: null,
    }),
  },
  words: {
    run: ({ title, note }) => [personGuidance(note), declineNote(title, note)],
    cases: named({
      "a titled ask": { title: "npm test", note: "Use pnpm" },
      "an untitled ask": { title: "", note: "Use pnpm" },
    }),
  },
  override: {
    run: isCodexExecutorOverride,
    cases: [
      "CODEX_EXEC_SERVER_URL",
      "codex_exec_server_noise_x",
      "CODEX_EXEC_SERVER",
      "XCODEX_EXEC_SERVER_URL",
      "CODEX_HOME",
    ].map((input) => ({ name: input, input })),
  },
  fork: {
    run: ({ cwd, resumeThreadId, ...fork }) => {
      const e = codexForkRefusal("codex", { cwd, resumeThreadId, fork });
      return e ? [e.code, e.message, e.details] : null;
    },
    cases: named({
      "another workspace": {
        cwd: "/nowhere/b",
        sessionId: "s",
        at: "t1",
        sourceCwd: "/nowhere/a",
        sourceRoots: ["/nowhere/c"],
      },
      "a blank resume": {
        cwd: "/nowhere/b",
        resumeThreadId: " ",
        sessionId: "s",
        at: "t1",
        sourceCwd: "/nowhere/a",
        sourceRoots: ["/nowhere/c"],
      },
      "a resume": {
        cwd: "/nowhere/b",
        resumeThreadId: "t",
        sessionId: "s",
        at: "t1",
        sourceCwd: "/nowhere/a",
        sourceRoots: ["/nowhere/c"],
      },
      "no source": {
        cwd: "/nowhere/b",
        sessionId: " ",
        at: "t1",
        sourceCwd: "/nowhere/a",
        sourceRoots: ["/nowhere/c"],
      },
      "no turn": { cwd: "/nowhere/b", sessionId: "s", at: "", sourceCwd: "/nowhere/a", sourceRoots: ["/nowhere/c"] },
      "no roots": { cwd: "/nowhere/b", sessionId: "s", at: "t1", sourceCwd: "/nowhere/a", sourceRoots: [] },
      "inside the source": {
        cwd: "/nowhere/a/x",
        sessionId: "s",
        at: "t1",
        sourceCwd: "/nowhere/a",
        sourceRoots: ["/nowhere/a"],
      },
      "around a root": { cwd: "/nowhere", sessionId: "s", at: "t1", sourceCwd: "/else", sourceRoots: ["/nowhere/c"] },
    }),
  },
};
