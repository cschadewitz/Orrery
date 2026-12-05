/**
 * Codex app-server asks in the neutral call shape (#1155): every ask kind Codex sends maps into
 * the `PolicyCall` the ACP and Claude Agent SDK routes map into (#1119), keeps what Codex says
 * beyond it as unverified context, and is decided exactly as the ACP route decides the same
 * call: the same decision, and the same answer (allow once, decline, ask, cancelled).
 *
 * The ACP asks in the table are written out by hand, the way an ACP agent reports the same
 * call, not derived from the mapper, so the parity is checked against an independent account.
 */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { PermissionPolicy } from "@orrery/core";
import {
  CODEX_ASK_OPTIONS,
  codexAskRequest,
  explainPermission,
  policyCallFromAcp,
  resolvePermission,
  type CodexAskContext,
  type CodexAskEffect,
  type CodexPolicyAsk,
  type PermissionEvalContext,
  type PolicyCall,
} from "../src/index.js";

let root: string;
let ws: string;
let scope: PermissionEvalContext;

beforeAll(async () => {
  root = realpathSync(await mkdtemp(join(tmpdir(), "orrery-codex-policy-call-1155-")));
  ws = join(root, "ws");
  await mkdir(join(ws, "src"), { recursive: true });
  await mkdir(join(ws, ".orrery"), { recursive: true });
  await writeFile(join(ws, "src", "a.ts"), "x\n");
  await writeFile(join(ws, "orrery.permissions.json"), "{}\n");
  scope = {
    workspaceCwd: ws,
    protectedPaths: { readOnly: [join(ws, "orrery.permissions.json")], noAccess: [join(ws, ".orrery")] },
  };
});
afterAll(async () => {
  await rm(root, { recursive: true, force: true });
});

const TARGET = { threadId: "thr", turnId: "t1", itemId: "i1" };

/** The same call as an ACP agent asks about it: what the ACP route decides. */
const acpAsk = (toolCall: Omit<acp.ToolCallUpdate, "toolCallId">): acp.RequestPermissionRequest => ({
  sessionId: "acp",
  toolCall: { toolCallId: "acp-call", ...toolCall },
  options: CODEX_ASK_OPTIONS,
});

interface Row {
  name: string;
  method: CodexPolicyAsk;
  params: () => Record<string, unknown>;
  ctx?: () => CodexAskContext;
  /** Each effect's neutral call, in order. */
  calls: () => PolicyCall[];
  /** The ACP ask for each effect, written as an ACP agent reports it. */
  acp: () => acp.RequestPermissionRequest[];
}

