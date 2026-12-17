/**
 * End to end for #1939: a real scripted agent over a real ACP session asks permission to write
 * its deliverable, which the default policy allows. The owner's `tool.pre` hook (a synthetic
 * definition run by a stub runner, trusted by a stub store) then decides it:
 *
 * - `ask`: the call reaches a person as an ordinary ask, its `context.hook` naming the hook, and
 *   the `agent.permission` event's `rule.hooks` names it; `hook.ran` is in the log before the ask.
 * - `deny`: nothing is written, nobody is asked, and `rule.hooks` names the hook.
 * - `coverage: required` on this route (ACP, which cannot show a hook every call): the session is
 *   refused, naming the hook.
 * - `coverage: required` on an agent configured for the Claude Agent SDK route, whose session has
 *   classes of call no hook is shown (state-only tools, `AskUserQuestion`, Orrery's own tools):
 *   refused before any session opens, naming the hook and those classes. The session factory is the
 *   ACP one either way: the admission check reads the agent's configuration, never the session.
 * - no hook (`toolHooks` unset): the run is what it was before.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  hookProcessSlots,
  LocalHost,
  openAcpSession,
  type HookCommandResult,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type DeclaredHook,
  type OrreryEvent,
} from "@orrery/core";
import {
  HookToolGate,
  LocalWorkspaceProvider,
  Orchestrator,
  type HumanInputPort,
  type HumanInputQuery,
  type OrchestratorOptions,
} from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { scriptedAgentSpec } from "@orrery/testing";

const dirs: string[] = [];
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks"));
afterEach(() => vi.unstubAllEnvs());

const WORKFLOW = `
id: gated
name: Gated write
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    produces:
      - { kind: note, path: "note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
`;

class Answering implements HumanInputPort {
  readonly asked: HumanInputQuery[] = [];
  async ask(q: HumanInputQuery): Promise<string | undefined> {
    this.asked.push(q);
    return q.options.find((o) => o.id === "allow")?.id;
  }
}

const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

function verified(decision: "continue" | "ask" | "deny"): HookCommandResult {
  return {
    outcome: decision === "continue" ? "ok" : "blocked",
    decision,
    exitCode: decision === "continue" ? 0 : 2,
    signal: null,
    completion: "verified",
    stderr: "",
    scratchRemoved: true,
    durationMs: 3,
  };
}

async function run(
  answer: "ask" | "deny" | undefined,
  definition: Record<string, unknown> = {},
  driver?: "claude-agent-sdk" | "codex-app-server",
) {
  const dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-tool-gate-e2e-")));
  dirs.push(dir);
  const configDir = join(dir, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\n");
  const pinned = join(dir, "pinned");
  await writeFile(pinned, "#!/bin/sh\n");
  const scripted = scriptedAgentSpec({
    id: "scripted",
    playbookJson: { kinds: { note: [{ askPermission: true, body: "written\n" }] } },
    stateFile: join(dir, ".orrery-test", "state.json"),
    roles: ["builder"],
  });
  const agent = driver ? { ...scripted, driver } : scripted;
  const declared: DeclaredHook = {
    origin: { scope: "daemon" },
    sourceId: "daemon",
    ref: hookRef({ scope: "daemon" }, "guard"),
    definition: HookDefinitionSchema.parse({
      id: "guard",
      event: "tool.pre",
      command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
      ...definition,
    }),
  };
  const ranAt: string[] = [];
  let opened = 0;
  const port = new Answering();
  const toolHooks: OrchestratorOptions["toolHooks"] =
    answer === undefined
      ? undefined
      : ({ rc, step }) =>
          new HookToolGate({
            hooks: [declared],
            variables: hookCommandVariables(configDir, "posix"),
            context: () => {
              const s = step();
              return {
                run: { id: rc.id, rootRunId: rc.id, workflowId: "gated", workflowVersion: "1" },
                step: {
                  id: s.id,
                  nodeId: s.nodeId,
                  nodeType: "agent",
                  attempt: s.attempt,
                  agentId: "scripted",
                  hostId: "local",
                },
                secrets: rc,
              };
            },
            trust: {
              check: async (h) => ({
                trusted: true,
                ref: h.ref,
                trustHash: sha("t"),
                program: pinned,
                programDigest: sha("p"),
              }),
            },
            writableRoots: async () => [{ source: "workspace.root", path: join(dir, "work") }],
            daemon: { instanceId: "i", workspaceId: "w", orreryVersion: "0.10.0", protocol: "2.131" },
            workspaceRoot: dir,
            slots: hookProcessSlots(2),
            runner: async () => verified(answer),
            ran: async (_runId, payload) => {
              ranAt.push(`${port.asked.length}`);
              await rc.emit({ type: "hook.ran", payload });
            },
          });
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(agent),
    workflows: new WorkflowRegistry().register(parseWorkflow(WORKFLOW)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(dir),
    humanInput: port,
    sessionFactory: (options: OpenSessionOptions) => {
      opened++;
      return openAcpSession(options);
    },
    logger: silentLogger,
    ...(toolHooks ? { toolHooks } : {}),
  });
  const state = await orchestrator.startAndRun({ workflowId: "gated" });
  const events = await orchestrator.events(state.run.id);
  return { state, events, port, ranAt, opened };
}

const permissions = (events: OrreryEvent[]) =>
  events.filter((e) => e.type === "agent.permission").map((e) => e.payload as Record<string, unknown>);
const GUARD = { hookRef: "daemon/guard", hookId: "guard" };

describe("tool.pre hooks on a real ACP session (#1939)", () => {
  it("without hooks the allowed write runs and nobody is asked", async () => {
    const { state, events, port } = await run(undefined);
    expect(state.run.status).toBe("completed");
    expect(port.asked).toHaveLength(0);
    expect(permissions(events)[0]).toMatchObject({ decision: "allow" });
    expect(permissions(events)[0]!.rule).not.toHaveProperty("hooks");
    expect(events.some((e) => e.type === "hook.ran")).toBe(false);
  });

  it("a hook's ask reaches a person as an ordinary ask with the hook named", async () => {
    const { state, events, port, ranAt } = await run("ask");
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    expect(port.asked).toHaveLength(1);
    expect(port.asked[0]!.kind).toBe("permission");
    expect(port.asked[0]!.options.map((o) => o.id)).toEqual(["allow", "deny"]);
    expect(port.asked[0]!.context.hook).toEqual({ hooks: [{ ...GUARD, decision: "ask" }] });
    expect(permissions(events)[0]).toMatchObject({
      decision: "ask:allow_once",
      rule: { basis: "rule", hooks: [{ ...GUARD, decision: "ask" }] },
    });
    // hook.ran was recorded before the ask was put to the person.
    expect(ranAt).toEqual(["0"]);
    const types = events.map((e) => e.type);
    expect(types.indexOf("hook.ran")).toBeLessThan(types.indexOf("human.requested"));
  });

  it("a hook's deny on an allowed write: nothing runs, nobody is asked, the hook is named", async () => {
    const { state, events, port } = await run("deny");
    expect(state.run.status).not.toBe("completed");
    expect(port.asked).toHaveLength(0);
    expect(permissions(events)[0]).toMatchObject({
      decision: "deny:hook",
      rule: { hooks: [{ ...GUARD, decision: "deny" }] },
    });
    expect(events.find((e) => e.type === "hook.ran")?.payload).toMatchObject({ ...GUARD, decision: "deny" });
  });

  it("coverage: required refuses a session on a route that cannot show the hook every call", async () => {
    const { state, port } = await run("deny", { coverage: "required" });
    expect(state.run.status).toBe("failed");
    expect(JSON.stringify(state.run.error)).toContain("daemon/guard");
    expect(JSON.stringify(state.run.error)).toContain("coverage: required");
    expect(port.asked).toHaveLength(0);
  });

  it.each(["claude-agent-sdk", "codex-app-server"] as const)(
    "coverage: required does not admit a %s session that has a class of call no hook is shown",
    async (driver) => {
      const { state, port, opened, events } = await run("deny", { coverage: "required" }, driver);
      expect(opened).toBe(0);
      expect(state.run.status).toBe("failed");
      const error = JSON.stringify(state.run.error);
      expect(error).toContain("daemon/guard");
      expect(error).toContain("coverage: required");
      // The excluded classes this configuration has, by name.
      for (const excluded of ["state-only", "user-question", "orrery-tools"]) expect(error).toContain(excluded);
      expect(port.asked).toHaveLength(0);
      expect(events.some((e) => e.type === "hook.ran")).toBe(false);
    },
  );
});
