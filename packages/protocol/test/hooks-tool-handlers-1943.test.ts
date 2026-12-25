/**
 * #1943 (protocol 2.135): the `orrery` handler's allow-list is the registry's, and the `hook`
 * variant of `via` reaches only a reader that knows it.
 *
 * Core lists the registry's read tools by name, since it cannot read `@orrery/protocol`; this test
 * holds that list equal to the registry, so a read tool that gains an effect, or a new read tool,
 * fails here rather than reaching a hook.
 */
import { describe, expect, it } from "vitest";
import {
  HOOK_ORRERY_READ_TOOLS,
  HOOK_ORRERY_RUN_TOOLS,
  HOOK_ORRERY_WITHHELD_READ_TOOLS,
  hookOrreryToolKind,
} from "@orrery/core";
import {
  actorForReader,
  HOOK_VIA_SINCE,
  HookViewSchema,
  OPERATOR_TOOLS,
  PROTOCOL_VERSION,
  isCompatible,
  RunSummaryViewSchema,
} from "../src/index.js";

const hookVia = { hook: "workflow/flow/stop-on-fail", delivery: "hd_0123456789ABCDEFGHJKMNPQRS" };

describe("the orrery handler's tools are the registry's (#1943)", () => {
  // A coordinator-only read (the peer inbox, #1890) is never a hook's: no peer body reaches a hook.
  // The agent-designed UI reads (#1973) are withheld from hooks by name, a choice of its own.
  const withheld: readonly string[] = HOOK_ORRERY_WITHHELD_READ_TOOLS;
  const hookReadable = (tool: (typeof OPERATOR_TOOLS)[number]) =>
    tool.effect === "read" && tool.audience !== "coordinator" && !withheld.includes(tool.name);

  it("withholds exactly the agent-designed UI reads and the keyed-command lookup, each a registry read for every audience", () => {
    expect([...HOOK_ORRERY_WITHHELD_READ_TOOLS].sort()).toEqual(
      [
        ...OPERATOR_TOOLS.filter((tool) => tool.method.startsWith("ui.") && tool.effect === "read").map(
          (tool) => tool.name,
        ),
        "get_command_status",
      ].sort(),
    );
    for (const name of HOOK_ORRERY_WITHHELD_READ_TOOLS) {
      expect(OPERATOR_TOOLS.find((tool) => tool.name === name)).toMatchObject({ effect: "read", audience: "all" });
      expect(hookOrreryToolKind(name)).toBeUndefined();
    }
  });

  it("lists exactly the registry's read tools for every audience", () => {
    const reads = OPERATOR_TOOLS.filter(hookReadable).map((tool) => tool.name);
    expect([...HOOK_ORRERY_READ_TOOLS].sort()).toEqual([...reads].sort());
  });

  it("allows no tool with an effect but cancel_run and pause, and cancel_run only as a run tool", () => {
    for (const tool of OPERATOR_TOOLS) {
      const kind = hookOrreryToolKind(tool.name);
      if (hookReadable(tool)) expect(kind).toBe("read");
      else if ((HOOK_ORRERY_RUN_TOOLS as readonly string[]).includes(tool.name)) expect(kind).toBe("run");
      else expect(kind).toBeUndefined();
    }
    expect(OPERATOR_TOOLS.find((tool) => tool.name === "cancel_run")).toMatchObject({ method: "operator.cancel" });
  });

  it("never offers a hook the coordinator's peer inbox tools", () => {
    for (const name of ["read_peer_inbox", "ack_peer_messages"]) {
      expect(OPERATOR_TOOLS.find((tool) => tool.name === name)).toMatchObject({ audience: "coordinator" });
      expect(hookOrreryToolKind(name)).toBeUndefined();
    }
  });
});

describe("the hook variant of via (2.135)", () => {
  it("is at 2.135", () => {
    expect(isCompatible(HOOK_VIA_SINCE, PROTOCOL_VERSION)).toBe(true);
    expect(HOOK_VIA_SINCE).toEqual({ major: 2, minor: 135 });
  });

  it("is withheld from a reader before 2.135, keeping the principal", () => {
    const actor = { principalId: "owner", via: hookVia };
    expect(actorForReader(actor, { major: 2, minor: 135 })).toEqual(actor);
    expect(actorForReader(actor, { major: 2, minor: 134 })).toEqual({ principalId: "owner" });
    expect(actorForReader(actor)).toEqual({ principalId: "owner" });
    const coordinator = { principalId: "owner", via: { coordinator: "thr_0123456789ABCDEFGHJKMNPQRS", action: "a" } };
    expect(actorForReader(coordinator, { major: 2, minor: 90 })).toEqual(coordinator);
  });

  it("parses on a run view, and the handler kinds include mcp and orrery", () => {
    const shape = RunSummaryViewSchema.shape.cancelledBy;
    expect(shape.parse({ principalId: "owner", via: hookVia })).toEqual({ principalId: "owner", via: hookVia });
    expect(HookViewSchema.shape.handler.options).toEqual(["command", "http", "mcp", "orrery"]);
  });
});
