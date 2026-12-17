/**
 * `tool.pre` on a Claude Agent SDK session on an SSH host (#1947; docs/hooks.md "Where hooks run"):
 * the hook runs on the daemon's host, and is shown the call's paths relative to the workspace on the
 * agent's host.
 *
 * The whole route as `orrery serve` builds it, but for the hooks: an orchestrator whose agent is on
 * an SSH host, the session factory `bootstrap` makes (`makeSessionFactory`, the SDK's SSH route,
 * #1130), a real loopback sshd and the real `ssh` client, and `claude` there the SDK stand-in, which
 * makes one tool call. `orrery serve` builds no hook gate yet, so this harness gives the orchestrator
 * a `HookToolGate` from the session's scope, as a daemon would: the agent's host and its working
 * directory there. The hook's runner records each run and denies.
 *
 * Checked: the hook ran in this process (the daemon's), not on the SSH host; its deny reached Claude
 * there; the envelope's paths are relative to the workspace on the SSH host, and one outside it is
 * `<outside>` even with `payload: full`; and no absolute path of that host, its address or its user
 * is in the envelope or the hook's environment.
 *
 * Both ends are on this machine, so "the daemon's host" is told apart by process: the SDK, the
 * permission bridge and the gate are in this process, and only `claude` runs under sshd. Skipped
 * without `/usr/sbin/sshd`, unless ORRERY_REQUIRE_SSHD=1 (the hooks acceptance workflow sets it).
 */
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, hookProcessSlots, type HookCommandRequest, type HookCommandResult } from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  parseOrreryConfig,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type DeclaredHook,
  type OrreryEvent,
} from "@orrery/core";
import { HookToolGate, LocalWorkspaceProvider, Orchestrator, type ToolHookSessionScope } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { loopbackSshd, type LoopbackSshd } from "@orrery/testing/two-daemons";
import { makeSessionFactory } from "../src/bootstrap.js";

const STAND_IN = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

let sshd: LoopbackSshd | undefined;
let base: string;
beforeAll(async () => {
  sshd = await loopbackSshd({ commands: true });
  base = realpathSync(await mkdtemp(join(tmpdir(), "orrery-1947-ssh-")));
}, 60_000);
afterAll(async () => {
  await sshd?.close();
  if (base) await rm(base, { recursive: true, force: true });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  vi.stubEnv("ORRERY_EXPERIMENTAL", "claude-agent-sdk");
});
afterEach(() => vi.unstubAllEnvs());

const WORKFLOW = `
id: ssh-flow
name: ssh flow
start: s
nodes:
  s: { type: start }
  look:
    type: agent
    agent: { id: claude-box }
    prompt: look
  done: { type: end, outcome: success }
edges:
  - { from: s, to: look }
  - { from: look, to: done }
`;

interface Ran {
  pid: number;
  request: HookCommandRequest;
  envelope: { payload: { paths: string[]; tool: string; title: { text: string } }; step?: { hostId?: string } };
  text: string;
}

const denied: HookCommandResult = {
  outcome: "blocked",
  decision: "deny",
  exitCode: 2,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 1,
};

