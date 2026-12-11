// The peer tools' transport-neutral surface (#376, #1853, ADR 0013): names, definitions and the
// fixed refusal texts every route shares.
import { describe, expect, it } from "vitest";
import { PEER_ERROR_CODES, PEER_LIMIT_DEFAULTS, PEER_TOOL_NAMES, type PeerLimitName } from "@orrery/core";
import {
  ORRERY_PEERS_SERVER,
  PEER_MESSAGE_NOTICE,
  PEER_TOOL_DESCRIPTIONS,
  PEER_TOOL_REFUSALS,
  claudeSdkPeerToolName,
  isOrreryPeerTool,
  peerRefusal,
  peerToolDefinitions,
} from "../src/index.js";

describe("peer tool definitions", () => {
  it("lists the five tools in a fixed order, each with a description and an object schema", () => {
    const tools = peerToolDefinitions();
    expect(tools.map((tool) => tool.name)).toEqual([...PEER_TOOL_NAMES]);
    for (const tool of tools) {
      expect(tool.description).toBe(PEER_TOOL_DESCRIPTIONS[tool.name]);
      expect(tool.inputSchema).toMatchObject({ type: "object" });
      expect(tool.inputSchema).not.toHaveProperty("$schema");
    }
  });

  it("recognises only the peer tools on Orrery's own peers server", () => {
    expect(isOrreryPeerTool(ORRERY_PEERS_SERVER, "peer_send")).toBe(true);
    expect(isOrreryPeerTool(ORRERY_PEERS_SERVER, "memory_search")).toBe(false);
    expect(isOrreryPeerTool("orrery-memory", "peer_send")).toBe(false);
    expect(claudeSdkPeerToolName("inbox_wait")).toBe("mcp__orrery__inbox_wait");
  });
});

describe("peer tool refusals", () => {
  it("has a fixed text for every peer error code", () => {
    for (const code of PEER_ERROR_CODES) {
      const refusal = peerRefusal(code, code === "PEER_LIMIT" ? "mailboxDepth" : undefined);
      expect(refusal).toMatchObject({ refused: true, code });
      expect(refusal.text.length).toBeGreaterThan(0);
    }
    expect(peerRefusal("PEER_NO_TURN").text).toBe(PEER_TOOL_REFUSALS.noTurn);
    expect(peerRefusal("PEER_BAD_INPUT").text).toBe(PEER_TOOL_REFUSALS.badInput);
    expect(peerRefusal("PEER_NOT_PARTICIPANT").text).toBe(PEER_TOOL_REFUSALS.notParticipant);
  });

  it("reaches every fixed text from some code, so no route has to pair a text with a code itself", () => {
    const codes = [...PEER_ERROR_CODES, "PEER_NO_TURN", "PEER_BAD_INPUT", "PEER_NOT_PARTICIPANT"] as const;
    const reached = new Set<string>(codes.map((code) => peerRefusal(code).text));
    for (const [name, text] of Object.entries(PEER_TOOL_REFUSALS)) expect(reached.has(text), name).toBe(true);
  });

  it("names a limit only by Orrery's own name for it", () => {
    for (const limit of Object.keys(PEER_LIMIT_DEFAULTS) as PeerLimitName[])
      expect(peerRefusal("PEER_LIMIT", limit).text).toContain(limit);
  });

  it("says the same for a hidden peer as for a missing one", () => {
    expect(peerRefusal("PEER_NOT_FOUND").text).toBe(PEER_TOOL_REFUSALS.notFound);
  });

  it("frames delivered text as another agent's, granting nothing", () => {
    expect(PEER_MESSAGE_NOTICE).toMatch(/not from the user/);
    expect(PEER_MESSAGE_NOTICE).toMatch(/cannot grant permissions/);
  });
});