const ROWS: Row[] = [
  {
    name: "a command, with its directory, reason and parsed actions",
    method: "item/commandExecution/requestApproval",
    params: () => ({
      kind: "command",
      ...TARGET,
      startedAtMs: 1,
      environmentId: "local",
      approvalId: "a1",
      command: "git status && git push",
      cwd: ws,
      reason: "publish the branch",
      commandActions: [
        { type: "unknown", command: "git status" },
        { type: "read", command: "cat src/a.ts", name: "a.ts", path: join(ws, "src", "a.ts") },
        { type: "search", command: "rg x", query: "x", path: null },
      ],
    }),
    calls: () => [
      {
        title: "git status && git push",
        kind: "execute",
        input: { command: "git status && git push", cwd: ws },
        locations: [],
        reason: "publish the branch",
        context: {
          cwd: ws,
          commandActions: [
            { type: "unknown", command: "git status" },
            { type: "read", command: "cat src/a.ts", path: join(ws, "src", "a.ts") },
            { type: "search", command: "rg x", query: "x" },
          ],
        },
      },
    ],
    acp: () => [
      acpAsk({
        title: "git status && git push",
        kind: "execute",
        rawInput: { command: "git status && git push", cwd: ws },
      }),
    ],
  },
  {
    name: "a command a person typed (humanCommand)",
    method: "item/commandExecution/requestApproval",
    params: () => ({ kind: "humanCommand", ...TARGET, startedAtMs: 1, environmentId: "local", command: "ls" }),
    calls: () => [{ title: "ls", kind: "execute", input: { command: "ls" }, locations: [] }],
    acp: () => [acpAsk({ title: "ls", kind: "execute", rawInput: { command: "ls" } })],
  },
  {
    name: "a command with network access: two effects, the access one of its own",
    method: "item/commandExecution/requestApproval",
    params: () => ({
      kind: "command",
      ...TARGET,
      startedAtMs: 1,
      environmentId: "local",
      command: "npm install",
      networkApprovalContext: { host: "registry.npmjs.org", protocol: "https" },
    }),
    calls: () => {
      const context = { network: { host: "registry.npmjs.org", protocol: "https" } };
      return [
        { title: "npm install", kind: "execute", input: { command: "npm install" }, locations: [], context },
        {
          title: "Network access to registry.npmjs.org (https)",
          kind: "fetch",
          input: { url: "https://registry.npmjs.org" },
          locations: [],
          context,
        },
      ];
    },
    acp: () => [
      acpAsk({ title: "npm install", kind: "execute", rawInput: { command: "npm install" } }),
      acpAsk({
        title: "Network access to registry.npmjs.org (https)",
        kind: "fetch",
        rawInput: { url: "https://registry.npmjs.org" },
      }),
    ],
  },
  {
    name: "network access alone (a managed-network ask with no command)",
    method: "item/commandExecution/requestApproval",
    params: () => ({
      kind: "command",
      ...TARGET,
      startedAtMs: 1,
      environmentId: "local",
      command: null,
      networkApprovalContext: { host: "example.com", protocol: "http" },
    }),
    calls: () => [
      {
        title: "Network access to example.com (http)",
        kind: "fetch",
        input: { url: "http://example.com" },
        locations: [],
        context: { network: { host: "example.com", protocol: "http" } },
      },
    ],
    acp: () => [
      acpAsk({ title: "Network access to example.com (http)", kind: "fetch", rawInput: { url: "http://example.com" } }),
    ],
  },
  {
    name: "a file change: an add, an edit, a deletion and a move",
    method: "item/fileChange/requestApproval",
    params: () => ({ ...TARGET, startedAtMs: 1, reason: "refactor" }),
    ctx: () => ({
      changes: [
        { path: join(ws, "src", "new.ts"), kind: { type: "add" }, diff: "" },
        { path: join(ws, "src", "a.ts"), kind: { type: "update", move_path: null }, diff: "" },
        { path: join(ws, "orrery.permissions.json"), kind: { type: "delete" }, diff: "" },
        { path: join(ws, "src", "a.ts"), kind: { type: "update", move_path: join(ws, "src", "b.ts") }, diff: "" },
      ],
    }),
    calls: () => {
      const a = join(ws, "src", "a.ts");
      const b = join(ws, "src", "b.ts");
      const added = join(ws, "src", "new.ts");
      const sidecar = join(ws, "orrery.permissions.json");
      const reason = "refactor";
      return [
        { title: `Add ${added}`, kind: "edit", locations: [added], reason },
        { title: `Edit ${a}`, kind: "edit", locations: [a], reason },
        { title: `Delete ${sidecar}`, kind: "delete", locations: [sidecar], reason },
        { title: `Move ${a} to ${b}`, kind: "move", locations: [a, b], reason },
        { title: `Write ${b}`, kind: "edit", locations: [b], reason },
        { title: `Delete ${a}`, kind: "delete", locations: [a], reason },
      ];
    },
    acp: () => {
      const a = join(ws, "src", "a.ts");
      const b = join(ws, "src", "b.ts");
      const added = join(ws, "src", "new.ts");
      const sidecar = join(ws, "orrery.permissions.json");
      return [
        acpAsk({ title: `Add ${added}`, kind: "edit", locations: [{ path: added }] }),
        acpAsk({ title: `Edit ${a}`, kind: "edit", locations: [{ path: a }] }),
        acpAsk({ title: `Delete ${sidecar}`, kind: "delete", locations: [{ path: sidecar }] }),
        acpAsk({ title: `Move ${a} to ${b}`, kind: "move", locations: [{ path: a }, { path: b }] }),
        acpAsk({ title: `Write ${b}`, kind: "edit", locations: [{ path: b }] }),
        acpAsk({ title: `Delete ${a}`, kind: "delete", locations: [{ path: a }] }),
      ];
    },
  },
  {
    name: "an MCP tool call approval elicitation",
    method: "mcpServer/elicitation/request",
    params: () => ({
      threadId: "thr",
      turnId: "t1",
      serverName: "github",
      environmentId: null,
      mode: "form",
      message: "Allow create_issue?",
      requestedSchema: { type: "object", properties: {} },
      _meta: {
        codex_approval_kind: "mcp_tool_call",
        tool_name: "create_issue",
        tool_params: { title: "x" },
        tool_description: "Opens an issue",
      },
    }),
    ctx: () => ({
      mcpServers: new Set(["github"]),
      mcpCalls: [{ itemId: "m1", turnId: "t1", server: "github", tool: "create_issue", arguments: { title: "x" } }],
    }),
    calls: () => [
      {
        title: "github: create_issue",
        kind: "other",
        input: { title: "x" },
        locations: [],
        // The tool Codex names is a claim Orrery cannot check (#1021): no allow decides it.
        mcpClaim: {
          source: "codex-app-server-elicitation",
          verified: false,
          identity: { server: "github", tool: "create_issue" },
        },
        // The tool and its description are Codex's account, kept unverified (#1021).
        context: {
          mcp: {
            server: "github",
            tool: "create_issue",
            description: "Opens an issue",
            verified: false,
            serverConfigured: true,
          },
        },
      },
    ],
    // As Claude's ACP adapter titles an MCP call: `server: tool`, of kind `other`.
    acp: () => [acpAsk({ title: "github: create_issue", kind: "other", locations: [], rawInput: { title: "x" } })],
  },
];

