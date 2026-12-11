/**
 * #1939: the owner's `tool.pre` and `permission.request` hooks where Orrery decides a tool call
 * (`resolvePermission`), with synthetic gates. Hooks only tighten: for every policy decision and
 * every hook answer (including the ones a hook may not give, failures and hangs) the result is never
 * weaker than the policy's; a policy deny runs no hook; a hook never answers an ask, never allows,
 * and allow stays a one-time option. With no hooks, nothing changes.
 */
import type * as acp from "@agentclientprotocol/sdk";
import { describe, expect, it, vi } from "vitest";
import type { PermissionDecision, PermissionPolicy } from "@orrery/core";
import {
  gateToolPre,
  resolvePermission,
  TOOL_CALL_CLASSES,
  toolHookCoverage,
  uncoveredToolCallClasses,
  type PermissionRequestAnswer,
  type ToolHooks,
  type ToolPreAnswer,
} from "../src/index.js";

const policyOf = (decision: PermissionDecision): PermissionPolicy => ({ default: decision, rules: [] });

const request = (id = "tc_1"): acp.RequestPermissionRequest => ({
  sessionId: "s",
  toolCall: { toolCallId: id, title: "psql prod", kind: "execute", rawInput: { command: "psql prod" } },
  options: [
    { optionId: "always", name: "Always", kind: "allow_always" },
    { optionId: "once", name: "Allow once", kind: "allow_once" },
    { optionId: "no", name: "Reject", kind: "reject_once" },
  ],
});

const entry = (decision: "ask" | "deny") => ({ hookRef: "daemon/guard", hookId: "guard", decision });

/** A gate whose `tool.pre` does `answer`, counting its calls. */
function hooks(
  answer: () => unknown,
  options: { deadlineMs?: number; permissionRequest?: () => unknown } = {},
): ToolHooks & { calls: { pre: number; request: number } } {
  const calls = { pre: 0, request: 0 };
  return {
    calls,
    deadlineMs: options.deadlineMs ?? 1_000,
    toolPre: async () => {
      calls.pre++;
      return answer() as ToolPreAnswer;
    },
    ...(options.permissionRequest
      ? {
          permissionRequest: async () => {
            calls.request++;
            return options.permissionRequest!() as PermissionRequestAnswer;
          },
        }
      : {}),
  };
}

const RANK = { allow: 0, ask: 1, deny: 2 } as const;
/** The decision a `resolvePermission` label stands for. */
const decided = (label: string): PermissionDecision =>
  label === "allow" ? "allow" : label.startsWith("deny") || label === "ask:reject_once" ? "deny" : "ask";

