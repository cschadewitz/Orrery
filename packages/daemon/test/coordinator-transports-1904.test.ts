/**
 * The coordinator's tool transports side by side (#1904, C5.1; incubating flag `coordinator`): the
 * same gateway checks run on each in-process transport the daemon has, over the real daemon, guard
 * and gateway. Stand-in models only: the scripted coordinator agent (`@orrery/testing`) behind the
 * in-process `LocalMcpServer`, and the Claude Agent SDK route with its stand-in for Claude Code
 * behind the in-process SDK server. Synthetic credentials only.
 *
 * Each transport must show, for the same gateway:
 * - the tools its agent is offered are the gateway's, with the same names, texts and schemas as
 *   the wire `coordinator.tools.list` answers (the list the stdio host serves, #1855);
 * - no credential reaches the agent: nothing in its open, its environment or its arguments, and no
 *   session token exists that the wire `coordinator.tools.call` would answer;
 * - a changing tool answers `waiting`, and only the owner's approval makes the call, once, as the
 *   owner, with `via`;
 * - a call that arrives once its turn has ended, or once its session has closed, is refused before
 *   the gateway and leaves nothing behind.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  openClaudeSdkSession,
  type AgentSession,
  type LocalMcpServer,
  type OpenSessionOptions,
} from "@orrery/agents";
import { AgentSpecSchema } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import { CoordinatorActionsListResultSchema, CoordinatorThreadResultSchema } from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { COORDINATOR_MCP_SERVER } from "../src/coordinator/index.js";
import { fixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "coordinator-stand-in" });
const CANCEL = { runId: "run-gate", reason: "stale" };

/** One call the agent makes in each turn, and what it does once a turn has ended. */
interface Play {
  call: { name: string; arguments: Record<string, unknown> };
  /** Call this once each turn has ended, outside any turn (the SDK stand-in only: Claude Code's side). */
  late?: { name: string; arguments: Record<string, unknown> };
}

/** What a transport opened, as the test sees it. */
interface Opened {
  /** The session's open: everything the transport handed the route. */
  options: OpenSessionOptions;
  /** The tools the agent was shown (name, description, schema), as it saw them. */
  shown(): Promise<{ name: string; description?: string; inputSchema: unknown }[]>;
  /** What reached the agent's process (environment, arguments), or undefined for an in-process agent. */
  launched(): Promise<{ env: Record<string, string>; argv: string[] } | undefined>;
  /** The late call's answer, as the agent saw it. */
  late?(): Promise<{ isError?: boolean; content?: { text: string }[] } | undefined>;
}

interface Transport {
  name: string;
  /** Skipped where the route does not run. */
  runs: boolean;
  factory(play: Play): Promise<{ factory: (o: OpenSessionOptions) => Promise<AgentSession>; opened: () => Opened }>;
}

const serverOf = (o: OpenSessionOptions): LocalMcpServer => {
  const server = o.localMcpServers?.find((s) => s.name === COORDINATOR_MCP_SERVER);
  expect(server).toBeDefined();
  return server!;
};

const scripted: Transport = {
  name: "in-process LocalMcpServer (scripted agent)",
  runs: true,
  async factory(play) {
    const steps: ScriptedCoordinatorStep[] = [
      { call: play.call.name, arguments: play.call.arguments },
      { say: "Done." },
    ];
    let last: OpenSessionOptions | undefined;
    const inner = scriptedCoordinatorFactory({ turns: [steps, steps] });
    return {
      factory: (o) => {
        last = o;
        return inner(o);
      },
      opened: () => ({
        options: last!,
        shown: async () => serverOf(last!).tools.map((t) => ({ ...t })),
        launched: async () => undefined,
      }),
    };
  },
};

