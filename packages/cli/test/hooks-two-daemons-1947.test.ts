/**
 * Hooks across two daemons (#1947; docs/hooks.md "Where hooks run", docs/MULTI-MACHINE.md):
 * a step delegated to another daemon runs that daemon's own hooks for the delegated run, and the
 * parent's hooks see the parent's own events. No hook definition crosses the delegation link.
 *
 * - **The remote** is a real `orrery serve` from the two-daemon fixture, with the `hooks` flag on and
 *   hooks declared in its own config and in the workflow it runs for the parent (each holding a
 *   canary). `orrery serve` constructs no dispatcher yet (docs/hooks.md), so this harness constructs
 *   the remote's: over the remote's own durable store, with the hooks of the remote's own config
 *   file and workflow, and the remote's identity. It reads nothing the parent sent.
 * - **The parent** is an orchestrator in this process with its own store, lifecycle bus and
 *   dispatcher, whose step's agent is `type: orrery-daemon`. Its session to the remote goes through a
 *   TCP proxy here that keeps every byte in both directions: the wire capture of the link.
 *
 * Checked: the parent's `run.finished` hook runs exactly once, for the parent's run, under the
 * parent's identity; the remote's `step.finished` hook runs exactly once, for the remote run's one
 * agent step, under the remote's identity; neither daemon's hook runs for the other's events; and no
 * canary from any hook definition (the parent's, the remote's config's, the remote workflow's) is in
 * any captured frame or any envelope, while the capture does hold the link's own traffic.
 *
 * Needs `pnpm run build` (the remote is the compiled CLI); CI builds before it tests.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { connect, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  daemonHooks,
  HookDefinitionSchema,
  hookCommandVariables,
  hookRef,
  parseOrreryConfig,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  workflowHooks,
  type DeclaredHook,
  type OrreryEvent,
} from "@orrery/core";
import {
  AgentRegistry,
  hookProcessSlots,
  LocalHost,
  type HookCommandRequest,
  type HookCommandResult,
} from "@orrery/agents";
import { DelegationReceipts, openDaemonSession, type DelegationTransport } from "@orrery/daemon";
import {
  HookDispatcher,
  LifecycleBus,
  LocalWorkspaceProvider,
  Orchestrator,
  replayLifecycle,
  type HookEventScope,
  type RawLifecycleEvent,
} from "@orrery/engine";
import { fileStores, InMemoryEventStore, memoryStores, openHookJournal, type HookTrustCheck } from "@orrery/store";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");

/** One canary per place a hook definition lives. None may cross the link or reach an envelope. */
const CANARY = {
  parent: "parent-hook-canary-5e1c0a",
  remoteConfig: "remote-config-hook-canary-91d4b7",
  remoteWorkflow: "remote-workflow-hook-canary-0f2e6c",
  remoteNode: "remote-node-hook-canary-c7a813",
} as const;
/** In the task the parent sends: shows the capture holds the link's content. */
const TASK_MARKER = "delegated-task-marker-1947";

const dirs: string[] = [];
const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

