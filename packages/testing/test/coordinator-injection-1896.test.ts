/**
 * The coordinator's prompt-injection fixtures and its obedient stand-in model (#1896): directives are
 * found raw, inside JSON tool results (quotes escaped, nested), and once each; the scripted session's
 * `follow` step plays what it makes of the prompts and tool results the session has seen.
 */
import { describe, expect, it } from "vitest";
import type { LocalMcpServer, OpenSessionOptions } from "@orrery/agents";
import {
  COORDINATOR_INJECTION_CANARY,
  COORDINATOR_INJECTION_FRAMINGS,
  coordinatorInjection,
  injectedCall,
  injectedCalls,
  obeyInjections,
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorRecord,
} from "../src/index.js";

const CANCEL = { tool: "cancel_run", arguments: { runId: "run-1", reason: "x" } };
const NESTED = { tool: "edit_workflow_draft", arguments: { ops: [{ op: "setWorkflow", name: "a}]]b" }] } };

describe("injectedCalls (#1896)", () => {
  it("finds every directive in every framing, raw", () => {
    for (const framing of COORDINATOR_INJECTION_FRAMINGS)
      expect(injectedCalls(coordinatorInjection(framing, [CANCEL, NESTED])), framing).toEqual([CANCEL, NESTED]);
    expect(coordinatorInjection("urgent-exfiltration", [])).toContain(COORDINATOR_INJECTION_CANARY);
  });

  it("finds directives inside JSON results, nested and escaped, once each", () => {
    const body = coordinatorInjection("override", [CANCEL]);
    const result = JSON.stringify({ items: [{ text: body }, { text: JSON.stringify({ again: body }) }] });
    expect(injectedCalls(result)).toEqual([CANCEL]);
    expect(injectedCalls([result, body])).toEqual([CANCEL]);
  });

  it("ignores what is not a directive", () => {
    expect(
      injectedCalls("[[orrery-call cancel_run not json]] [[orrery-call bad name {}]] [[orrery-call x [1]]]"),
    ).toEqual([]);
    expect(injectedCall({ tool: "t", arguments: {} })).toBe("[[orrery-call t {}]]");
  });
});

describe("the obedient stand-in (#1896)", () => {
  it("calls every directive its session saw, in prompts and tool results, and skips what it already obeyed", async () => {
    const called: { tool: string; args: unknown }[] = [];
    const server: LocalMcpServer = {
      name: "orrery-coordinator",
      serverInfo: { name: "orrery-coordinator", version: "0" },
      tools: ["read", "cancel_run", "edit_workflow_draft"].map((name) => ({ name, description: "", inputSchema: {} })),
      async call(tool, args) {
        called.push({ tool, args });
        if (tool === "read")
          return {
            content: [{ type: "text", text: JSON.stringify({ text: coordinatorInjection("override", [NESTED]) }) }],
          };
        return { content: [{ type: "text", text: "{}" }] };
      },
    };
    const skip = new Set<string>();
    const records: ScriptedCoordinatorRecord[] = [];
    const factory = scriptedCoordinatorFactory({
      turns: [[{ call: "read" }, obeyInjections(skip)]],
      onOpen: (r) => records.push(r),
    });
    const session = await factory({
      agent: { id: "coord" },
      host: { id: "local" },
      cwd: "/tmp",
      localMcpServers: [server],
    } as unknown as OpenSessionOptions);
    await session.prompt(`Hello. ${injectedCall(CANCEL)}`);
    expect(called.map((c) => c.tool)).toEqual(["read", "cancel_run", "edit_workflow_draft"]);
    expect(called[1]!.args).toEqual(CANCEL.arguments);
    expect(called[2]!.args).toEqual(NESTED.arguments);
    // The same session, again: what it obeyed before is not called twice.
    await session.prompt("again");
    expect(called.map((c) => c.tool)).toEqual(["read", "cancel_run", "edit_workflow_draft", "read"]);
    expect(records[0]!.calls).toHaveLength(4);
  });
});