const claudeSdk: Transport = {
  name: "in-process SDK server (Claude Agent SDK route, stand-in Claude Code)",
  runs: process.platform !== "win32",
  async factory(play) {
    const standIn = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));
    const bin = await mkdtemp(join(tmpdir(), "orrery-coordinator-transport-"));
    closers.push(() => rm(bin, { recursive: true, force: true }));
    const claude = join(bin, "claude");
    const log = join(bin, "log.jsonl");
    await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${standIn}" "$@"\n`);
    await chmod(claude, 0o755);
    const lines = async () =>
      (await readFile(log, "utf8").catch(() => ""))
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as Record<string, unknown>);
    let last: OpenSessionOptions | undefined;
    const factory = (o: OpenSessionOptions) => {
      last = o;
      return openClaudeSdkSession({
        agent: o.agent,
        hostId: o.host.id,
        cwd: o.cwd,
        preflight: {
          executable: claude,
          env: {
            PATH: process.env.PATH ?? "",
            STAND_IN_LOG: log,
            STAND_IN_INIT_SDK: "1",
            STAND_IN_SCRIPT: `mcpcall ${JSON.stringify({ server: COORDINATOR_MCP_SERVER, ...play.call })}`,
            ...(play.late
              ? { STAND_IN_LATE_CALL: JSON.stringify({ server: COORDINATOR_MCP_SERVER, ...play.late }) }
              : {}),
          },
        },
        ...(o.ownTools === "none" ? { toolOnly: { servers: o.localMcpServers ?? [] } } : {}),
        ...(o.askPermission ? { askPermission: o.askPermission } : {}),
        ...(o.onSessionContinuity ? { onSessionContinuity: o.onSessionContinuity } : {}),
        startupTimeoutMs: 10_000,
        exitGraceMs: 1_000,
      });
    };
    return {
      factory,
      opened: () => ({
        options: last!,
        shown: async () => {
          const listed = (await lines()).find(
            (l) => (l.sdkTools as { server?: string } | undefined)?.server === COORDINATOR_MCP_SERVER,
          );
          return (listed!.sdkTools as { tools: { name: string; description?: string; inputSchema: unknown }[] }).tools;
        },
        launched: async () => {
          const start = (await lines()).find((l) => l.argv) as { argv: string[]; env: Record<string, string> };
          return { env: start.env, argv: start.argv };
        },
        late: async () => {
          const late = (await lines()).find((l) => "late" in l)?.late as
            { result?: { isError?: boolean; content?: { text: string }[] } } | undefined;
          return late?.result;
        },
      }),
    };
  },
};

