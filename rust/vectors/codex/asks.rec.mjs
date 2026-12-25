// What Codex asks for through its app-server, as the question Orrery puts to a person, and the answer it
// gets back.
import {
  codexAskRequest,
  codexAskResponse,
  codexCommandLine,
  codexCommandStepRequest,
  codexEnvironmentForeign,
  codexEnvironmentProblem,
  CODEX_POLICY_ASKS,
} from "../../../packages/agents/src/codex-app-server-asks.ts";

const TARGET = { threadId: "thr", turnId: "t1", itemId: "i1" };
const COMMAND = { kind: "command", ...TARGET, startedAtMs: 1, environmentId: "local", command: "ls", cwd: "/w" };
const [command, fileChange, permissions, mcp] = CODEX_POLICY_ASKS;
const net = { host: "example.com", protocol: "https" };

const commands = {
  "with its reason, directory and parsed actions": {
    ...COMMAND,
    reason: "look around",
    commandActions: [
      { type: "read", command: "cat a", name: "a", path: "/w/a" },
      { type: "read", command: "cat", name: "", path: "" },
      { type: "listFiles", command: "ls", path: "/w" },
      { type: "listFiles", command: "ls", path: "", query: null },
      { type: "search", command: "rg x", query: "x", path: null },
      { type: "search", command: "rg", query: "y", path: "/w/src" },
      { type: "search", command: "rg", query: "", path: "/w/src" },
      { type: "search", command: "rg" },
      { type: "unknown", command: "make" },
    ],
    approvalId: "a1",
  },
  "typed by a person": { ...COMMAND, kind: "humanCommand", cwd: undefined },
  "of no kind": { ...COMMAND, kind: undefined },
  "of a null kind": {
    ...COMMAND,
    kind: null,
    commandActions: null,
    reason: "",
    approvalId: "",
    networkApprovalContext: null,
  },
  "with network access": { ...COMMAND, reason: "fetch it", approvalId: "a1", networkApprovalContext: net },
  "network access alone": { ...COMMAND, command: null, networkApprovalContext: net },
  "network access alone with an approval id": {
    ...COMMAND,
    command: "",
    approvalId: "a2",
    networkApprovalContext: { host: "h", protocol: "" },
  },
  "another kind": { ...COMMAND, kind: "other" },
  "a kind that is no string": { ...COMMAND, kind: 1 },
  "standard input": { ...COMMAND, kind: "writeStdin", command: "python", reason: "answer the prompt" },
  "standard input to no named command": { kind: "writeStdin", ...TARGET },
  "standard input Orrery cannot read": { ...COMMAND, kind: "writeStdin", command: 1 },
  "no command": { ...COMMAND, command: null },
  "a command that is no string": { ...COMMAND, command: 1 },
  "a directory that is no string": { ...COMMAND, cwd: {} },
  "a reason that is no string": { ...COMMAND, reason: [] },
  "an approval id that is no string": { ...COMMAND, approvalId: 2 },
  "an environment that is no string": { ...COMMAND, environmentId: 1 },
  "another environment": { ...COMMAND, environmentId: "devbox" },
  "a null environment": { ...COMMAND, environmentId: null },
  "no environment": { ...COMMAND, environmentId: undefined },
  "actions that are no list": { ...COMMAND, commandActions: {} },
  "a read that names no path": { ...COMMAND, commandActions: [{ type: "read", command: "cat", name: "a" }] },
  "a read without its name": { ...COMMAND, commandActions: [{ type: "read", command: "cat", path: "a" }] },
  "an action without its command": { ...COMMAND, commandActions: [{ type: "unknown" }] },
  "a list action with a bad query": { ...COMMAND, commandActions: [{ type: "listFiles", command: "ls", query: 1 }] },
  "an action of another kind": { ...COMMAND, commandActions: [{ type: "write", command: "x" }] },
  "a network context without its host": { ...COMMAND, networkApprovalContext: { host: 1 } },
  "a network context with an empty host": { ...COMMAND, networkApprovalContext: { host: "", protocol: "http" } },
  "a network context without its protocol": { ...COMMAND, networkApprovalContext: { host: "h" } },
  "params that are null": null,
  "params that are a list": [],
  "no target": { command: "ls" },
};

