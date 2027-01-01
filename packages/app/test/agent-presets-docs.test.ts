/**
 * "Connect an agent" presets are the documented launch profiles (#1371): each one, built from the
 * paths in its own documented example, gives back that example's entry, its install and sign-in
 * commands are the ones `docs/agents/connect.md` lists, its pinned versions are the ones its
 * acceptance workflow runs, and the page it links to has the heading it names.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import { AGENT_PRESETS, agentEntry, agentPreset, type AgentPresetKind } from "../src/agent-presets.js";

const ROOT = join(import.meta.dirname, "..", "..", "..");
const read = (path: string) => readFileSync(join(ROOT, path), "utf8");
const CONNECT = read("docs/agents/connect.md");

/** The YAML code blocks of a Markdown page, parsed. */
function yamlBlocks(markdown: string): unknown[] {
  return [...markdown.matchAll(/```yaml\r?\n([\s\S]*?)```/g)].map((match) => parse(match[1]!));
}

/** The agent entry with this id in any YAML block of the page, as a list item or under `agents:`. */
function documentedAgent(markdown: string, id: string): Record<string, unknown> {
  for (const block of yamlBlocks(markdown)) {
    const list = Array.isArray(block) ? block : ((block as { agents?: unknown[] } | null)?.agents ?? []);
    const found = list.find((entry) => (entry as { id?: string }).id === id);
    if (found) return found as Record<string, unknown>;
  }
  throw new Error(`No documented agent ${id}`);
}