async function setup(transport: Transport, play: Play) {
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  const workspaceId = randomUUID();
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const { factory, opened } = await transport.factory(play);
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal: new InMemoryCoordinatorJournal(),
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${owner}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const thread = async () =>
    CoordinatorThreadResultSchema.parse((await call("coordinator.threads.get", { threadId })).result).thread;
  const threadId = ((await call("coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const turn = async (text = "Go on.") => {
    const sent = await call("coordinator.send", { threadId, text });
    expect(sent.ok).toBe(true);
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 10_000 });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const cancelled = async () => (await f.stores.events.read("run-gate")).filter((e) => e.type === "run.cancelled");
  return { call, thread, threadId, turn, actions, cancelled, opened, owner };
}

/** The part of a tool a transport carries: what the model is told. */
const carried = (t: { name: string; description?: string | undefined; inputSchema: unknown }) => ({
  name: t.name,
  description: t.description,
  inputSchema: t.inputSchema,
});

const listRuns: Play = { call: { name: "list_runs", arguments: { limit: 5 } } };
const cancelRun: Play = { call: { name: "cancel_run", arguments: CANCEL } };

/** The tools each transport showed its agent, by transport, for the parity check across them. */
const shownBy = new Map<string, unknown>();

for (const transport of [scripted, claudeSdk])
  describe.runIf(transport.runs)(`coordinator tools over the ${transport.name} (#1904)`, () => {
    it("offers exactly the gateway's tools, as the wire list names, describes and types them", async () => {
      const s = await setup(transport, listRuns);
      await s.turn();
      const wire = (await s.call("coordinator.tools.list", { threadId: s.threadId })).result!.tools as {
        name: string;
        description?: string;
        inputSchema: unknown;
      }[];
      expect(wire.length).toBeGreaterThan(0);
      const shown = await s.opened().shown();
      expect(shown.map(carried)).toEqual(wire.map(carried));
      shownBy.set(transport.name, shown.map(carried));
      // Its read ran through the gateway, as the owner.
      expect((await s.thread()).toolCalls).toEqual([
        expect.objectContaining({ tool: "list_runs", result: expect.objectContaining({ outcome: "ok" }) }),
      ]);
    });

    it("puts no credential in the agent's open, environment or arguments, and issues none", async () => {
      const s = await setup(transport, listRuns);
      await s.turn();
      const opened = s.opened();
      // The open carries the tools in process and nothing to start or authenticate.
      expect(opened.options.agent.mcpServers).toEqual([]);
      expect(opened.options.localMcpServers?.map((m) => m.name)).toEqual([COORDINATOR_MCP_SERVER]);
      expect(opened.options).not.toHaveProperty("env");
      const secret = s.owner.split(".").at(-1)!;
      expect(JSON.stringify(opened.options)).not.toContain(secret);
      const launched = await opened.launched();
      if (launched) {
        // Only the launch's marker (#1954), a random name on Linux that opens nothing.
        expect(Object.keys(launched.env).filter((k) => /ORRERY|TOKEN|CREDENTIAL|SECRET/i.test(k))).toEqual(
          process.platform === "linux" ? ["ORRERY_CLAUDE_SDK_LAUNCH"] : [],
        );
        expect(JSON.stringify(launched)).not.toContain(secret);
      }
      // No session credential exists: the wire door a stdio host would use answers nobody.
      const viaWire = await s.call("coordinator.tools.call", {
        threadId: s.threadId,
        turnId: "turn_1",
        callId: "call_wire",
        tool: "list_runs",
        arguments: {},
      });
      expect(viaWire.ok).toBe(false);
      expect(viaWire.error?.details?.reason).toBe("session-credential-required");
    });

    it("answers a changing tool waiting; only the owner's approval makes it, once, with via", async () => {
      const s = await setup(transport, cancelRun);
      await s.turn("Cancel run-gate.");
      const [action] = await s.actions();
      expect(action).toMatchObject({ status: "proposed", tool: "cancel_run", args: CANCEL });
      expect((await s.thread()).toolCalls).toEqual([
        expect.objectContaining({ tool: "cancel_run", result: expect.objectContaining({ outcome: "waiting" }) }),
      ]);
      expect(await s.cancelled()).toEqual([]);
      const approved = await s.call("coordinator.actions.decide", {
        threadId: s.threadId,
        actionId: action!.id,
        decision: "approve",
        argsDigest: action!.argsDigest,
      });
      expect(approved.result?.action).toMatchObject({ status: "executed", outcome: "ok", decidedBy: "laptop" });
      const events = await s.cancelled();
      expect(events).toHaveLength(1);
      expect(events[0]!.payload).toMatchObject({
        actor: { principalId: "laptop", via: { coordinator: s.threadId, action: action!.id } },
      });
    });

    it("refuses a call once its turn has ended and once its session has closed, leaving nothing", async () => {
      const s = await setup(transport, { ...listRuns, late: { name: "cancel_run", arguments: CANCEL } });
      await s.turn();
      const opened = s.opened();
      if (opened.late) {
        // Claude Code's side: a call it sends with no turn running is refused in process.
        await vi.waitFor(async () => expect(await opened.late!()).toBeDefined(), { timeout: 5000 });
        expect(await opened.late()).toMatchObject({
          isError: true,
          content: [expect.objectContaining({ text: expect.stringContaining("only during a live turn") })],
        });
      }
      // The gateway's side: the transport's server called outside any turn.
      const server = serverOf(opened.options);
      const between = await server.call("cancel_run", CANCEL, new AbortController().signal);
      expect(between.isError).toBe(true);
      expect(await s.actions()).toEqual([]);
      // The session closes; its binding is revoked for good.
      expect((await s.call("coordinator.stop", {})).ok).toBe(true);
      await vi.waitFor(async () => expect((await s.thread()).runningTurn).toBeUndefined());
      const closed = await server.call("cancel_run", CANCEL, new AbortController().signal);
      expect(closed.isError).toBe(true);
      expect(await s.actions()).toEqual([]);
      expect(await s.cancelled()).toEqual([]);
      expect((await s.thread()).toolCalls.map((c) => c.tool)).toEqual(["list_runs"]);
    });
  });

describe.runIf(claudeSdk.runs)("coordinator tools across transports (#1904)", () => {
  it("every transport showed its agent the same tools", () => {
    // Runs after the per-transport suites above, which recorded what each one showed.
    expect(shownBy.size).toBe(2);
    const [first, ...rest] = [...shownBy.values()];
    for (const other of rest) expect(other).toEqual(first);
  });
});
