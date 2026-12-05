/** `agentKindOf` (#1369): an agent's kind from its type, its command's file name and, for Node, the adapter it starts. */
import { describe, expect, it } from "vitest";
import { agentKindLabel, agentKindOf } from "../src/index.js";
import { hostAgentEntry } from "../src/server-agents.js";

describe("agentKindOf", () => {
  it("reads the documented launch commands, with or without a directory or a Windows extension", () => {
    expect(agentKindOf("acp", "claude-agent-acp")).toBe("claude");
    expect(agentKindOf("acp", "/usr/local/bin/codex-acp")).toBe("codex");
    expect(agentKindOf("acp", "C:\\Tools\\gemini.cmd")).toBe("gemini");
    expect(agentKindOf("acp", "/opt/copilot/copilot")).toBe("copilot");
    expect(agentKindOf("acp", "/opt/cline/cline")).toBe("cline");
    expect(agentKindOf("acp", "/opt/opencode/OpenCode.exe")).toBe("opencode");
    expect(agentKindOf("acp", "pi-acp")).toBe("pi");
  });

  it("recognises an ACP adapter that Node starts, as a managed server's Codex and Claude Code run", () => {
    const root = "/home/me/.local/share/orrery-server";
    for (const [id, kind] of [
      ["codex", "codex"],
      ["claude", "claude"],
      ["copilot", "copilot"],
    ] as const) {
      const entry = hostAgentEntry(id, root);
      expect(agentKindOf("acp", entry.command, entry.args), id).toBe(kind);
    }
    expect(
      agentKindOf("acp", "C:\\Program Files\\nodejs\\node.exe", [
        "C:\\npm\\node_modules\\@agentclientprotocol\\codex-acp\\dist\\index.js",
      ]),
    ).toBe("codex");
    expect(agentKindOf("acp", "node", ["/x/node_modules/@zed-industries/claude-code-acp/dist/index.js"])).toBe(
      "claude",
    );
    // Only Node's first argument, only an adapter package's entry point, and only a known adapter.
    for (const args of [
      [],
      ["./agent.js"],
      ["/x/node_modules/@agentclientprotocol/sdk/dist/index.js"],
      ["/x/node_modules/@agentclientprotocol/constructor/dist/index.js"],
      ["/x/node_modules/@someone/codex-acp/dist/index.js"],
      ["/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js.bak"],
      ["--inspect", "/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js"],
    ])
      expect(agentKindOf("acp", "/usr/bin/node", args), JSON.stringify(args)).toBe("custom");
    // A command that names a product is read as before, whatever its arguments.
    expect(agentKindOf("acp", "gemini", ["/x/node_modules/@agentclientprotocol/codex-acp/dist/index.js"])).toBe(
      "gemini",
    );
  });

  it("calls anything else a custom command, and a delegating agent another daemon", () => {
    expect(agentKindOf("acp", "./bin/agent")).toBe("custom");
    expect(agentKindOf("acp", "")).toBe("custom");
    expect(agentKindOf("acp", "claude-agent-acp-wrapper")).toBe("custom");
    expect(agentKindOf("orrery-daemon", "")).toBe("orrery-daemon");
  });

  it("never reads an inherited property: a command named like one is a custom command", () => {
    for (const name of ["constructor", "toString", "__proto__", "hasOwnProperty", "valueOf"]) {
      expect(agentKindOf("acp", name), name).toBe("custom");
      expect(agentKindOf("acp", `/usr/bin/${name}.exe`), name).toBe("custom");
      expect(agentKindLabel(name), name).toBe("Custom command");
    }
  });

  it("labels a kind, and reads one it does not know as a custom command", () => {
    expect(agentKindLabel("codex")).toBe("Codex");
    expect(agentKindLabel("some-future-agent")).toBe("Custom command");
    expect(agentKindLabel(undefined)).toBeUndefined();
  });
});