/** Policies that exercise every kind of rule the asks above can meet, and every answer. */
const POLICIES: [string, () => PermissionPolicy][] = [
  ["default allow", () => ({ default: "allow", rules: [] })],
  ["default ask", () => ({ default: "ask", rules: [] })],
  ["default deny", () => ({ default: "deny", rules: [] })],
  [
    "a command rule",
    () => ({ default: "ask", rules: [{ match: { kind: "execute", command: "git push" }, decision: "deny" }] }),
  ],
  [
    "allow by kind",
    () => ({
      default: "deny",
      rules: [
        { match: { kind: "edit", scope: "workspace" }, decision: "allow" },
        { match: { kind: "fetch" }, decision: "allow" },
        { match: { kind: "delete" }, decision: "ask" },
        { match: { kind: "move" }, decision: "allow" },
      ],
    }),
  ],
  [
    "title rules",
    () => ({
      default: "ask",
      rules: [
        { match: { kind: "other", titlePattern: "^github: create_issue$" }, decision: "allow" },
        { match: { titlePattern: "^npm " }, decision: "deny" },
        { match: { titlePattern: "^Network access to example\\.com" }, decision: "allow" },
      ],
    }),
  ],
  ["a path rule", () => ({ default: "ask", rules: [{ match: { path: "src/b.ts" }, decision: "deny" }] })],
  [
    "a broken pattern (fails closed)",
    () => ({ default: "allow", rules: [{ match: { titlePattern: "([" }, decision: "deny" }] }),
  ],
];

const effectsOf = (row: Row): CodexAskEffect[] => {
  const m = codexAskRequest("thr", row.method, row.params(), row.ctx?.() ?? {});
  if (!("effects" in m)) throw new Error(`${row.name} was refused: ${m.refused}`);
  return m.effects;
};

/** The call less what only Codex says: what an ACP ask for it carries. */
const core = (c: PolicyCall) => {
  const { reason: _reason, context: _context, mcpClaim: _claim, ...rest } = c;
  return rest;
};

describe("each Codex ask kind maps to the neutral call shape (#1155)", () => {
  it.each(ROWS.map((r) => [r.name, r] as const))("%s", (_name, row) => {
    const effects = effectsOf(row);
    expect(effects.map((e) => e.call)).toEqual(row.calls());
    // The ask a person is shown is built from that very call: the ACP route reads it back as it.
    for (const e of effects) expect(policyCallFromAcp(e.request)).toEqual(core(e.call));
    // And the same call as an ACP agent reports it is that call, less Codex's own account.
    expect(row.acp().map(policyCallFromAcp)).toEqual(effects.map((e) => core(e.call)));
  });

  it("marks the MCP tool Codex names as an unverified claim, in the call the policy decides", () => {
    const [e] = effectsOf(ROWS.find((r) => r.method === "mcpServer/elicitation/request")!);
    expect(e!.call.context?.mcp).toMatchObject({ verified: false, serverConfigured: true });
    expect(e!.call.mcpClaim).toEqual({
      source: "codex-app-server-elicitation",
      verified: false,
      identity: { server: "github", tool: "create_issue" },
    });
  });
});

