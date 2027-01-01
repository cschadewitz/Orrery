/**
 * The presets "Connect an agent" offers (#1371), on their own: what each writes and shows with
 * and without the person's values, and what is refused before anything is written.
 * `agent-presets-docs.test.ts` ties the same presets to the documentation.
 */
import { describe, expect, it } from "vitest";
import {
  AGENT_PRESETS,
  agentChoiceProblems,
  agentEntry,
  deviceSignInProblems,
  agentPreset,
  shellWord,
  type AgentConnectChoices,
} from "../src/agent-presets.js";
import { COPILOT_CLI_VERIFIED_BUILDS } from "../../agents/src/providers/copilot-cli.js";
import { CODEX_HOOK_VERIFIED_PAIRS } from "../../agents/src/native-tool-hook-session.js";
import { HOST_AGENTS } from "@orrery/protocol/server-agents";

const FILLED: Record<string, string> = {
  ANTHROPIC_API_KEY: "anthropic-key",
  GEMINI_CLI_HOME: "/h/gemini home",
  GEMINI_API_KEY: "gemini-key",
  COPILOT_HOME: "/h/copilot",
  config: "/h/cline",
  profileRoot: "/h/opencode",
  PI_CODING_AGENT_DIR: "/h/pi",
  PI_ACP_PI_COMMAND: "/opt/pi/bin/pi",
  args: "  --acp   --verbose ",
};

const choices = (over: Partial<AgentConnectChoices> = {}): AgentConnectChoices => ({
  id: "agent",
  command: "/opt/bin/agent",
  values: {},
  roles: [],
  ...over,
});

