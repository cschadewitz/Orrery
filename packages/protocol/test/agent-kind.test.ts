/** `agentKindOf` (#1369): an agent's kind from its type and its command's file name alone. */
import { describe, expect, it } from "vitest";
import { agentKindLabel, agentKindOf } from "../src/index.js";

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

  it("calls anything else a custom command, and a delegating agent another daemon", () => {
    expect(agentKindOf("acp", "./bin/agent")).toBe("custom");
    expect(agentKindOf("acp", "")).toBe("custom");
    expect(agentKindOf("acp", "claude-agent-acp-wrapper")).toBe("custom");
    expect(agentKindOf("orca-daemon", "")).toBe("orca-daemon");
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
