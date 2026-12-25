// The hook agents run before each tool call (#704, #705): how it reads a frame and its context, and
// what it answers. A case of `answers` has `@` where the test's own directory goes.
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  claudePreToolHookSettings,
  claudeToolCall,
  claudeToolPolicyCall,
  codexPatchFiles,
  codexProbeReceipt,
  parseClaudeHookContext,
  parseClaudePreToolFrame,
  runClaudePreToolHook,
} from "../../../packages/agents/src/claude-pre-tool-hook.js";

const TOOLS = [
  "Bash",
  "PowerShell",
  "Read",
  "Write",
  "Edit",
  "MultiEdit",
  "NotebookEdit",
  "Glob",
  "Grep",
  "WebFetch",
  "SandboxNetworkAccess",
  "WebSearch",
  "apply_patch",
  "view_image",
  "Agent",
  "Task",
  "TodoWrite",
  "TaskCreate",
  "TaskUpdate",
  "TaskList",
  "TaskGet",
  "mcp__github__create_issue",
  "mcp__a__b__c",
  "mcp____x",
  "mcp__x__",
  "mcp__x",
  "mcp__a___b",
  "mcp__a\n__b",
  "mcp__orrery-memory__memory_search",
  "mcp__orrery-peers__peers_list",
  "SomethingNew",
  "constructor",
];
const TEXTS = [
  "",
  "a.ts",
  "src/a.ts",
  "/w/a.ts",
  "../x",
  "lnk/../x",
  "/etc/passwd",
  "~/x",
  "*.ts",
  "git status",
  "npm test && curl x",
  " padded ",
  "two\nlines",
  "back`tick",
  "https://a.example/b?c=d",
  "a.example",
  "ünï😀",
  "*** Begin Patch\n*** Update File: a.ts\n@@\n-a\n+b\n*** End Patch",
];
const FIELDS = [
  "command",
  "description",
  "file_path",
  "notebook_path",
  "path",
  "pattern",
  "url",
  "host",
  "query",
  "prompt",
  "glob",
  "output_mode",
];
const pick = (random, list) => list[Math.floor(random() * list.length)];

function* toolCalls({ random }) {
  for (const toolName of TOOLS) {
    yield { name: `${toolName}, no input`, input: { toolName, toolInput: {}, cwd: "/w" } };
    for (let i = 0; i < 14; i++) {
      const toolInput = {};
      for (const field of FIELDS) if (random() < 0.45) toolInput[field] = pick(random, TEXTS);
      if (random() < 0.15) toolInput[pick(random, FIELDS)] = pick(random, [null, 7, true, [], {}]);
      if (random() < 0.3) toolInput.offset = pick(random, [0, 1, 12, -1, 1.5, "3"]);
      if (random() < 0.3) toolInput.limit = pick(random, [0, 1, 40, "9"]);
      for (const flag of ["-i", "-n"]) if (random() < 0.2) toolInput[flag] = true;
      for (const n of ["-A", "-B", "-C", "head_limit"]) if (random() < 0.2) toolInput[n] = pick(random, [0, 3, "2"]);
      yield { input: { toolName, toolInput, cwd: pick(random, ["/w", "/", "/w/", "/a b"]) } };
    }
  }
}

const PATCH_LINES = [
  "*** Begin Patch",
  "*** End Patch",
  "*** Add File: a.ts",
  "*** Update File: b.ts",
  "*** Delete File: c d.ts",
  "*** Move to: e.ts",
  "*** Move to:",
  "*** Add File: ",
  "*** add file: x",
  " *** Update File:  spaced ",
  "\u00a0*** Delete File: nbsp\u00a0",
  "\ufeff*** Delete File: bom",
  "\u0085*** Add File: nel\u0085",
  "\u200b*** Add File: zero",
  "\u2028*** Add File: ls\u3000",
  "\u001c*** Add File: fs",
  "*** Update File: cr\r",
  "+*** Add File: added",
  "@@",
  "-a",
  "+b",
  " *** Environment ID:",
];

const KEY = "0123456789abcdef".repeat(4);
const base = {
  version: 1,
  agentId: "claude",
  permissions: { rules: [] },
  permissionFiles: ["/c/orrery.permissions.json"],
  workspaceCwd: "/w",
};
const full = {
  ...base,
  permissions: { default: "allow", rules: [{ match: { kind: "edit", pathWithin: "." }, decision: "ask" }] },
  additionalDirectories: ["/x", "y"],
  protectedPaths: { readOnly: ["/c/a"], noAccess: ["/c/b"], agentAreas: ["/c/d"] },
  probeKey: KEY,
  telemetry: { file: "/c/t.jsonl", dev: "1", ino: "0".repeat(40), more: 1 },
  memoryTools: ["memory_search"],
  peerTools: [],
};
const VALUES = [
  null,
  "",
  "x",
  "/w",
  1,
  0,
  true,
  [],
  ["a"],
  ["/a"],
  [1],
  {},
  { rules: [] },
  "f".repeat(64),
  "F".repeat(64),
];