const change = (path, kind) => ({ path, kind, diff: "" });
const changes = {
  "every kind of change": [
    change("/w/a", { type: "update", move_path: "/w/b" }),
    change("/w/c", { type: "delete" }),
    change("/w/d", { type: "add" }),
    change("/w/e", { type: "update", move_path: null }),
    change("/w/f", { type: "update", move_path: "" }),
  ],
  "one change": [change("/w/e", { type: "update" })],
  "a move alone": [change("/w/a", { type: "update", move_path: "/w/b" })],
  none: [],
  "another kind of change": [change("/w/a", { type: "rename" })],
  "a change with a bad move": [change("/w/a", { type: "update", move_path: 1 })],
  "a change of no path": [change("", { type: "add" })],
  "a change that is no object": ["x"],
};

const profile = {
  network: { enabled: true },
  fileSystem: {
    read: ["/w/src", ""],
    write: ["/w/out", "/w/src"],
    entries: [
      { path: { type: "path", path: "/w/more" }, access: "read" },
      { path: { type: "path", path: "" }, access: "read" },
      { path: { type: "glob_pattern", pattern: "**/*.env" }, access: "deny" },
      { path: { type: "special", value: { kind: "tmpdir" } }, access: "write" },
    ],
  },
};
const grants = {
  "a whole profile": profile,
  "network alone": { network: { enabled: null }, fileSystem: null },
  "an empty profile": {},
  null: null,
  "a bad network": { network: { enabled: "yes" } },
  "a network that does not say": { network: {} },
  "a read that is no text": { fileSystem: { read: [1] } },
  "null entries": { fileSystem: { entries: null } },
  "an entry without its path": { fileSystem: { entries: [{ path: { type: "path" }, access: "read" }] } },
  "an entry of another access": { fileSystem: { entries: [{ path: { type: "path", path: "/x" }, access: "all" }] } },
  "an entry of another kind": { fileSystem: { entries: [{ path: { type: "url" }, access: "read" }] } },
};

const meta = {
  codex_approval_kind: "mcp_tool_call",
  tool_name: "create_issue",
  tool_params: { title: "x", n: [1, null] },
  tool_description: "Opens an issue",
};
const elicitation = {
  threadId: "thr",
  turnId: "t1",
  serverName: "github",
  mode: "form",
  message: "Allow?",
  requestedSchema: { type: "object", properties: {} },
  _meta: meta,
};
const call = {
  itemId: "m1",
  turnId: "t1",
  server: "github",
  tool: "create_issue",
  arguments: { n: [1, null], title: "x" },
};
const elicitations = {
  "a tool call": [elicitation, [call]],
  "no description": [{ ...elicitation, _meta: { ...meta, tool_description: "" } }, [call]],
  "no arguments": [{ ...elicitation, _meta: { ...meta, tool_params: undefined } }, [{ ...call, arguments: undefined }]],
  "null arguments": [{ ...elicitation, _meta: { ...meta, tool_params: null } }, [{ ...call, arguments: null }]],
  "other arguments": [{ ...elicitation, _meta: { ...meta, tool_params: { title: "y" } } }, [call]],
  "another turn": [elicitation, [{ ...call, turnId: "t0" }]],
  "two running calls": [elicitation, [call, { ...call, itemId: "m2" }]],
  "one of two calls": [elicitation, [{ ...call, tool: "other" }, call]],
  "asked before": [elicitation, [{ ...call, asked: true }]],
  "another server": [{ ...elicitation, serverName: "gitlab" }, [call]],
  "no server": [{ ...elicitation, serverName: undefined }, [call]],
  "no tool": [{ ...elicitation, _meta: { ...meta, tool_name: "" } }, [call]],
  "a URL": [{ ...elicitation, mode: "url", _meta: null }, []],
  "a server's own form": [{ ...elicitation, _meta: { codex_approval_kind: "other" } }, [call]],
  "an elicitation whose params are null": [null, []],
};