afterAll(async () => {
  vi.unstubAllEnvs();
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

/** The remote's workflow: one agent step, with workflow- and node-level hooks holding canaries. */
const remoteWorkflow = (program: string) => `
id: remote-task
name: remote task
capabilities: { hooks: true }
hooks:
  - id: remote-workflow-hook
    event: run.started
    enabled: false
    command: { program: "${program}", args: ["${CANARY.remoteWorkflow}"] }
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "{{ vars.prompt }}"
    produces:
      - { kind: report, name: report, path: "out/report.md" }
    hooks:
      - id: remote-node-hook
        event: step.started
        enabled: false
        command: { program: "${program}", args: ["${CANARY.remoteNode}"] }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

const PARENT_WORKFLOW = `
id: parent-flow
name: parent flow
start: s
nodes:
  s: { type: start }
  hand:
    type: agent
    agent: { id: remote }
    prompt: "Write the report: ${TASK_MARKER}"
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end, outcome: success }
edges:
  - { from: s, to: hand }
  - { from: hand, to: done }
`;

/**
 * The remote's hook program: outside its workspace (the store's directory, which agents can write),
 * as the remote's own validation requires.
 */
async function startRemote(program: string): Promise<TestDaemon> {
  const wf = await mkdtemp(join(tmpdir(), "orrery-1947-remote-wf-"));
  dirs.push(wf);
  await writeFile(join(wf, "remote-task.yaml"), remoteWorkflow(program));
  const playbook = { kinds: { report: [{ data: { status: "done" }, body: "Remote report for: {prompt}" }] } };
  const agent = {
    id: "scripted",
    command: process.execPath,
    args: [SCRIPTED],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
    permissions: { default: "allow" },
  };
  return startTestDaemon({
    name: "remote-1947",
    env: { ORRERY_EXPERIMENTAL: "hooks" },
    config: JSON.stringify({
      version: 3,
      workflows: [join(wf, "*.yaml")],
      templates: [],
      agents: [agent],
      hooks: {
        list: [
          {
            id: "remote-step-finished",
            event: "step.finished",
            // The delegated work's own step: start and end nodes finish too.
            match: { workflow: "remote-task", node: "work" },
            command: { program, args: [CANARY.remoteConfig] },
          },
        ],
      },
    }),
  });
}

/** A credential the remote issues for the parent, with `orrery auth issue` there. */
function issueCredential(remote: TestDaemon, principal: string): string {
  const out = spawnSync(process.execPath, [CLI_ENTRY, "auth", "issue", principal, "--preset", "client", "--json"], {
    cwd: remote.dir,
    encoding: "utf8",
    env: { PATH: process.env.PATH ?? "", HOME: join(remote.dir, "..", "home"), ORRERY_EXPERIMENTAL: "hooks" },
  });
  if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as { token: string }).token;
}

/** A TCP proxy in front of the remote that keeps every byte of every stream, both ways. */
async function capturingProxy(port: number) {
  const frames: { stream: number; direction: "to-remote" | "to-parent"; bytes: Buffer }[] = [];
  const live = new Set<Socket>();
  let streams = 0;
  const server: Server = createServer((client) => {
    const stream = streams++;
    live.add(client);
    const upstream = connect(port, "127.0.0.1");
    client.on("data", (bytes: Buffer) => {
      frames.push({ stream, direction: "to-remote", bytes });
      upstream.write(bytes);
    });
    upstream.on("data", (bytes: Buffer) => {
      frames.push({ stream, direction: "to-parent", bytes });
      client.write(bytes);
    });
    upstream.on("close", () => client.destroy());
    upstream.on("error", () => client.destroy());
    client.on("close", () => {
      live.delete(client);
      upstream.destroy();
    });
    client.on("error", () => upstream.destroy());
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const at = (server.address() as { port: number }).port;
  const transport: DelegationTransport = {
    connect: () => connect(at, "127.0.0.1"),
    failed: () => undefined,
    close: async () => undefined,
  };
  return {
    frames,
    transport,
    /** Everything the link carried, as text, each direction's frames joined in order. */
    text: () => frames.map((f) => f.bytes.toString("utf8")).join("\n"),
    close: async () => {
      for (const socket of live) socket.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

interface Fired {
  daemon: "parent" | "remote";
  hookId: string;
  event: string;
  runId: string | undefined;
  stepRunId: string | undefined;
  instanceId: string;
  envelope: string;
}

const verified: HookCommandResult = {
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 1,
};

/** A runner that records each hook it is asked to run, and on which daemon's dispatcher. */
function recordingRunner(daemon: Fired["daemon"], fired: Fired[]) {
  return async (request: HookCommandRequest): Promise<HookCommandResult> => {
    const envelope = Buffer.from(request.envelope).toString("utf8");
    const parsed = JSON.parse(envelope) as {
      run?: { id: string };
      step?: { id: string };
      daemon: { instanceId: string };
    };
    fired.push({
      daemon,
      hookId: request.hookId,
      event: request.event,
      runId: parsed.run?.id,
      stepRunId: parsed.step?.id,
      instanceId: parsed.daemon.instanceId,
      envelope,
    });
    return verified;
  };
}

/** Trusts every hook, running the pinned copy at `pinned`. */
const trustAll = (pinned: string) => ({
  check: async (h: DeclaredHook): Promise<HookTrustCheck> => ({
    trusted: true,
    ref: h.ref,
    trustHash: sha("trust"),
    program: pinned,
    programDigest: sha("program"),
  }),
});

const identity = (instanceId: string, workspaceId: string) => ({
  instanceId,
  workspaceId,
  orreryVersion: "0.0.0-test",
  protocol: "2.135",
});

/** The run and step context of `event`, from the run log it came from. */
function contextFrom(log: readonly OrreryEvent[], event: RawLifecycleEvent, workflowId: string): HookEventScope["run"] {
  const ids = event as { runId?: string; stepRunId?: string };
  if (ids.runId === undefined) return undefined;
  const scheduled = log.find(
    (e) => e.type === "step.scheduled" && (e.payload as { stepRunId?: string }).stepRunId === ids.stepRunId,
  )?.payload as { stepRunId: string; nodeId: string; attempt?: number } | undefined;
  return {
    run: { id: ids.runId, rootRunId: ids.runId, workflowId, workflowVersion: "1" },
    ...(ids.stepRunId !== undefined
      ? {
          step: {
            id: ids.stepRunId,
            nodeId: scheduled?.nodeId ?? "step",
            nodeType: "agent",
            attempt: scheduled?.attempt ?? 1,
          },
        }
      : {}),
    secrets: { redactSecrets: <T>(value: T): T => value },
  };
}

describe("hooks across two daemons (#1947)", () => {
  let remote: TestDaemon;
  let token: string;
  let base: string;
  let remoteProgram: string;

  beforeAll(async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    base = await realpath(await mkdtemp(join(tmpdir(), "orrery-1947-")));
    dirs.push(base);
    await mkdir(join(base, "remote-hooks"));
    remoteProgram = join(base, "remote-hooks", "notify.sh");
    await writeFile(remoteProgram, "#!/bin/sh\ncat > /dev/null\n", { mode: 0o755 });
    remote = await startRemote(remoteProgram);
    token = issueCredential(remote, "parent-1947");
  }, 60_000);
  afterAll(async () => {
    await remote?.close();
  });

  it("each daemon's own hook fires once on that daemon, and no hook definition crosses the link", async () => {
    const proxy = await capturingProxy(remote.port);
    try {
      // ---- the parent: its own store, bus and dispatcher, and its own hook ----
      const work = join(base, "parent-work");
      const configDir = join(base, "parent-config");
      await mkdir(join(configDir, "hooks"), { recursive: true });
      await mkdir(work, { recursive: true });
      await writeFile(join(configDir, "hooks", "notify.sh"), "#!/bin/sh\ncat > /dev/null\n");
      const pinned = join(base, "pinned-notify");
      await writeFile(pinned, "#!/bin/sh\ncat > /dev/null\n");
      const parentHook: DeclaredHook = {
        origin: { scope: "daemon" },
        sourceId: "daemon",
        ref: hookRef({ scope: "daemon" }, "parent-run-finished"),
        definition: HookDefinitionSchema.parse({
          id: "parent-run-finished",
          event: "run.finished",
          command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", args: [CANARY.parent] },
        }),
      };
      const discovery = (await remote.call("operator.discover", {}, token)) as {
        ok: true;
        result: { principalId: string; target: { workspaceId: string } };
      };
      expect(discovery.ok).toBe(true);
      const remoteAgent = AgentSpecSchema.parse({
        id: "remote",
        type: "orrery-daemon",
        profile: "direct",
        workflow: "remote-task",
      });
      const receipts = new DelegationReceipts(join(base, "receipts"));
      const stores = memoryStores();
      const orchestrator = new Orchestrator({
        stores,
        agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(remoteAgent),
        workflows: new WorkflowRegistry().register(parseWorkflow(PARENT_WORKFLOW)),
        templates: new TemplateRegistry(),
        workspaceProvider: new LocalWorkspaceProvider(work),
        logger: silentLogger,
        sessionFactory: (open) =>
          openDaemonSession({
            agent: open.agent,
            host: open.host,
            cwd: open.cwd,
            profile: "direct",
            remoteName: "direct",
            transport: proxy.transport,
            token,
            receipts,
            pollMs: 100,
            // The parent asks the remote for the workflow, so its view crosses the link too.
            requireWorkflow: true,
            binding: {
              principalId: discovery.result.principalId,
              workspaceId: discovery.result.target.workspaceId,
              credentialId: token.split(".")[1]!,
              workflowId: "remote-task",
              configGeneration: "generation-1",
              enrollment: "enrollment-1",
              target: "target-1",
            },
          }),
      });
      const fired: Fired[] = [];
      const parentBus = new LifecycleBus({ events: stores.events }).start();
      const parentDispatcher = new HookDispatcher({
        journal: openHookJournal(join(base, "parent-store")),
        trust: trustAll(pinned),
        scope: async (event) => {
          const runId = (event as { runId?: string }).runId;
          const log = runId ? await stores.events.read(runId) : [];
          return {
            hooks: [parentHook],
            variables: hookCommandVariables(configDir, "posix"),
            run: contextFrom(log, event, "parent-flow"),
          };
        },
        writableRoots: async () => [{ source: "workspace.root", path: work }],
        replay: (l) => parentBus.replay(l),
        daemon: identity("parent-instance", "parent-workspace"),
        workspaceRoot: work,
        bootId: "parent-boot",
        slots: hookProcessSlots(2),
        runner: recordingRunner("parent", fired),
      });
      parentBus.subscribe(parentDispatcher.consumer());

      const state = await orchestrator.startAndRun({ workflowId: "parent-flow" });
      expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
      await parentBus.settled();
      await parentDispatcher.settled();
      const parentRunId = state.run.id;

      // ---- the remote: its run, read from its own store, and its own hooks ----
      const remoteRuns = (
        (await remote.call("runs.list", {})) as { ok: true; result: { runs: { id: string; workflowId: string }[] } }
      ).result.runs.filter((r) => r.workflowId === "remote-task");
      expect(remoteRuns).toHaveLength(1);
      const remoteRunId = remoteRuns[0]!.id;
      const remoteConfig = parseOrreryConfig(
        JSON.parse(await readFile(join(remote.dir, "orrery.config.yaml"), "utf8")),
      );
      const remoteDefinition = parseWorkflow(remoteWorkflow(remoteProgram));
      const remoteHooks = [...daemonHooks(remoteConfig), ...workflowHooks(remoteDefinition)];
      // Every definition the remote holds carries a canary: the check below covers all of them.
      expect(remoteHooks.map((h) => h.definition.command?.args)).toEqual([
        [CANARY.remoteConfig],
        [CANARY.remoteWorkflow],
        [CANARY.remoteNode],
      ]);
      const remoteStores = fileStores(join(remote.dir, remoteConfig.storeDir));
      const remoteLog = await remoteStores.events.read(remoteRunId);
      expect(remoteLog.some((e) => e.type === "run.completed")).toBe(true);
      const remoteEvents = new InMemoryEventStore();
      const remoteDispatcher = new HookDispatcher({
        journal: openHookJournal(join(base, "remote-hook-journal")),
        trust: trustAll(pinned),
        scope: async (event) => ({
          hooks: remoteHooks,
          variables: hookCommandVariables(remote.dir, "posix"),
          run: contextFrom(remoteLog, event, "remote-task"),
        }),
        writableRoots: async () => [{ source: "workspace.root", path: remote.dir }],
        replay: (l) => replayLifecycle({ events: l.key === remoteRunId ? remoteStores.events : remoteEvents }, l),
        daemon: identity("remote-instance", discovery.result.target.workspaceId),
        workspaceRoot: remote.dir,
        bootId: "remote-boot",
        slots: hookProcessSlots(2),
        runner: recordingRunner("remote", fired),
      });
      await remoteDispatcher.recover({ logs: [{ source: "run", key: remoteRunId }] });
      await remoteDispatcher.settled();
      await parentDispatcher.close();
      await remoteDispatcher.close();

      // ---- each hook fired exactly once, on its own daemon, for that daemon's own events ----
      const remoteSteps = remoteLog
        .filter((e) => e.type === "step.completed")
        .map((e) => (e.payload as { stepRunId: string }).stepRunId);
      const agentStep = remoteLog.find(
        (e) => e.type === "step.scheduled" && (e.payload as { nodeId: string }).nodeId === "work",
      )?.payload as { stepRunId: string };
      expect(remoteSteps).toContain(agentStep.stepRunId);
      const summary = fired.map(({ daemon, hookId, event, runId, instanceId }) => ({
        daemon,
        hookId,
        event,
        runId,
        instanceId,
      }));
      const parentFired = summary.filter((f) => f.daemon === "parent");
      expect(parentFired).toEqual([
        {
          daemon: "parent",
          hookId: "parent-run-finished",
          event: "run.finished",
          runId: parentRunId,
          instanceId: "parent-instance",
        },
      ]);
      expect(summary.filter((f) => f.daemon === "remote")).toEqual([
        {
          daemon: "remote",
          hookId: "remote-step-finished",
          event: "step.finished",
          runId: remoteRunId,
          instanceId: "remote-instance",
        },
      ]);
      expect(fired.find((f) => f.daemon === "remote")?.stepRunId).toBe(agentStep.stepRunId);
      // The remote's disabled workflow and node hooks never ran; nothing ran across daemons.
      expect(fired.some((f) => f.runId === parentRunId && f.daemon === "remote")).toBe(false);
      expect(fired.some((f) => f.runId === remoteRunId && f.daemon === "parent")).toBe(false);

      // ---- the wire capture: the link's traffic, and no hook definition in any of it ----
      const wire = proxy.text();
      expect(proxy.frames.length).toBeGreaterThan(0);
      for (const method of [
        "hello",
        "operator.discover",
        "workflows.get",
        "runs.admit",
        "runs.events",
        "artifacts.get",
      ])
        expect(wire, `the capture holds ${method}`).toContain(`"method":"${method}"`);
      expect(wire).toContain(TASK_MARKER);
      for (const canary of Object.values(CANARY)) {
        expect(wire, `${canary} crossed the link`).not.toContain(canary);
        expect(wire).not.toContain(Buffer.from(canary).toString("base64"));
      }
      // Nor the hooks' ids or the fact of a `hooks:` list: the link carries no definition at all.
      for (const id of ["parent-run-finished", "remote-step-finished", "remote-workflow-hook", "remote-node-hook"])
        expect(wire, `${id} crossed the link`).not.toContain(id);
      // And no envelope carries a definition either.
      for (const f of fired) for (const canary of Object.values(CANARY)) expect(f.envelope).not.toContain(canary);
    } finally {
      await proxy.close();
    }
  }, 120_000);
});