describe("agent presets", () => {
  it("quotes a shell word only when it needs it", () => {
    expect(shellWord("/usr/bin/gemini")).toBe("/usr/bin/gemini");
    expect(shellWord("/h/it's here")).toBe(`'/h/it'\\''s here'`);
  });

  it("shows sign-in with placeholders before values are given, and with the values after", () => {
    for (const preset of AGENT_PRESETS) {
      if (!preset.signIn) continue;
      const blank = preset.signIn("", {});
      const filled = preset.signIn("/opt/bin/agent", FILLED);
      expect(blank, preset.kind).toBeTypeOf("string");
      expect(filled, preset.kind).not.toContain("<command>");
    }
    expect(agentPreset("gemini").signIn!("gemini", FILLED)).toContain("GEMINI_CLI_HOME='/h/gemini home'");
    expect(agentPreset("opencode").signIn!("", {})).toContain("<profile root>/home");
  });

  it("launches every preset with and without values", () => {
    for (const preset of AGENT_PRESETS) {
      const empty = preset.launch("/opt/bin/agent", {});
      const filled = preset.launch("/opt/bin/agent", FILLED);
      expect(empty.command, preset.kind).toBe("/opt/bin/agent");
      expect(filled.command, preset.kind).toBe("/opt/bin/agent");
    }
    expect(agentPreset("custom").launch("x", {}).args).toEqual([]);
    expect(agentPreset("custom").launch("x", FILLED).args).toEqual(["--acp", "--verbose"]);
    expect(agentPreset("gemini").launch("gemini", FILLED).env).toEqual({
      GEMINI_CLI_HOME: "/h/gemini home",
      GEMINI_API_KEY: { secret: "gemini-key" },
    });
  });

  it("writes only what the person chose, with the preset's launch and any permissions", () => {
    expect(
      agentEntry(
        agentPreset("custom"),
        choices({ id: " mine ", name: " Mine ", values: { args: "--acp" }, roles: ["builder"], defaultModel: " m " }),
      ),
    ).toEqual({
      id: "mine",
      name: "Mine",
      command: "/opt/bin/agent",
      args: ["--acp"],
      roles: ["builder"],
      defaultModel: "m",
    });
    expect(agentEntry(agentPreset("custom"), choices({ name: " " }))).toEqual({
      id: "agent",
      command: "/opt/bin/agent",
    });
    expect(
      agentEntry(agentPreset("opencode"), choices({ values: { profileRoot: "/h/oc" } })).permissions,
    ).toBeDefined();
  });

  it("refuses a bad id, a taken id, a missing or relative command, and bad field values", () => {
    const custom = agentPreset("custom");
    expect(agentChoiceProblems(custom, choices({ id: "-x" }), [])).toEqual([
      "Give the agent an id: letters, digits, dots, dashes or underscores.",
    ]);
    expect(agentChoiceProblems(custom, choices(), ["agent"])).toEqual([
      "An agent called agent is already configured. Choose another id.",
    ]);
    expect(agentChoiceProblems(custom, choices({ command: " " }), [])).toEqual(["Give the command."]);
    expect(agentChoiceProblems(custom, choices({ command: "agent" }), [])).toEqual([]);

    const opencode = agentPreset("opencode");
    expect(agentChoiceProblems(opencode, choices({ command: "" }), [])).toEqual([
      "Give the absolute path to the executable.",
      "Profile root is needed.",
    ]);
    expect(agentChoiceProblems(opencode, choices({ command: "opencode", values: { profileRoot: "rel" } }), [])).toEqual(
      ["The command must be an absolute path to the pinned executable.", "Profile root must be an absolute path."],
    );
    for (const root of ["C:\\agents\\oc", "\\\\server\\share"])
      expect(agentChoiceProblems(opencode, choices({ values: { profileRoot: root } }), [])).toEqual([]);

    const gemini = agentPreset("gemini");
    expect(
      agentChoiceProblems(gemini, choices({ values: { GEMINI_CLI_HOME: "/h", GEMINI_API_KEY: "sk-abc def" } }), []),
    ).toEqual(["API key secret must be a secret's id, not a key."]);
  });

  it("signs in from the app only Copilot CLI, on its own profile and pinned builds (#1372)", () => {
    const copilot = agentPreset("copilot").deviceSignIn!;
    expect([...copilot.args]).toEqual(["login", "--device-code"]);
    expect(copilot.profile).toEqual({ field: "COPILOT_HOME", variable: "COPILOT_HOME" });
    // The profile is the one the launch gives Copilot.
    expect(agentPreset("copilot").launch("/c", { COPILOT_HOME: "/h" }).env.COPILOT_HOME).toBe("/h");
    // Only agents with builds Orrery verified are signed in from the app; the rest by the person.
    expect(AGENT_PRESETS.filter((preset) => preset.deviceSignIn).map((preset) => preset.kind)).toEqual([
      "codex",
      "copilot",
    ]);
    expect(deviceSignInProblems(agentPreset("copilot"), {})).toEqual([]);
  });

  it("signs Codex in with the Codex the adapter runs, into the home the launch gives it (#1372)", () => {
    const codex = agentPreset("codex");
    const device = codex.deviceSignIn!;
    // Signed in to the home's own file store, and only to an empty home, since it signs out first.
    expect([...device.args]).toEqual(["-c", 'cli_auth_credentials_store="file"', "login", "--device-auth"]);
    expect(device.emptyProfile).toBe(true);
    expect(agentPreset("copilot").deviceSignIn!.emptyProfile).toBeUndefined();
    expect(device.profile).toEqual({ field: "CODEX_HOME", variable: "CODEX_HOME" });
    expect(device.program).toEqual({ field: "CODEX_PATH" });
    // The same origin a managed server's Codex sign-in accepts.
    expect([...device.origins]).toEqual([...HOST_AGENTS.codex!.loginOrigins]);
    // Both are optional for the launch, written only when given, and needed to sign in from the app.
    expect(codex.launch("codex-acp", {}).env).toEqual({});
    expect(codex.launch("codex-acp", { CODEX_HOME: " /h ", CODEX_PATH: "/x/codex" }).env).toEqual({
      CODEX_HOME: "/h",
      CODEX_PATH: "/x/codex",
    });
    expect(deviceSignInProblems(codex, { CODEX_HOME: " " })).toEqual([
      "Codex home is needed to sign in from the app.",
      "Codex executable is needed to sign in from the app.",
    ]);
    expect(deviceSignInProblems(codex, { CODEX_HOME: "/h", CODEX_PATH: "/x/codex" })).toEqual([]);
    expect(codex.signIn!("codex-acp", {})).toBe("codex login");
    expect(codex.signIn!("codex-acp", { CODEX_HOME: "/my home" })).toBe("CODEX_HOME='/my home' codex login");
  });

  it("runs only the Codex image @orrery/agents attests before every session, at the version it installs", () => {
    const pair = CODEX_HOOK_VERIFIED_PAIRS.find((p) => p.runtime === HOST_AGENTS.codex!.version)!;
    expect(agentPreset("codex").deviceSignIn!.verifiedSha256).toEqual(pair.images);
    expect(agentPreset("codex").install).toContain(`@openai/codex@${pair.runtime}`);
  });

  it("quotes Windows Copilot paths for PowerShell sign-in", () => {
    expect(agentPreset("copilot").signIn!("C:/Program Files/copilot.exe", { COPILOT_HOME: "C:/O'Brien/profile" })).toBe(
      "$env:COPILOT_HOME = 'C:/O''Brien/profile'; & 'C:/Program Files/copilot.exe' --no-auto-update login",
    );
  });

  it("runs only the Copilot CLI builds @orrery/agents verifies before every session", () => {
    expect(agentPreset("copilot").deviceSignIn!.verifiedSha256).toEqual(
      Object.fromEntries(COPILOT_CLI_VERIFIED_BUILDS.map((build) => [build.platform, build.sha256])),
    );
  });
});