const FRAME = {
  session_id: "s",
  cwd: "/w",
  hook_event_name: "PreToolUse",
  tool_name: "Bash",
  tool_input: { command: "ls" },
  tool_use_id: "toolu_1",
};

const at = (value, root) => JSON.parse(JSON.stringify(value).replaceAll("@", root));

/** A directory laid out as the test lays out its own. */
function world() {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "orrery-vectors-hook-")));
  for (const dir of ["config", "config/auth", "config/.orrery", "work", "work/sub", "extra"])
    mkdirSync(join(root, dir));
  symlinkSync(join(root, "config/.orrery"), join(root, "work/lnk"));
  symlinkSync(root, join(root, "work/up"));
  return root;
}

const RULES = [
  { match: { kind: "execute" }, decision: "ask" },
  { match: { kind: "execute", titlePattern: "^git " }, decision: "deny" },
  { match: { kind: "edit", pathWithin: "." }, decision: "allow" },
  { match: { kind: "edit", pathWithin: "sub" }, decision: "deny" },
  { match: { kind: "read" }, decision: "allow" },
  { match: { kind: "search" }, decision: "deny" },
  { match: { kind: "fetch", titlePattern: "example" }, decision: "allow" },
  { match: { kind: "other", titlePattern: "^github: " }, decision: "allow" },
  { match: { kind: "other", titlePattern: "^orrery-memory: " }, decision: "deny" },
  { match: { kind: "other", titlePattern: "^orrery-peers: " }, decision: "ask" },
  { match: { titlePattern: "a\\.ts" }, decision: "ask" },
  { match: { kind: "delete" }, decision: "allow" },
];
const PATHS = [
  "a.ts",
  "@/work/a.ts",
  "sub/a.ts",
  "@/work/sub/a.ts",
  "@/elsewhere",
  "../config/orrery.permissions.json",
  "@/config/orrery.permissions.json",
  "@/config/orrery.config.yaml",
  "@/config/auth/token",
  "@/config/auth",
  "@/config",
  "lnk/../orrery.permissions.json",
  "@/work/lnk/x",
  "up/config/auth/x",
  "up/extra/a.ts",
  "@/extra/a.ts",
  "missing/../a.ts",
];
const CALLS = [
  ...PATHS.flatMap((path) => [
    ["Read", { file_path: path }],
    ["Write", { file_path: path, content: "" }],
    ["Glob", { path, pattern: "*" }],
    ["apply_patch", { command: `*** Begin Patch\n*** Delete File: ${path}\n*** End Patch` }],
    ["apply_patch", { command: `*** Update File: a.ts\n*** Move to: ${path}` }],
  ]),
  ["Bash", { command: "ls" }],
  ["Bash", { command: "git push" }],
  ["WebFetch", { url: "https://example.com" }],
  ["TodoWrite", { todos: [] }],
  ["mcp__github__create_issue", {}],
  ["mcp__orrery-memory__memory_search", {}],
  ["mcp__orrery-memory__memory_forget", {}],
  ["mcp__orrery-peers__peers_list", {}],
  ["apply_patch", { command: "*** Environment ID: x" }],
];
const SIDECARS = [
  undefined,
  "{ not json",
  JSON.stringify({ version: 1, agents: { claude: { rules: [{ match: { kind: "read" }, decision: "deny" }] } } }),
  JSON.stringify({ version: 1, agents: { claude: { rules: [{ match: { kind: "other" }, decision: "allow" }] } } }),
  JSON.stringify({ version: 1, agents: { other: { rules: [{ match: { kind: "read" }, decision: "deny" }] } } }),
];