/** One run of the workflow: the agent on the SSH host reads `path`; the hook denies it. */
async function run(path: (remoteWorkspace: string) => string) {
  const dir = await mkdtemp(join(base, "run-"));
  // The workspace the agent works in on the SSH host, and Orrery's own on this host: two places.
  const remoteWorkspace = join(dir, "remote-ws");
  const daemonWorkspace = join(dir, "daemon-ws");
  const configDir = join(dir, "config");
  await mkdir(join(remoteWorkspace, "src"), { recursive: true });
  await mkdir(daemonWorkspace, { recursive: true });
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await writeFile(join(configDir, "hooks", "guard.sh"), "#!/bin/sh\n");
  const pinned = join(dir, "pinned-guard");
  await writeFile(pinned, "#!/bin/sh\n");
  const claude = join(dir, "claude");
  await writeFile(
    claude,
    `#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.340 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then echo '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}'; exit 0; fi
exec "${process.execPath}" "${STAND_IN}" "$@"
`,
  );
  await chmod(claude, 0o755);
  const script = `call ${JSON.stringify({ name: "Read", input: { file_path: path(remoteWorkspace) }, cwd: remoteWorkspace })}`;
  const config = parseOrreryConfig({
    hosts: [
      { id: "local", type: "local" },
      { id: "box", type: "ssh", host: "127.0.0.1", user: sshd!.user, sshArgs: sshd!.sshArgs.slice(0, -1) },
    ],
    agents: [
      {
        id: "claude-box",
        driver: "claude-agent-sdk",
        command: claude,
        hostId: "box",
        env: { STAND_IN_SCRIPT: script },
      },
    ],
  });
  const guard: DeclaredHook = {
    origin: { scope: "daemon" },
    sourceId: "daemon",
    ref: hookRef({ scope: "daemon" }, "guard"),
    definition: HookDefinitionSchema.parse({
      id: "guard",
      event: "tool.pre",
      payload: "full",
      command: { program: "${ORRERY_HOOKS_DIR}/guard.sh" },
    }),
  };
  const ran: Ran[] = [];
  const scopes: Omit<ToolHookSessionScope, "rc" | "agent" | "step">[] = [];
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    logger: silentLogger,
    agents: AgentRegistry.fromConfig(config),
    workflows: new WorkflowRegistry().register(parseWorkflow(WORKFLOW)),
    templates: new TemplateRegistry(),
    // The run's workspace is the one on the SSH host: the session's working directory there.
    workspaceProvider: new LocalWorkspaceProvider(remoteWorkspace),
    sessionFactory: makeSessionFactory({ configDir, storeDir: ".orrery" }),
    toolHooks: ({ rc, step, hostId, hostType, cwd }) => {
      scopes.push({ hostId, hostType, cwd });
      return new HookToolGate({
        hooks: [guard],
        variables: hookCommandVariables(configDir, "posix"),
        context: () => {
          const s = step();
          return {
            run: { id: rc.id, rootRunId: rc.id, workflowId: "ssh-flow", workflowVersion: "1" },
            step: { id: s.id, nodeId: s.nodeId, nodeType: "agent", attempt: s.attempt, agentId: "claude-box", hostId },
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
        writableRoots: async () => [{ source: "workspace.root", path: daemonWorkspace }],
        daemon: { instanceId: "daemon-1947", workspaceId: "ws-1947", orreryVersion: "0.0.0-test", protocol: "2.135" },
        workspaceRoot: daemonWorkspace,
        // What a daemon gives a session on another host: the agent works in `cwd` there.
        ...(hostType === "local" ? {} : { agentHost: { kind: "remote" as const, workspaceRoot: cwd } }),
        slots: hookProcessSlots(2),
        runner: async (request: HookCommandRequest) => {
          const text = Buffer.from(request.envelope).toString("utf8");
          ran.push({ pid: process.pid, request, envelope: JSON.parse(text) as Ran["envelope"], text });
          return denied;
        },
        ran: async (_runId, payload) => {
          await rc.emit({ type: "hook.ran", payload });
        },
      });
    },
  });
  const state = await orchestrator.startAndRun({ workflowId: "ssh-flow" });
  const events: OrreryEvent[] = await orchestrator.events(state.run.id);
  return { ran, scopes, events, remoteWorkspace, daemonWorkspace };
}

describe("tool.pre on a Claude Agent SDK session on an SSH host (#1947)", () => {
  it("runs the hook on the daemon's host, with paths relative to the workspace on the SSH host", async (context) => {
    if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
    const { ran, scopes, events, remoteWorkspace } = await run((ws) => join(ws, "src", "a.ts"));
    // The session's scope names the SSH host and the working directory there.
    expect(scopes).toEqual([{ hostId: "box", hostType: "ssh", cwd: remoteWorkspace }]);
    // Asked once, in this process: the daemon's, where the SDK and the permission bridge run.
    expect(ran).toHaveLength(1);
    expect(ran[0]!.pid).toBe(process.pid);
    expect(ran[0]!.request.event).toBe("tool.pre");
    expect(ran[0]!.envelope.payload).toMatchObject({ tool: "Read", paths: ["src/a.ts"] });
    expect(ran[0]!.envelope.step?.hostId).toBe("box");
    // No workspace directory of this host's is claimed for an agent that is not on it.
    expect(ran[0]!.request.run).not.toHaveProperty("workspaceDir");
    for (const leak of [remoteWorkspace, "127.0.0.1", `${sshd.user}@`]) expect(ran[0]!.text).not.toContain(leak);
    // The hook's deny reached Claude on the SSH host, naming the hook.
    const permission = events.find((e) => e.type === "agent.permission")?.payload as {
      decision: string;
      rule?: { hooks?: unknown };
    };
    expect(permission.decision).toBe("gate:deny:hook");
    expect(permission.rule?.hooks).toEqual([{ hookRef: "daemon/guard", hookId: "guard", decision: "deny" }]);
    expect(events.find((e) => e.type === "hook.ran")?.payload).toMatchObject({ hookId: "guard", decision: "deny" });
  }, 90_000);

  it("shows a path outside the SSH host's workspace as <outside>, even to a payload: full hook", async (context) => {
    if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
    const outside = join(base, "elsewhere-on-the-host", "notes.txt");
    const { ran } = await run(() => outside);
    expect(ran).toHaveLength(1);
    expect(ran[0]!.envelope.payload.paths).toEqual(["<outside>"]);
    // The call's title names its path as the paths do.
    expect(ran[0]!.envelope).toMatchObject({ payload: { title: { text: "Read <outside>" } } });
    expect(ran[0]!.text).not.toContain(outside);
    expect(ran[0]!.text).not.toContain(base);
  }, 90_000);
});