const named = (cases, input) => Object.entries(cases).map(([name, value]) => ({ name, input: input(value) }));

export default {
  request: {
    run: ({ method, params, changes, mcpCalls, environment }) =>
      codexAskRequest("thr", method, params, {
        ...(changes ? { changes } : {}),
        ...(mcpCalls ? { mcpCalls } : {}),
        ...(environment ? { environment } : {}),
        mcpServers: new Set(["github"]),
      }),
    cases: [
      ...named(commands, (params) => ({ method: command, params })),
      {
        name: "the gate's environment",
        input: { method: command, params: { ...COMMAND, environmentId: "gate" }, environment: "gate" },
      },
      { name: "local where the gate decides", input: { method: command, params: COMMAND, environment: "gate" } },
      ...named(changes, (changes) => ({ method: fileChange, params: { ...TARGET, reason: "refactor" }, changes })),
      { name: "a file change Orrery was not shown", input: { method: fileChange, params: TARGET } },
      {
        name: "a file change with a root",
        input: { method: fileChange, params: { ...TARGET, grantRoot: "/w" }, changes: changes["one change"] },
      },
      {
        name: "a file change with a bad root",
        input: { method: fileChange, params: { ...TARGET, grantRoot: 1 }, changes: changes["one change"] },
      },
      {
        name: "a file change without a reason",
        input: {
          method: fileChange,
          params: { ...TARGET, reason: null, grantRoot: "" },
          changes: changes["one change"],
        },
      },
      ...named(grants, (permissions_) => ({
        method: permissions,
        params: { ...TARGET, cwd: "/w", reason: "build", permissions: permissions_ },
      })),
      {
        name: "a grant without a directory",
        input: { method: permissions, params: { ...TARGET, permissions: profile } },
      },
      {
        name: "a grant in an empty directory",
        input: { method: permissions, params: { ...TARGET, cwd: "", permissions: profile } },
      },
      {
        name: "a grant with a bad reason",
        input: { method: permissions, params: { ...TARGET, cwd: "/w", reason: 1, permissions: profile } },
      },
      ...named(elicitations, ([params, mcpCalls]) => ({ method: mcp, params, mcpCalls })),
    ],
  },
  response: {
    run: ({ method, outcome }) => codexAskResponse(method, outcome),
    cases: CODEX_POLICY_ASKS.flatMap((method) =>
      ["accept", "decline", "cancel"].map((outcome) => ({ name: `${outcome} ${method}`, input: { method, outcome } })),
    ),
  },
  step: {
    run: ({ argv, cwd }) => ({ line: codexCommandLine(argv), request: codexCommandStepRequest("s", "c1", argv, cwd) }),
    cases: [
      { name: "plain words", input: { argv: ["npm", "run", "test:unit", "--", "-a=b,c", "x@1.0+y%"], cwd: "/w" } },
      {
        name: "words that need quotes",
        input: { argv: ["sh", "-c", "echo 'a' \"b\" $C", "", "é", "a\nb"], cwd: "/w" },
      },
      { name: "no words", input: { argv: [], cwd: "/w" } },
    ],
  },
  environment: {
    run: (params) => ({ problem: codexEnvironmentProblem(params) ?? null, foreign: codexEnvironmentForeign(params) }),
    cases: [
      { name: "local", input: { threadId: "t", environmentId: "local" } },
      { name: "another", input: { threadId: "t", environmentId: "devbox" } },
      { name: "empty", input: { threadId: "t", environmentId: "" } },
      { name: "null", input: { threadId: "t", environmentId: null } },
      { name: "no thread", input: { threadId: "", environmentId: "local" } },
      { name: "no object", input: "local" },
    ],
  },
};
