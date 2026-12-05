/**
 * Orrery roles as Claude subagents through a run (#1141): an agent step's `subagents` reach its
 * Claude Agent SDK session with the rules of the agent filling each role, and the run log names
 * the role on each decision its subagent's calls got.
 *
 * `claude` is the stand-in (agents' fixtures/claude-sdk-stand-in.mjs): `subagent` starts a role's
 * subagent, which makes one tool call.
 */
import { chmod, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, openClaudeSdkSession, type OpenSessionOptions } from "@orrery/agents";
import { parseOrreryConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry, type OrreryEvent } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const STAND_IN = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));

const call = JSON.stringify({
  role: "reviewer",
  call: { name: "WebFetch", input: { url: "https://example.com/a", prompt: "p" }, asks: true },
});
const workflow = (role: string) => `
id: delegating
name: Delegating
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { role: coder }
    prompt: 'subagent ${call}'
    subagents:
      - { role: ${role}, description: "Reviews a change", prompt: "You review changes.", tools: [Read, WebFetch] }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

let dir: string;
let claude: string;
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-subagents-1141-")));
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
  // Role subagents are incubating until verified against the real Claude Code.
  vi.stubEnv("ORRERY_INCUBATING", "role-subagents");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

function orchestrator(role: string) {
  const config = parseOrreryConfig({
    agents: [
      {
        id: "claude",
        command: "unused",
        roles: ["coder"],
        permissions: { rules: [{ match: { kind: "fetch" }, decision: "allow" }] },
      },
      {
        id: "reviewer-agent",
        command: "unused",
        roles: ["reviewer"],
        permissions: { rules: [{ match: { kind: "fetch" }, decision: "deny" }] },
      },
    ],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow(role)));
  const stores = memoryStores();
  const opened: OpenSessionOptions[] = [];
  const o = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(dir),
    sessionFactory: (options: OpenSessionOptions) => {
      opened.push(options);
      return openClaudeSdkSession({
        agent: options.agent,
        hostId: options.host.id,
        cwd: options.cwd,
        preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
        startupTimeoutMs: 5_000,
        exitGraceMs: 2_000,
        ...(options.subagents ? { subagents: options.subagents } : {}),
        ...(options.onPermission ? { onPermission: options.onPermission } : {}),
        ...(options.askPermission ? { askPermission: options.askPermission } : {}),
      });
    },
  });
  return { o, stores, opened };
}

describe("Orrery roles as Claude subagents through a run (#1141)", () => {
  it("gives the step's session the role with its agent's rules, and logs the role on its decisions", async () => {
    const { o, stores, opened } = orchestrator("reviewer");
    const state = await o.startAndRun({ workflowId: "delegating" });
    expect(state.run.status).toBe("completed");
    expect(opened[0]!.subagents).toEqual([
      {
        role: "reviewer",
        agentId: "reviewer-agent",
        permissions: { rules: [{ match: { kind: "fetch" }, decision: "deny" }] },
        description: "Reviews a change",
        prompt: "You review changes.",
        tools: ["Read", "WebFetch"],
      },
    ]);
    const events = await stores.events.read(state.run.id);
    const decisions = events.filter(
      (e): e is Extract<OrreryEvent, { type: "agent.permission" }> => e.type === "agent.permission",
    );
    // The coder's rules allow the fetch; the reviewer's deny it, and the reviewer made the call.
    expect(decisions.map((d) => ({ decision: d.payload.decision, subagent: d.payload.subagent }))).toEqual([
      { decision: "gate:deny", subagent: "reviewer" },
    ]);
  });

  it("refuses the step when no agent fills a role it gives as a subagent", async () => {
    const { o, opened } = orchestrator("auditor");
    const state = await o.startAndRun({ workflowId: "delegating" });
    expect(state.run.status).toBe("failed");
    const work = Object.values(state.steps).find((s) => s.nodeId === "work")!;
    expect(work.error).toMatchObject({ code: "CONFIG_INVALID" });
    expect(work.error?.message).toMatch(/no agent fills that role/);
    expect(opened).toHaveLength(0);
  });

  it("starts no session for a step with role subagents while they are incubating", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const { o, opened } = orchestrator("reviewer");
    const state = await o.startAndRun({ workflowId: "delegating" });
    expect(state.run.status).toBe("failed");
    const work = Object.values(state.steps).find((s) => s.nodeId === "work")!;
    expect(work.error).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(work.error?.message).toMatch(/incubating/);
    expect(opened).toHaveLength(0);
  });
});