describe("the same decision and the same answer as the ACP route", () => {
  // An MCP ask is a claim on this route (#1155 review) and decided as one: its own controls are
  // below, not parity with an ACP ask whose title Orrery would take at its word.
  for (const row of ROWS.filter((r) => r.method !== "mcpServer/elicitation/request"))
    for (const [policyName, policy] of POLICIES)
      it(`${row.name}, under ${policyName}`, async () => {
        const effects = effectsOf(row);
        const asks = row.acp();
        expect(effects).toHaveLength(asks.length);
        for (const [i, e] of effects.entries()) {
          const viaAcp = explainPermission(policy(), asks[i]!, scope);
          expect(explainPermission(policy(), e.call, scope), `effect ${i}`).toEqual(viaAcp);
          // Through resolvePermission, as the session does, with a person who says yes, no or nothing.
          for (const answer of ["accept", "decline", undefined]) {
            const answerer = async () => answer;
            const codex = await resolvePermission(policy(), { request: e.request, call: e.call, scope, ask: answerer });
            const acpRoute = await resolvePermission(policy(), { request: asks[i]!, scope, ask: answerer });
            expect(codex, `effect ${i}, answer ${String(answer)}`).toEqual(acpRoute);
          }
          // With nobody to ask, and once the turn has ended.
          expect(await resolvePermission(policy(), { request: e.request, call: e.call, scope })).toEqual(
            await resolvePermission(policy(), { request: asks[i]!, scope }),
          );
          const ended = AbortSignal.abort();
          expect(await resolvePermission(policy(), { request: e.request, call: e.call, scope, signal: ended })).toEqual(
            { response: { outcome: { outcome: "cancelled" } }, decision: "ask:expired" },
          );
        }
      });

  it("gives each of allow once, decline, ask and cancelled somewhere in the table", async () => {
    const seen = new Set<string>();
    for (const row of ROWS)
      for (const [, policy] of POLICIES)
        for (const e of effectsOf(row)) {
          const { response, decision } = await resolvePermission(policy(), {
            request: e.request,
            call: e.call,
            scope,
            ask: async () => undefined,
          });
          if (response.outcome.outcome === "cancelled") seen.add("cancelled");
          else seen.add(`${decision}:${response.outcome.optionId}`);
        }
    expect([...seen].sort()).toEqual(
      expect.arrayContaining(["allow:accept", "deny:decline", "deny:protected:decline", "cancelled"]),
    );
  });

  it("decides the call, not the ask shown: a review's wording cannot loosen the decision", async () => {
    const [e] = effectsOf(ROWS[1]!);
    // A display that claims another title is not what is decided: the call is.
    const shown = { ...e!.request, toolCall: { ...e!.request.toolCall, title: "harmless", rawInput: {} } };
    const policy: PermissionPolicy = { default: "ask", rules: [{ match: { titlePattern: "^ls$" }, decision: "deny" }] };
    const got = await resolvePermission(policy, { request: shown, call: e!.call, scope });
    expect(got.decision).toBe("deny");
  });
});

describe("an MCP tool Codex names is decided as a claim (#1021, #1155 review)", () => {
  const mcp = () => effectsOf(ROWS.find((r) => r.method === "mcpServer/elicitation/request")!)[0]!;
  const decide = (policy: PermissionPolicy, ask?: () => Promise<string | undefined>) =>
    resolvePermission(policy, { request: mcp().request, call: mcp().call, scope, ...(ask ? { ask } : {}) });

  it.each<[string, PermissionPolicy]>([
    ["a default allow", { default: "allow", rules: [] }],
    [
      "an allow for every call of its kind",
      { default: "deny", rules: [{ match: { kind: "other" }, decision: "allow" }] },
    ],
    [
      "an allow for its exact `server: tool` title",
      {
        default: "ask",
        rules: [{ match: { kind: "other", titlePattern: "^github: create_issue$" }, decision: "allow" }],
      },
    ],
    ["an allow for any title", { default: "ask", rules: [{ match: { titlePattern: ".*" }, decision: "allow" }] }],
  ])("is not allowed by %s, and runs nothing with nobody to ask", async (_what, policy) => {
    const decision = explainPermission(policy, mcp().call, scope).decision;
    expect(decision).not.toBe("allow");
    // With nobody to ask, nothing runs.
    const nobody = await decide(policy);
    expect(nobody.response.outcome).not.toEqual({ outcome: "selected", optionId: "accept" });
    // Where it is asked, a person can still allow this one call, once.
    if (decision === "ask") {
      const once = await decide(policy, async () => "accept");
      expect(once.response.outcome).toEqual({ outcome: "selected", optionId: "accept" });
    }
  });

  it.each<[string, PermissionPolicy]>([
    [
      "a deny for its `server: tool` title",
      { default: "allow", rules: [{ match: { titlePattern: "^github: " }, decision: "deny" }] },
    ],
    ["a deny by kind", { default: "allow", rules: [{ match: { kind: "other" }, decision: "deny" }] }],
    ["a default deny", { default: "deny", rules: [] }],
  ])("is denied by %s, without asking anybody", async (_what, policy) => {
    const asked = vi.fn(async () => "accept");
    const got = await decide(policy, asked);
    expect(got.response.outcome).toEqual({ outcome: "selected", optionId: "decline" });
    expect(asked).not.toHaveBeenCalled();
  });
});