/** GitHub's heading anchor. */
function anchors(markdown: string): string[] {
  return [...markdown.matchAll(/^#{1,6} (.+)$/gm)].map((match) =>
    match[1]!
      .toLowerCase()
      .replace(/[^\p{L}\p{N} _-]/gu, "")
      .replace(/ /g, "-"),
  );
}

function workflowPin(file: string, name: string): string {
  const match = read(`.github/workflows/${file}`).match(new RegExp(`^\\s+${name}:\\s*"?([^"\\s]+)"?\\s*$`, "m"));
  if (!match) throw new Error(`${name} is not pinned in ${file}`);
  return match[1]!;
}

const launchOf = (entry: Record<string, unknown>) => ({
  command: entry.command,
  args: entry.args ?? [],
  env: entry.env ?? {},
  ...(entry.permissions ? { permissions: entry.permissions } : {}),
});

describe("connect-an-agent presets and the docs", () => {
  it("lists every preset's install and sign-in command, verbatim, in the connect page's table", () => {
    const table = CONNECT.split("\n").filter((line) => line.startsWith("| ") && !line.startsWith("| ---"));
    for (const preset of AGENT_PRESETS.filter((p) => p.kind !== "custom")) {
      const row = table.find((line) => line.startsWith(`| ${preset.label} |`));
      expect(row, preset.label).toBeDefined();
      if (preset.install) expect(row).toContain(`\`${preset.install}\``);
      expect(row).toContain(`\`${preset.signIn!("", {})}\``);
    }
  });

  it("links each preset to a page and heading that exist", () => {
    for (const preset of AGENT_PRESETS) {
      const [path, anchor] = preset.docs.split("#");
      const page = read(path!);
      if (anchor) expect(anchors(page), preset.docs).toContain(anchor);
    }
  });

  it.each<[AgentPresetKind, string]>([
    ["claude", "claude"],
    ["codex", "codex"],
    ["gemini", "gemini"],
    ["pi", "pi"],
  ])("writes the connect page's %s entry exactly, from its documented values", (kind, id) => {
    const documented = documentedAgent(CONNECT, id);
    const preset = agentPreset(kind);
    const env = (documented.env ?? {}) as Record<string, string>;
    const entry = agentEntry(preset, {
      id,
      name: documented.name as string,
      command: documented.command as string,
      values: env,
      roles: documented.roles as string[],
    });
    expect(entry).toEqual(documented);
    expect(documented.command).toBe(preset.command);
    expect(documented.roles).toEqual(preset.roles);
  });

  it("builds Gemini CLI's and pi's profiles as agent-hook-coverage.md shows them", () => {
    const coverage = read("docs/agent-hook-coverage.md");
    const gemini = documentedAgent(coverage, "gemini");
    const env = gemini.env as Record<string, unknown>;
    expect(
      agentPreset("gemini").launch(gemini.command as string, {
        GEMINI_CLI_HOME: env.GEMINI_CLI_HOME as string,
        GEMINI_API_KEY: (env.GEMINI_API_KEY as { secret: string }).secret,
      }),
    ).toEqual(launchOf(gemini));
    const pi = documentedAgent(coverage, "pi");
    expect(agentPreset("pi").launch(pi.command as string, pi.env as Record<string, string>)).toEqual(launchOf(pi));
  });

  it("builds GitHub Copilot CLI's profile as copilot-cli.md shows it", () => {
    const copilot = documentedAgent(read("docs/agents/copilot-cli.md"), "copilot");
    const env = copilot.env as Record<string, string>;
    expect(agentPreset("copilot").launch(copilot.command as string, { COPILOT_HOME: env.COPILOT_HOME! })).toEqual(
      launchOf(copilot),
    );
  });

  it("builds Cline's profile as cline.example.yaml shows it", () => {
    const cline = documentedAgent("```yaml\n" + read("docs/agents/cline.example.yaml") + "```", "cline");
    const args = cline.args as string[];
    expect(
      agentPreset("cline").launch(cline.command as string, { config: args[args.indexOf("--config") + 1]! }),
    ).toEqual(launchOf(cline));
  });

  it("builds OpenCode's isolated profile, its Orrery rules included, as the example shows it", () => {
    const example = "```yaml\n" + read("docs/preparation/opencode-acp-710/orca.opencode.example.yaml") + "```"; // rename-keep: docs/preparation is not renamed, so the file keeps its name
    const opencode = documentedAgent(example, "opencode-acp-710");
    expect(
      agentPreset("opencode").launch(opencode.command as string, { profileRoot: "/REPLACE-WITH-PROFILE-ROOT" }),
    ).toEqual(launchOf(opencode));
    const isolated = JSON.parse(read("docs/preparation/opencode-acp-710/opencode.isolated.json")) as {
      permission: unknown;
    };
    const env = agentPreset("opencode").launch("/x", { profileRoot: "/p" }).env;
    expect(JSON.parse(env.OPENCODE_PERMISSION as string)).toEqual(isolated.permission);
  });

  it("pins the versions each agent's acceptance workflow runs", () => {
    const install = (kind: AgentPresetKind) => agentPreset(kind).install!;
    expect(install("claude")).toContain(
      `@agentclientprotocol/claude-agent-acp@${workflowPin("claude-hook-acceptance.yml", "CLAUDE_ADAPTER_VERSION")}`,
    );
    expect(install("codex")).toContain(
      `@agentclientprotocol/codex-acp@${workflowPin("codex-hook-acceptance.yml", "CODEX_ADAPTER_VERSION")}`,
    );
    expect(install("codex")).toContain(`@openai/codex@${workflowPin("codex-hook-acceptance.yml", "CODEX_VERSION")}`);
    expect(install("gemini")).toContain(
      `@google/gemini-cli@${workflowPin("gemini-acp-acceptance.yml", "GEMINI_CLI_VERSION")}`,
    );
    expect(install("pi")).toContain(`pi-acp@${workflowPin("pi-acp-acceptance.yml", "PI_ACP_VERSION")}`);
    expect(install("pi")).toContain(
      `@earendil-works/pi-coding-agent@${workflowPin("pi-acp-acceptance.yml", "PI_VERSION")}`,
    );
    expect(install("copilot")).toContain(
      `@github/copilot-linux-x64@${workflowPin("copilot-cli-acceptance.yml", "COPILOT_VERSION")}`,
    );
    expect(install("cline")).toContain(
      `@cline/cli-linux-x64@${workflowPin("cline-acp-acceptance.yml", "PINNED_CLINE_VERSION")}`,
    );
  });
});