describe("tool.pre never loosens (#1939)", () => {
  const answers: [string, () => unknown][] = [
    ["continue", () => ({ decision: "continue" })],
    ["ask", () => ({ decision: "ask", hooks: [entry("ask")] })],
    ["deny", () => ({ decision: "deny", hooks: [entry("deny")] })],
    ["allow (not a value)", () => ({ decision: "allow" })],
    ["garbage", () => "yes"],
    ["nothing", () => undefined],
    ["a weaker entry", () => ({ decision: "deny", hooks: [{ hookRef: "x", hookId: "x", decision: "allow" }] })],
    [
      "a throw",
      () => {
        throw new Error("boom");
      },
    ],
  ];
  for (const policy of ["allow", "ask", "deny"] as const)
    for (const [what, answer] of answers)
      it(`policy ${policy}, hook ${what}: never weaker than the policy`, async () => {
        const gate = hooks(answer);
        const explained = { decision: policy, basis: "default" as const };
        const gated = await gateToolPre(gate, explained, { call: request(), toolCallId: "tc_1" });
        expect(RANK[gated.explained.decision]).toBeGreaterThanOrEqual(RANK[policy]);
        // A policy deny runs no hook at all.
        expect(gate.calls.pre).toBe(policy === "deny" ? 0 : 1);
        const result = await resolvePermission(policyOf(policy), {
          request: request(),
          toolHooks: hooks(answer),
          ask: async () => "once",
        });
        expect(RANK[decided(result.decision)]).toBeGreaterThanOrEqual(RANK[policy]);
      });

  it("an invalid or failed answer counts as deny", async () => {
    for (const answer of [() => ({ decision: "allow" }), () => "yes", () => Promise.reject(new Error("x"))]) {
      const gated = await gateToolPre(hooks(answer), { decision: "allow", basis: "default" }, { call: request() });
      expect(gated).toMatchObject({ explained: { decision: "deny" }, failed: true });
    }
  });

  it("a hook that hangs denies at the deadline", async () => {
    vi.useFakeTimers();
    try {
      const gated = gateToolPre(
        hooks(() => new Promise(() => undefined), { deadlineMs: 4_000 }),
        { decision: "allow", basis: "default" },
        { call: request() },
      );
      await vi.advanceTimersByTimeAsync(4_000);
      await expect(gated).resolves.toMatchObject({ explained: { decision: "deny" }, failed: true });
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("resolvePermission with tool.pre hooks (#1939)", () => {
  it("a policy deny runs no hook (sentinel)", async () => {
    const sentinel = hooks(() => {
      throw new Error("a user hook ran after a policy deny");
    });
    const result = await resolvePermission(policyOf("deny"), { request: request(), toolHooks: sentinel });
    expect(sentinel.calls.pre).toBe(0);
    expect(result.decision).toBe("deny");
    expect(result.rule?.hooks).toBeUndefined();
  });

  it("a hook deny on an allowed call: refused, the hook named, nobody asked", async () => {
    const ask = vi.fn(async () => "once");
    const result = await resolvePermission(policyOf("allow"), {
      request: request(),
      toolHooks: hooks(() => ({ decision: "deny", hooks: [entry("deny")] })),
      ask,
    });
    expect(result.decision).toBe("deny:hook");
    expect(result.response).toEqual({ outcome: { outcome: "selected", optionId: "no" } });
    expect(result.rule).toEqual({ basis: "default", hooks: [entry("deny")] });
    expect(ask).not.toHaveBeenCalled();
  });

  it("a failed hook denies, said apart from a hook's own deny", async () => {
    const result = await resolvePermission(policyOf("allow"), {
      request: request(),
      toolHooks: hooks(() => Promise.reject(new Error("boom"))),
    });
    expect(result.decision).toBe("deny:hook-failed");
  });

  it("a hook ask on an allowed call reaches a person as an ordinary ask, and allow stays one-time", async () => {
    const ask = vi.fn(async () => "once");
    const result = await resolvePermission(policyOf("allow"), {
      request: request(),
      toolHooks: hooks(() => ({ decision: "ask", hooks: [entry("ask")] })),
      ask,
    });
    expect(ask).toHaveBeenCalledTimes(1);
    expect(result.decision).toBe("ask:allow_once");
    expect(result.rule?.hooks).toEqual([entry("ask")]);
  });

  it("a hook never picks a remembered option, even when nobody is asked", async () => {
    const result = await resolvePermission(policyOf("allow"), {
      request: request(),
      toolHooks: hooks(() => ({ decision: "continue" })),
    });
    expect(result.response).toEqual({ outcome: { outcome: "selected", optionId: "once" } });
  });

  it("an answer the route already had stands, and the hooks are not asked again", async () => {
    const gate = hooks(() => ({ decision: "continue" }));
    const ask = vi.fn(async () => undefined);
    const result = await resolvePermission(policyOf("allow"), {
      request: request(),
      toolHooks: gate,
      toolPre: {
        explained: { decision: "ask", basis: "default" },
        hooks: [entry("ask")],
        before: "allow",
      },
      ask,
    });
    expect(gate.calls.pre).toBe(0);
    expect(ask).toHaveBeenCalledTimes(1);
    expect(result.rule?.hooks).toEqual([entry("ask")]);
  });

  it("with no hooks, and with hooks that only continue, the answer is the same as before", async () => {
    for (const policy of ["allow", "ask", "deny"] as const) {
      const ask = async () => "once";
      const without = await resolvePermission(policyOf(policy), { request: request(), ask });
      const none = await resolvePermission(policyOf(policy), { request: request(), ask, toolHooks: undefined });
      const continuing = await resolvePermission(policyOf(policy), {
        request: request(),
        ask,
        toolHooks: hooks(() => ({ decision: "continue" }), { permissionRequest: () => ({ decision: "continue" }) }),
      });
      expect(none).toEqual(without);
      expect(continuing).toEqual(without);
    }
  });
});

describe("permission.request (#1939)", () => {
  it("a deny refuses the ask before it reaches a person", async () => {
    const ask = vi.fn(async () => "once");
    const result = await resolvePermission(policyOf("ask"), {
      request: request(),
      toolHooks: hooks(() => ({ decision: "continue" }), {
        permissionRequest: () => ({ decision: "deny", hooks: [entry("deny")] }),
      }),
      ask,
    });
    expect(ask).not.toHaveBeenCalled();
    expect(result.decision).toBe("deny:hook");
    expect(result.rule?.hooks).toEqual([entry("deny")]);
  });

  it("a failure, an invalid answer or a hook trying to allow leaves the ask to the person", async () => {
    for (const answer of [
      () => Promise.reject(new Error("boom")),
      () => ({ decision: "allow" }),
      () => ({ decision: "allow_once" }),
      () => "garbage",
    ]) {
      const ask = vi.fn(async () => "no");
      const result = await resolvePermission(policyOf("ask"), {
        request: request(),
        toolHooks: hooks(() => ({ decision: "continue" }), { permissionRequest: answer }),
        ask,
      });
      expect(ask).toHaveBeenCalledTimes(1);
      expect(result.decision).toBe("ask:reject_once");
    }
  });

  it("is not asked with nobody to ask", async () => {
    const gate = hooks(() => ({ decision: "continue" }), { permissionRequest: () => ({ decision: "deny" }) });
    const result = await resolvePermission(policyOf("ask"), { request: request(), toolHooks: gate });
    expect(gate.calls.request).toBe(0);
    expect(result.decision).toBe("ask:no-answerer");
  });
});

describe("coverage (#1939)", () => {
  const routed = (config: Parameters<typeof toolHookCoverage>[0]) =>
    TOOL_CALL_CLASSES.filter((c) => toolHookCoverage(config)[c] === "routed");

  it("names every class of call, each routed, not routed or absent on every route", () => {
    expect(TOOL_CALL_CLASSES).toEqual([
      "agent-builtin",
      "agent-mcp",
      "orrery-mcp-relay",
      "orrery-file-gate",
      "orrery-tools",
      "state-only",
      "user-question",
      "provider-hosted",
    ]);
    for (const driver of [undefined, "acp", "claude-agent-sdk", "codex-app-server", "unknown"])
      for (const memoryTools of [false, true])
        expect(Object.keys(toolHookCoverage({ driver, memoryTools })).sort()).toEqual([...TOOL_CALL_CLASSES].sort());
  });

  it("the Claude Agent SDK route: the agent's calls and relayed MCP calls are routed, Orrery's own, state-only and questions are not", () => {
    const coverage = toolHookCoverage({ driver: "claude-agent-sdk" });
    expect(routed({ driver: "claude-agent-sdk" })).toEqual(["agent-builtin", "orrery-mcp-relay"]);
    expect(coverage["agent-mcp"]).toBe("absent");
    expect(coverage["orrery-file-gate"]).toBe("absent");
    expect(coverage["provider-hosted"]).toBe("absent");
    expect(uncoveredToolCallClasses(coverage)).toEqual(["orrery-tools", "state-only", "user-question"]);
  });

  it("the ACP route: only Orrery's file gate and MCP relay are routed; memory tools are not, when offered", () => {
    for (const driver of [undefined, "acp"]) {
      expect(routed({ driver })).toEqual(["orrery-mcp-relay", "orrery-file-gate"]);
      expect(toolHookCoverage({ driver })["orrery-tools"]).toBe("absent");
      expect(toolHookCoverage({ driver, memoryTools: true })["orrery-tools"]).toBe("not-routed");
      expect(uncoveredToolCallClasses(toolHookCoverage({ driver }))).toEqual([
        "agent-builtin",
        "agent-mcp",
        "state-only",
        "user-question",
        "provider-hosted",
      ]);
    }
  });

  it("the Codex app-server route: nothing is routed for every call; its Orrery tools are absent only read-only without memory", () => {
    expect(routed({ driver: "codex-app-server" })).toEqual([]);
    expect(toolHookCoverage({ driver: "codex-app-server" })["orrery-tools"]).toBe("not-routed");
    expect(toolHookCoverage({ driver: "codex-app-server", readOnly: true })["orrery-tools"]).toBe("absent");
    expect(toolHookCoverage({ driver: "codex-app-server", readOnly: true, memoryTools: true })["orrery-tools"]).toBe(
      "not-routed",
    );
  });

  it("a delegated step or an unknown driver routes nothing", () => {
    expect(uncoveredToolCallClasses(toolHookCoverage({ driver: "claude-agent-sdk", delegated: true }))).toEqual([
      ...TOOL_CALL_CLASSES,
    ]);
    expect(uncoveredToolCallClasses(toolHookCoverage({ driver: "unknown" }))).toEqual([...TOOL_CALL_CLASSES]);
  });

  it("no configuration today shows a hook every class: coverage: required is refused everywhere", () => {
    for (const driver of [undefined, "acp", "claude-agent-sdk", "codex-app-server"])
      for (const memoryTools of [false, true])
        for (const readOnly of [false, true])
          expect(uncoveredToolCallClasses(toolHookCoverage({ driver, memoryTools, readOnly })).length).toBeGreaterThan(
            0,
          );
  });
});