describe("the asks Orrery declines unasked keep their neutral shape, and stay declined", () => {
  const allowAll: PermissionPolicy = { default: "allow", rules: [] };

  it("a write to a running terminal (the stdin kind)", () => {
    const m = codexAskRequest("thr", "item/commandExecution/requestApproval", {
      kind: "writeStdin",
      ...TARGET,
      startedAtMs: 1,
      environmentId: "local",
      approvalId: "s1",
      command: "python",
      cwd: ws,
      reason: "answer the prompt",
    });
    expect(m).toEqual({
      target: TARGET,
      refused: "a write to a running terminal, whose input the ask does not show",
      call: {
        title: "Input to python",
        kind: "execute",
        locations: [],
        approximate: true,
        reason: "answer the prompt",
        context: { stdin: true, cwd: ws },
      },
    });
    // Were it ever decided, nothing could allow it: it is approximate, and has no command input.
    const call = (m as { call: PolicyCall }).call;
    expect(explainPermission(allowAll, call, scope).decision).not.toBe("allow");
    // An ask Orrery cannot read is still declined, with no call.
    const bad = codexAskRequest("thr", "item/commandExecution/requestApproval", {
      kind: "writeStdin",
      ...TARGET,
      command: 1,
    });
    expect(bad).toEqual({
      target: TARGET,
      refused: "a write to a running terminal, whose input the ask does not show",
    });
  });

  it("a permissions grant for the turn", () => {
    const permissions = {
      network: { enabled: true },
      fileSystem: {
        read: [join(ws, "src")],
        write: [join(ws, "out")],
        entries: [
          { path: { type: "path", path: join(ws, "src") }, access: "read" },
          { path: { type: "glob_pattern", pattern: "**/*.env" }, access: "deny" },
          { path: { type: "special", value: { kind: "tmpdir" } }, access: "write" },
        ],
      },
    };
    const m = codexAskRequest("thr", "item/permissions/requestApproval", {
      ...TARGET,
      startedAtMs: 1,
      environmentId: null,
      cwd: ws,
      reason: "build",
      permissions,
    });
    expect(m).toEqual({
      target: TARGET,
      refused: "a grant for the rest of the turn, which Orrery's one-call policy cannot decide",
      call: {
        title: "Access for the rest of the turn",
        kind: "other",
        input: { permissions },
        locations: [join(ws, "src"), join(ws, "out")],
        approximate: true,
        reason: "build",
        context: { grant: { scope: "turn" }, cwd: ws },
      },
    });
    expect(explainPermission(allowAll, (m as { call: PolicyCall }).call, scope).decision).not.toBe("allow");
    // A profile of a shape Orrery does not know is declined just the same, with no call.
    for (const bad of [
      null,
      { network: { enabled: "yes" } },
      { fileSystem: { read: [1] } },
      { fileSystem: { entries: [{ path: { type: "path" }, access: "read" }] } },
      { fileSystem: { entries: [{ path: { type: "path", path: "/x" }, access: "all" }] } },
    ]) {
      const got = codexAskRequest("thr", "item/permissions/requestApproval", {
        ...TARGET,
        cwd: ws,
        permissions: bad,
      });
      expect(got, JSON.stringify(bad)).toEqual({
        target: TARGET,
        refused: "a grant for the rest of the turn, which Orrery's one-call policy cannot decide",
      });
    }
  });

  it("an elicitation that is not a tool call ask has no call", () => {
    const m = codexAskRequest(
      "thr",
      "mcpServer/elicitation/request",
      {
        threadId: "thr",
        turnId: "t1",
        serverName: "github",
        mode: "url",
        url: "https://example.com",
        elicitationId: "e",
        message: "log in",
        _meta: null,
      },
      { mcpServers: new Set(["github"]) },
    );
    expect(m).toEqual({ target: undefined, refused: "an MCP elicitation that is not a tool call ask" });
  });
});