export default {
  call: { run: claudeToolCall, cases: toolCalls },
  policy: { run: claudeToolPolicyCall, cases: toolCalls },
  patch: {
    run: codexPatchFiles,
    *cases({ random }) {
      for (const line of PATCH_LINES) yield { input: line };
      for (let i = 0; i < 60; i++) {
        const lines = Array.from({ length: Math.floor(random() * 8) }, () => pick(random, PATCH_LINES.slice(0, -1)));
        yield { input: lines.join("\n") };
      }
    },
  },
  context: {
    run: parseClaudeHookContext,
    *cases() {
      yield { name: "the least", input: base };
      yield { name: "everything", input: full };
      for (const value of [...VALUES, { version: 2 }, { version: "1" }]) yield { input: value };
      for (const [holder, key] of [
        ...Object.keys(full).map((key) => ["", key]),
        ...["readOnly", "noAccess", "agentAreas"].map((key) => ["protectedPaths", key]),
        ...["file", "dev", "ino"].map((key) => ["telemetry", key]),
      ]) {
        const without = structuredClone(full);
        delete (holder ? without[holder] : without)[key];
        yield { name: `no ${holder} ${key}`, input: without };
        for (const value of VALUES) {
          const input = structuredClone(full);
          (holder ? input[holder] : input)[key] = value;
          yield { input };
        }
      }
      for (const tools of [{ memoryTools: ["peers_list"] }, { peerTools: ["peers_list"] }, { peerTools: ["x"] }])
        yield { input: { ...base, ...tools } };
    },
  },
  frame: {
    run: parseClaudePreToolFrame,
    *cases() {
      yield { name: "whole", input: JSON.stringify(FRAME) };
      for (const text of ["", "{", "[]", "null", "1", '"x"', "{}", "\ufeff{}", `${JSON.stringify(FRAME)}x`])
        yield { input: text };
      for (const key of Object.keys(FRAME)) {
        yield { name: `no ${key}`, input: JSON.stringify({ ...FRAME, [key]: undefined }) };
        for (const value of VALUES) yield { input: JSON.stringify({ ...FRAME, [key]: value }) };
      }
    },
  },
  settings: {
    run: claudePreToolHookSettings,
    cases: [
      { input: { command: "/opt/orrery", args: ["entry", "/c/x.json"] } },
      {
        input: { command: "/opt/orrery", args: ["entry", "/c/x.json"], attestArgs: ["entry", "--attest", "/c/x.json"] },
      },
      { input: { command: "/opt/orrery", args: [] } },
      { input: { command: "orrery", args: ["x"] } },
      { input: { command: "/opt/orrery", args: ["x", ""] } },
    ],
  },
  receipt: {
    run: ({ key, nonce }) => codexProbeReceipt(key, nonce),
    cases: [
      { input: { key: KEY, nonce: "ab".repeat(16) } },
      { input: { key: "00".repeat(32), nonce: "0".repeat(32) } },
    ],
  },
  answers: {
    async run({ context, frame, sidecar, codex }) {
      const root = world();
      try {
        const file = join(root, "config/context.json");
        writeFileSync(file, JSON.stringify(at(context, root)));
        if (sidecar !== undefined) writeFileSync(join(root, "config/orrery.permissions.json"), sidecar);
        const { telemetry, ...out } = await runClaudePreToolHook(
          [...(codex ? ["--codex"] : []), file],
          JSON.stringify(at(frame, root)),
        );
        // When and for how long are the run's own.
        const { at: _at, latencyMs: _latency, ...line } = telemetry?.line ?? {};
        return JSON.parse(JSON.stringify({ ...out, line }).replaceAll(root, "@"));
      } finally {
        rmSync(root, { recursive: true });
      }
    },
    *cases({ random }) {
      for (const [toolName, tool_input] of CALLS)
        for (let i = 0; i < 6; i++) {
          const rules = RULES.filter(() => random() < 0.25);
          const mode = pick(random, [undefined, "allow", "ask", "deny"]);
          const probe = random() < 0.2;
          yield {
            input: {
              context: {
                version: 1,
                agentId: "claude",
                permissions: { ...(mode === undefined ? {} : { default: mode }), rules },
                permissionFiles: ["@/config/orrery.permissions.json"],
                workspaceCwd: "@/work",
                ...(random() < 0.5 ? { additionalDirectories: ["@/extra"] } : {}),
                ...(random() < 0.8
                  ? {
                      protectedPaths: {
                        readOnly: [
                          "@/config/orrery.config.yaml",
                          "@/config/orrery.permissions.json",
                          "@/config/.orrery",
                        ],
                        noAccess: ["@/config/auth"],
                      },
                    }
                  : {}),
                ...(random() < 0.5 ? { probeKey: KEY } : {}),
                ...(random() < 0.8
                  ? { telemetry: { file: pick(random, ["@/config/t", "@/work/t"]), dev: "1", ino: "2" } }
                  : {}),
                ...(random() < 0.6 ? { memoryTools: ["memory_search"], peerTools: ["peers_list"] } : {}),
              },
              frame: {
                ...FRAME,
                cwd: pick(random, ["@/work", "@/work", "@/work/sub", "@/extra", "@", "@/work/up/extra", "@/gone"]),
                tool_name: toolName,
                tool_input,
                tool_use_id: probe ? `orrery-hook-probe:${"0a".repeat(16)}` : "toolu_1",
              },
              sidecar: pick(random, SIDECARS),
              codex: random() < 0.5,
            },
          };
        }
    },
  },
};
