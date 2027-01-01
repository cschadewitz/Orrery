/**
 * The delegation bridge end to end, through the normal admission and polling route (#376, plan
 * §2.7; experimental flag `peer-collaboration`). Two daemons, one loopback stream between them:
 *
 * - **The remote** is a real `orrery serve` from the two-daemon fixture, with the flag on and a
 *   collaboration group in its own configuration. Its workflow's agent step is a scripted agent
 *   that takes Orrery's peer tools over MCP over ACP and talks to whoever it finds in its group.
 * - **The parent** is an orchestrator in this process with its own peer service over a JSONL
 *   mailbox journal. Its workflow runs two branches in one collaboration group: `lead`, a local
 *   agent driven through the step's own `orrery-peers` server, and `delegate`, whose agent is
 *   `type: orrery-daemon`. The delegated step is admitted with `runs.admit` (stating the
 *   `collaboration` admit field the remote lists) and followed by the delegating session's poll,
 *   which pumps the bridge. Nothing here calls the bridge or either peer service to move a message.
 *
 * Checked: a question crosses from the parent to the remote agent and its answer back; the
 * connection is cut and restored mid-run and the bridge goes on; a message the remote refuses
 * (over its own body limit) comes back to the sender as a `status` message; the delegated run
 * records the admit field; a delegating session that died is recovered (a new `DaemonSession`
 * over the same journal and receipts; not an orchestrator restart), reattaches to the same remote
 * run from its receipt without a second admission, and forwards what was sent while it was down
 * exactly once.
 *
 * Needs `pnpm run build` (the remote is the compiled CLI); CI builds before it tests. No sshd.
 */
import { spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { connect, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  parseOrreryConfig,
  parseWorkflow,
  peerRunScopeId,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentSpec,
  type PeerCaller,
  type PeerCollaborationConfig,
  type PeerService,
} from "@orrery/core";
import {
  AgentRegistry,
  LocalHost,
  type AgentSession,
  type LocalMcpServer,
  type OpenSessionOptions,
  type TurnContext,
} from "@orrery/agents";
import {
  DelegationReceipts,
  openDaemonSession,
  type DelegationTransport,
  type OpenDaemonSessionOptions,
} from "@orrery/daemon";
import { JournalPeerService, LocalWorkspaceProvider, Orchestrator, PeerStepSeam } from "@orrery/engine";
import { fileStores, JsonlMailboxJournal, memoryStores } from "@orrery/store";
import { helloOffer } from "@orrery/protocol";
import { CLI_ENTRY, startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const FLAG = "peer-collaboration";
const GROUP = "team";
/** The parent daemon's workspace: what the remote records as the bridge's origin. */
const PARENT_WS = randomUUID();
/** Over the remote's `collaboration.limits.maxBodyBytes`, under the parent's. */
const OVERSIZED = `please read all of this: ${"x".repeat(2_000)}`;
const dirs: string[] = [];

/** The remote's worker: wait for a question, answer whoever is `lead`, then wait for thanks. */
const WORKER_TURN = [
  { tool: "inbox_wait", arguments: { timeout_ms: 150_000 }, stopOnError: true },
  { tool: "inbox_read", stopOnError: true },
  { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" } },
  { tool: "peers_list", stopOnError: true },
  { tool: "peer_send", arguments: { to: ["{peer:lead}"], body: "the parser test fails" }, stopOnError: true },
  { tool: "inbox_wait", arguments: { timeout_ms: 150_000 }, stopOnError: true },
  { tool: "inbox_read", stopOnError: true },
  { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" } },
];

async function startRemote(promptLog: string, flag: string = FLAG): Promise<TestDaemon> {
  const wf = await mkdtemp(join(tmpdir(), "orrery-376-remote-wf-"));
  dirs.push(wf);
  await writeFile(
    join(wf, "worker-task.yaml"),
    `
id: worker-task
name: worker task
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "{{ vars.prompt }}"
    ${flag ? `collaboration: { group: ${GROUP}, can: [discover, send, receive] }` : ""}
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`,
  );
  const playbook = {
    mcpOverAcp: true,
    mcpTrace: "full",
    turnCalls: [WORKER_TURN],
    kinds: { report: [{ data: { status: "done" }, body: "Remote report for: {prompt}" }] },
  };
  const agent = {
    id: "scripted",
    command: process.execPath,
    args: [SCRIPTED, "--log", promptLog],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
    permissions: { default: "allow" },
  };
  return startTestDaemon({
    name: "remote-376",
    env: { ORRERY_EXPERIMENTAL: flag },
    config: JSON.stringify({
      version: 1,
      workflows: [join(wf, "*.yaml")],
      templates: [],
      agents: [agent],
      // The remote's own ceiling: its group, and a body limit below the parent's.
      ...(flag
        ? { collaboration: { groups: { [GROUP]: { maxParticipants: 8 } }, limits: { maxBodyBytes: 512 } } }
        : {}),
    }),
  });
}

/** A credential the remote issues for the parent, with `peers.use` for the runs it starts. */
function issueCredential(remote: TestDaemon, principal: string): string {
  const out = spawnSync(
    process.execPath,
    [CLI_ENTRY, "auth", "issue", principal, "--preset", "client", "--peers", "--json"],
    {
      cwd: remote.dir,
      encoding: "utf8",
      env: { PATH: process.env.PATH ?? "", HOME: join(remote.dir, "..", "home"), ORRERY_EXPERIMENTAL: FLAG },
    },
  );
  if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
  return (JSON.parse(out.stdout) as { token: string }).token;
}

/** A TCP proxy in front of the remote whose streams the test can cut, and refuse until restored. */
async function cuttableProxy(port: number) {
  const live = new Set<Socket>();
  const state = { down: false, cuts: 0, muted: 0, muteBridge: false };
  const server: Server = createServer((client) => {
    if (state.down) return void client.destroy();
    live.add(client);
    const upstream = connect(port, "127.0.0.1");
    client.on("data", (bytes: Buffer) => {
      // A bridge call the remote never gets, and so never answers; every other call goes through.
      if (state.muteBridge && bytes.includes("peers.bridge.")) return void state.muted++;
      upstream.write(bytes);
    });
    upstream.on("data", (bytes: Buffer) => client.write(bytes));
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
    connect: () => {
      if (state.down) throw new Error("the link is down");
      return connect(at, "127.0.0.1");
    },
    failed: () => undefined,
    close: async () => undefined,
  };
  return {
    state,
    transport,
    /** Drop every open stream and refuse new ones, as a lost network would. */
    cut() {
      state.down = true;
      state.cuts++;
      for (const socket of live) socket.destroy();
    },
    restore() {
      state.down = false;
    },
    close: async () => {
      for (const socket of live) socket.destroy();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Poll `probe` until it answers something, or fail after `ms`. */
async function until<T>(what: string, probe: () => Promise<T | undefined>, ms = 60_000): Promise<T> {
  const deadline = Date.now() + ms;
  for (;;) {
    const found = await probe();
    if (found !== undefined) return found;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

interface ToolMessage {
  message_id: string;
  from: { id: string; label: string };
  kind: string;
  body: string;
}

/** An agent's view of its step's `orrery-peers` server: each tool's JSON answer. */
function peerTools(server: LocalMcpServer, signal: AbortSignal, turnId: string) {
  const call = async (tool: string, args: Record<string, unknown> = {}) => {
    const result = await server.call(tool, args, signal, { turnId });
    const text = result.content.map((c) => ("text" in c ? c.text : "")).join("");
    if (result.isError) throw new Error(`${tool}: ${text}`);
    return JSON.parse(text) as Record<string, unknown>;
  };
  /** Read the inbox until a message `matches`, acknowledging everything read. */
  const receive = (what: string, matches: (m: ToolMessage) => boolean) =>
    until(
      what,
      async () => {
        await call("inbox_wait", { timeout_ms: 1_000 });
        const read = await call("inbox_read");
        const messages = read.messages as ToolMessage[];
        if (messages.length)
          await call("inbox_ack", { message_ids: messages.map((m) => m.message_id), receipt: read.receipt });
        return messages.find(matches);
      },
      120_000,
    );
  return { call, receive };
}

/** A local agent session that answers a turn with `script`, over the tools it was offered. */
function scriptedLocalSession(
  open: OpenSessionOptions,
  script: (tools: ReturnType<typeof peerTools>) => Promise<void>,
): AgentSession {
  const server = open.localMcpServers?.find((s) => s.name === "orrery-peers");
  const id = `sess_${randomUUID()}`;
  return {
    id,
    agentId: open.agent.id,
    hostId: open.host.spec.id,
    cwd: open.cwd,
    acpSessionId: id,
    closed: new Promise<void>(() => {}),
    terminated: Promise.resolve(),
    configOptions: [],
    setConfigOption: async () => [],
    onUpdate: () => () => {},
    cancel: async () => {},
    close: async () => {},
    ...({ servedLocalMcpServers: server ? [server.name] : [] } as object),
    prompt: async (_input, options) => {
      const started = Date.now();
      if (!server) throw new Error("the lead was offered no peer tools");
      await script(peerTools(server, options?.signal ?? new AbortController().signal, randomUUID()));
      return { stopReason: "end_turn" as const, durationMs: Date.now() - started };
    },
  };
}

/** What the remote's scripted worker read from its inbox, in order, from its prompt log. */
async function workerReceived(promptLog: string): Promise<string[]> {
  const lines = (await readFile(promptLog, "utf8").catch(() => "")).split("\n").filter(Boolean);
  const bodies: string[] = [];
  for (const line of lines) {
    const entry = JSON.parse(line) as { mcpCall?: { tool: string; json?: { messages?: ToolMessage[] } } };
    if (entry.mcpCall?.tool !== "inbox_read") continue;
    for (const m of entry.mcpCall.json?.messages ?? []) bodies.push(m.body);
  }
  return bodies;
}

const collaboration: PeerCollaborationConfig = { groups: { [GROUP]: { maxParticipants: 8 } } };

describe("the delegation bridge across two daemons, through admission and polling (#376)", () => {
  let remote: TestDaemon;
  let token: string;
  let base: string;
  let promptLog: string;
  let binding: OpenDaemonSessionOptions["binding"];

  beforeAll(async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", FLAG);
    base = await mkdtemp(join(tmpdir(), "orrery-376-"));
    dirs.push(base);
    promptLog = join(base, "worker-prompts.jsonl");
    remote = await startRemote(promptLog);
    token = issueCredential(remote, "parent-376");
    const discovery = (await remote.call("operator.discover", {}, token)) as {
      ok: true;
      result: { principalId: string; target: { workspaceId: string } };
    };
    binding = {
      principalId: discovery.result.principalId,
      workspaceId: discovery.result.target.workspaceId,
      credentialId: token.split(".")[1]!,
      workflowId: "worker-task",
      configGeneration: "generation-1",
      enrollment: "enrollment-1",
      target: "target-1",
    };
  }, 60_000);
  afterAll(async () => {
    vi.unstubAllEnvs();
    await remote?.close();
    for (const dir of dirs) await rm(dir, { recursive: true, force: true });
  });

  const remoteAgent: AgentSpec = AgentSpecSchema.parse({
    id: "remote",
    type: "orrery-daemon",
    profile: "direct",
    workflow: "worker-task",
  });

  const delegate = (
    open: Pick<OpenSessionOptions, "agent" | "host" | "cwd">,
    transport: DelegationTransport,
    receipts: DelegationReceipts,
    peers: PeerService,
    bridgeFinishMs?: number,
  ) =>
    openDaemonSession({
      agent: open.agent,
      host: open.host,
      cwd: open.cwd,
      profile: "direct",
      remoteName: "direct",
      transport,
      token,
      receipts,
      pollMs: 200,
      binding,
      originWorkspaceId: PARENT_WS,
      peers,
      ...(bridgeFinishMs !== undefined ? { bridgeFinishMs } : {}),
    });

  const remoteRuns = async () =>
    (
      (await remote.call("runs.list", {}, token)) as {
        ok: true;
        result: { runs: { id: string; workflowId: string; status: string }[] };
      }
    ).result.runs.filter((r) => r.workflowId === "worker-task");

  /** Every participant of a delegated run's group as the remote daemon reports it: label, mirror or not, state. */
  const remoteTeam = async (runId: string) => {
    const answer = (await remote.call("peers.participants.list", { runId }, token)) as {
      ok: true;
      result: { participants: { label: string; state: string; bridgedFrom?: unknown }[] };
    };
    return answer.result.participants.map((p) => [p.label, p.bridgedFrom !== undefined, p.state]).sort();
  };

  it("lists the admit field, and carries a question, its answer and a refusal both ways across a cut link", async () => {
    const hello = (await remote.call("hello", { client: "test", ...helloOffer() }, token)) as {
      ok: true;
      result: { admitFields?: string[]; methods: string[] };
    };
    expect(hello.result.admitFields).toContain("collaboration");
    expect(hello.result.methods).toEqual(expect.arrayContaining(["peers.bridge.claim", "peers.bridge.send"]));

    const proxy = await cuttableProxy(remote.port);
    const work = join(base, "parent-work");
    await mkdir(work, { recursive: true });
    const journal = join(base, "parent-mailbox");
    const service = new JournalPeerService({ journal: new JsonlMailboxJournal(journal) });
    const receipts = new DelegationReceipts(join(base, "receipts"));
    const seen: { answer?: ToolMessage; refusal?: ToolMessage; workerId?: string } = {};
    try {
      const lead = AgentSpecSchema.parse({ id: "lead-agent", command: "unused" });
      const workflows = new WorkflowRegistry();
      for (const yaml of [
        `
id: team
name: team
start: s
nodes:
  s: { type: start }
  par:
    type: parallel
    concurrency: 2
    branches:
      lead: { workflow: lead-branch }
      delegate: { workflow: delegate-branch }
  e: { type: end }
edges: [{ from: s, to: par }, { from: par, to: e }]
`,
        `
id: lead-branch
name: lead branch
start: s
nodes:
  s: { type: start }
  lead:
    type: agent
    agent: lead-agent
    prompt: "Find out which test fails."
    collaboration: { group: ${GROUP}, can: [discover, send, receive] }
  e: { type: end }
edges: [{ from: s, to: lead }, { from: lead, to: e }]
`,
        `
id: delegate-branch
name: delegate branch
start: s
nodes:
  s: { type: start }
  delegate:
    type: agent
    agent: remote
    prompt: "Answer the lead's questions."
    collaboration: { group: ${GROUP}, can: [discover, send, receive] }
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  e: { type: end }
edges: [{ from: s, to: delegate }, { from: delegate, to: e }]
`,
      ])
        workflows.register(parseWorkflow(yaml));

      const orchestrator = new Orchestrator({
        stores: memoryStores(),
        agents: new AgentRegistry()
          .addHost(new LocalHost({ id: "local", type: "local" }))
          .addAgent(remoteAgent)
          .addAgent(lead),
        workflows,
        templates: new TemplateRegistry(),
        workspaceProvider: new LocalWorkspaceProvider(work),
        logger: silentLogger,
        sessionFactory: async (open) => {
          if (open.agent.type === "orrery-daemon") return delegate(open, proxy.transport, receipts, service);
          return scriptedLocalSession(open, async ({ call, receive }) => {
            // The remote's agent appears here as a mirror, under its own label, once the bridge ran.
            const worker = await until("the remote worker's mirror", async () => {
              const listed = (await call("peers_list")).peers as { id: string; label: string }[];
              return listed.find((p) => p.label === "work");
            });
            seen.workerId = worker.id;
            await call("peer_send", { to: [worker.id], body: "which test fails?", idempotency_key: "lead-q" });
            seen.answer = await receive("the answer", (m) => m.from.id === worker.id && m.kind !== "status");
            // The link drops and comes back: the bridge picks up where it was.
            proxy.cut();
            await sleep(1_500);
            proxy.restore();
            // Over the remote's body limit: refused there, and the refusal comes back here.
            await call("peer_send", { to: [worker.id], body: OVERSIZED, idempotency_key: "lead-big" });
            seen.refusal = await receive("the refusal", (m) => m.kind === "status");
            await call("peer_send", { to: [worker.id], body: "thanks", idempotency_key: "lead-thanks" });
          });
        },
      });

      orchestrator.peers = new PeerStepSeam({ service, collaboration: () => collaboration });
      const state = await orchestrator.startAndRun({ workflowId: "team" });
      const children = await Promise.all(
        (state.steps[state.stepOrder[1]!]?.childRunIds ?? []).map(async (id) => (await orchestrator.getState(id)).run),
      );
      expect(state.run.status, JSON.stringify(children.map((c) => [c.workflowId, c.error]))).toBe("completed");

      // The answer came from the remote agent's mirror, which names the remote workspace.
      expect(seen.answer?.body).toBe("the parser test fails");
      const scopeId = peerRunScopeId(state.run.id);
      const mirror = (await service.participants(scopeId))
        .map((s) => s.participant)
        .find((p) => p.participantId === seen.workerId)!;
      expect(mirror.bridged?.workspaceId).toBe(binding.workspaceId);
      // The remote run ended, so its mirrors here were closed with it.
      expect(mirror.state).toBe("closed");
      // The refusal names the message the remote did not take and why, from the recipient's mirror.
      expect(seen.refusal).toMatchObject({ kind: "status", from: { id: seen.workerId } });
      expect(seen.refusal!.body).toMatch(/not delivered across the delegation bridge: PEER_LIMIT/);
      expect(proxy.state.cuts).toBe(1);
      // The delegating session lost the link and reattached, as its step's updates say.
      const delegateRun = children.find((c) => c.workflowId === "delegate-branch")!;
      const notes = (await orchestrator.stores.events.read(delegateRun.id))
        .filter((e) => e.type === "agent.update")
        .map((e) => String((e.payload as { update?: { text?: string } }).update?.text ?? ""));
      const said = notes.join("");
      expect(said).toContain("Lost the connection to direct");
      expect(said).toContain("Reattached to run");

      // The remote agent read the question and the thanks, each once, and never the oversized one.
      const received = await workerReceived(promptLog);
      expect(received.filter((b) => b === "which test fails?")).toHaveLength(1);
      expect(received.filter((b) => b === "thanks")).toHaveLength(1);
      expect(received.some((b) => b.startsWith("please read all of this"))).toBe(false);

      // One remote run, admitted with the admit field, which its own log records.
      const runs = await remoteRuns();
      expect(runs).toHaveLength(1);
      expect(runs[0]!.status).toBe("succeeded");
      const remoteConfig = parseOrreryConfig(
        JSON.parse(await readFile(join(remote.dir, "orrery.config.yaml"), "utf8")),
      );
      const created = (await fileStores(join(remote.dir, remoteConfig.storeDir)).events.read(runs[0]!.id))[0]!;
      expect(created.type).toBe("run.created");
      expect((created.payload as { collaboration?: unknown }).collaboration).toEqual({
        group: GROUP,
        workspaceId: PARENT_WS,
        scopeId,
      });
    } finally {
      await proxy.close();
    }
  }, 240_000);

  it("recovers the delegating session from its receipt: same remote run, what was sent meanwhile forwarded once", async () => {
    const proxy = await cuttableProxy(remote.port);
    const journal = join(base, "restart-mailbox");
    const receiptsDir = join(base, "restart-receipts");
    const work = join(base, "restart-work");
    await mkdir(work, { recursive: true });
    const host = new LocalHost({ id: "local", type: "local" });
    const runsBefore = (await remoteRuns()).map((r) => r.id);
    const before = runsBefore.length;
    // The parent's root run, its lead and the delegated step, as the orchestrator would name them.
    const rootRunId = `run_${randomUUID().replace(/-/g, "").slice(0, 26).toUpperCase()}`;
    const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
    const turn: TurnContext = {
      runId: rootRunId,
      stepRunId: "step_delegate_1",
      delegationId: "step_delegate_1",
      nodeId: "delegate",
      attempt: 1,
      followUp: 0,
      task: "Answer the lead's questions.",
      deliverables: [{ kind: "report", name: "report", path: join(work, "report.md"), required: true }],
      collaboration: {
        scope: { scopeId: scope.scopeId, rootRunId },
        group: GROUP,
        ownerPrincipalId: "operator",
        limits: { maxBatchMessages: 16, maxBatchBytes: 65_536 },
      },
    };
    const parentService = () => new JournalPeerService({ journal: new JsonlMailboxJournal(journal) });
    let service = parentService();
    const registered = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: "step_lead_1", nodeId: "lead" },
      groups: [GROUP],
      label: "lead",
      ownerPrincipalId: "operator",
      attempt: { stepRunId: "step_lead_1" },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    const lead: PeerCaller = { scopeId: scope.scopeId, participantId: registered.participantId, generation: 1 };
    const inbox = async (svc: JournalPeerService) => {
      const batch = await svc.claim(lead, { via: "tools" });
      if (batch.claimId) await svc.confirm(lead, batch.claimId);
      return batch.messages;
    };
    const workerMirror = async (svc: JournalPeerService) =>
      (await svc.participants(scope.scopeId))
        .map((s) => s.participant)
        .find((p) => p.bridged?.workspaceId === binding.workspaceId && p.label === "work");
    try {
      // The first parent: its session admits the delegated run and starts bridging it.
      const first = await delegate(
        { agent: remoteAgent, host, cwd: work },
        proxy.transport,
        new DelegationReceipts(receiptsDir),
        service,
      );
      const firstTurn = first.prompt("ignored", { timeoutMs: 200_000, turn }).catch((error: unknown) => error);
      const worker = await until("the remote worker's mirror", () => workerMirror(service));
      await service.send(lead, { to: [worker.participantId], body: "which test fails?", idempotencyKey: "restart-q" });
      const answer = await until("the answer", async () =>
        (await inbox(service)).find((m) => m.body === "the parser test fails"),
      );
      expect(answer.sender.participantId).toBe(worker.participantId);

      // The delegating session dies: it is gone, and nothing it held in memory survives.
      await first.close();
      await firstTurn;
      // Sent while no session bridges: it waits in the remote agent's mirror here.
      await service.send(lead, {
        to: [worker.participantId],
        body: "thanks, after the restart",
        idempotencyKey: "restart-thanks",
      });

      // DaemonSession recovery (not an orchestrator restart): a new peer service over the same
      // journal, new receipts over the same files, a new session; the same step's turn reattaches
      // to the run its receipt names.
      service = parentService();
      const second = await delegate(
        { agent: remoteAgent, host, cwd: work },
        proxy.transport,
        new DelegationReceipts(receiptsDir),
        service,
      );
      const result = await second.prompt("ignored", { timeoutMs: 200_000, turn });
      expect(result.stopReason).toBe("end_turn");
      await second.close();
      await expect(readFile(join(work, "report.md"), "utf8")).resolves.toContain("Remote report for:");

      // One remote run for the step: reattached, never admitted again.
      const runs = await remoteRuns();
      expect(runs).toHaveLength(before + 1);
      // The thanks crossed once; the answer was not forwarded a second time.
      const received = await workerReceived(promptLog);
      expect(received.filter((b) => b === "thanks, after the restart")).toHaveLength(1);
      expect((await inbox(service)).filter((m) => m.body === "the parser test fails")).toHaveLength(0);
      expect((await workerMirror(service))?.state).toBe("closed");
      // The lead is still open here, and its mirror on the remote closed with the delegated run (#2368).
      expect((await service.participants(scope.scopeId)).find((s) => s.participant.label === "lead")).toMatchObject({
        participant: { state: "registered" },
      });
      const known = new Set(runsBefore);
      const mine = runs.find((r) => !known.has(r.id))!;
      expect(await remoteTeam(mine.id)).toEqual([
        ["lead", true, "closed"],
        ["work", false, "closed"],
      ]);
    } finally {
      await proxy.close();
    }
  }, 240_000);

  it("closes a delegated run's mirrors on both daemons when it was cancelled: here, or there while nobody followed it", async () => {
    const proxy = await cuttableProxy(remote.port);
    const work = join(base, "cancel-work");
    await mkdir(work, { recursive: true });
    const host = new LocalHost({ id: "local", type: "local" });
    const rootRunId = `run_${randomUUID().replace(/-/g, "").slice(0, 26).toUpperCase()}`;
    const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
    const turn: TurnContext = {
      runId: rootRunId,
      stepRunId: "step_delegate_c",
      delegationId: "step_delegate_c",
      nodeId: "delegate",
      attempt: 1,
      followUp: 0,
      task: "Answer the lead's questions.",
      deliverables: [],
      collaboration: {
        scope: { scopeId: scope.scopeId, rootRunId },
        group: GROUP,
        ownerPrincipalId: "operator",
        limits: { maxBatchMessages: 16, maxBatchBytes: 65_536 },
      },
    };
    const service = new JournalPeerService({ journal: new JsonlMailboxJournal(join(base, "cancel-mailbox")) });
    // Open for the whole test, as a participant whose own step goes on after the delegated one.
    await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: "step_lead_c", nodeId: "lead" },
      groups: [GROUP],
      label: "lead",
      ownerPrincipalId: "operator",
      attempt: { stepRunId: "step_lead_c" },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    const open = () =>
      delegate(
        { agent: remoteAgent, host, cwd: work },
        proxy.transport,
        new DelegationReceipts(join(base, "cancel-receipts")),
        service,
      );
    const mirrorsHere = async () =>
      (await service.participants(scope.scopeId)).map((s) => s.participant).filter((p) => p.bridged);
    /** The run this step delegated that is not in `known`, once both daemons mirror each other's agent. */
    const bridgedRun = (known: ReadonlySet<string>) =>
      until("a delegated run mirrored on both daemons", async () => {
        const run = (await remoteRuns()).find((r) => !known.has(r.id));
        if (!run || !(await mirrorsHere()).some((p) => p.state === "registered")) return undefined;
        const team = await remoteTeam(run.id);
        return team.some(([label, mirror]) => label === "lead" && mirror) ? run.id : undefined;
      });
    const closedThere = [
      ["lead", true, "closed"],
      ["work", false, "closed"],
    ];
    try {
      const known = new Set((await remoteRuns()).map((r) => r.id));
      const first = await open();
      const firstTurn = first.prompt("ignored", { timeoutMs: 200_000, turn }).catch((error: unknown) => error);
      const firstRun = await bridgedRun(known);
      await first.close();
      await firstTurn;
      // Cancelled on the remote while no session here follows it: the lead's mirror there stays open.
      expect(await remote.call("runs.cancel", { runId: firstRun }, token)).toMatchObject({ ok: true });
      await until("the remote worker to close", async () =>
        (await remoteTeam(firstRun)).some(([label, , state]) => label === "work" && state === "closed")
          ? true
          : undefined,
      );
      expect(await remoteTeam(firstRun)).toContainEqual(["lead", true, "registered"]);

      // The step's next session finds that run ended, finishes its bridge, and delegates again.
      const second = await open();
      const abort = new AbortController();
      const secondTurn = second.prompt("ignored", { timeoutMs: 200_000, signal: abort.signal, turn });
      const secondRun = await bridgedRun(new Set([...known, firstRun]));
      expect(await remoteTeam(firstRun)).toEqual(closedThere);
      expect((await mirrorsHere()).map((p) => p.state).sort()).toEqual(["closed", "registered"]);

      // Cancelled from here: the turn's signal is aborted, and the mirrors close all the same.
      abort.abort();
      await expect(secondTurn).resolves.toMatchObject({ stopReason: "cancelled" });
      expect(await remoteTeam(secondRun)).toEqual(closedThere);
      expect((await mirrorsHere()).map((p) => p.state)).toEqual(["closed", "closed"]);
      await second.close();
    } finally {
      await proxy.close();
    }
  }, 240_000);

  for (const slow of ["parent's journal", "remote's bridge"] as const)
    it(`settles the receipt within the cleanup's bound when the ${slow} hangs, and closes the other side`, async () => {
      const FINISH_MS = 2_000;
      const here = slow === "parent's journal";
      const name = here ? "hang-home" : "hang-remote";
      const proxy = await cuttableProxy(remote.port);
      const work = join(base, `${name}-work`);
      await mkdir(work, { recursive: true });
      const rootRunId = `run_${randomUUID().replace(/-/g, "").slice(0, 26).toUpperCase()}`;
      const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
      const turn: TurnContext = {
        runId: rootRunId,
        stepRunId: "step_delegate_h",
        delegationId: "step_delegate_h",
        nodeId: "delegate",
        attempt: 1,
        followUp: 0,
        task: "Answer the lead's questions.",
        deliverables: [],
        collaboration: {
          scope: { scopeId: scope.scopeId, rootRunId },
          group: GROUP,
          ownerPrincipalId: "operator",
          limits: { maxBatchMessages: 16, maxBatchBytes: 65_536 },
        },
      };
      const service = new JournalPeerService({ journal: new JsonlMailboxJournal(join(base, `${name}-mailbox`)) });
      await service.register({
        scope,
        binding: { kind: "step", runId: rootRunId, delegationId: "step_lead_h", nodeId: "lead" },
        groups: [GROUP],
        label: "lead",
        ownerPrincipalId: "operator",
        attempt: { stepRunId: "step_lead_h" },
        can: ["discover", "send", "receive"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
      });
      let hangs = 0;
      /** The parent's peer service, whose closes never answer: only the cleanup closes anything here. */
      const slowService = new Proxy(service, {
        get: (target, key) => {
          if (here && key === "close")
            return () => {
              hangs++;
              return new Promise(() => undefined);
            };
          const value: unknown = Reflect.get(target, key, target);
          return typeof value === "function" ? (value.bind(target) as unknown) : value;
        },
      });
      const receipts = new DelegationReceipts(join(base, `${name}-receipts`));
      const mirrorHere = async () =>
        (await service.participants(scope.scopeId)).map((s) => s.participant).find((p) => p.bridged);
      try {
        const known = new Set((await remoteRuns()).map((r) => r.id));
        const host = new LocalHost({ id: "local", type: "local" });
        const session = await delegate(
          { agent: remoteAgent, host, cwd: work },
          proxy.transport,
          receipts,
          slowService,
          FINISH_MS,
        );
        const abort = new AbortController();
        const running = session.prompt("ignored", { timeoutMs: 200_000, signal: abort.signal, turn });
        const runId = await until("a delegated run mirrored on both daemons", async () => {
          const run = (await remoteRuns()).find((r) => !known.has(r.id));
          if (!run || !(await mirrorHere())) return undefined;
          return (await remoteTeam(run.id)).some(([label, mirror]) => label === "lead" && mirror) ? run.id : undefined;
        });
        proxy.state.muteBridge = !here;
        abort.abort();
        const ended = until("the remote run to end", async () =>
          (await remoteRuns()).find((r) => r.id === runId && r.status === "cancelled"),
        ).then(() => Date.now());
        await expect(running).resolves.toMatchObject({ stopReason: "cancelled" });
        // The bound, and room for the session to notice the end on a loaded machine.
        expect(Date.now() - (await ended)).toBeLessThan(FINISH_MS + 3_000);
        expect(here ? hangs : proxy.state.muted).toBeGreaterThan(0);
        expect(receipts.read(rootRunId, "step_delegate_h")).toMatchObject({ state: "settled", outcome: "cancelled" });
        // The side that answers is closed; the other keeps its mirror for its own daemon's recovery.
        expect((await mirrorHere())?.state).toBe(here ? "registered" : "closed");
        expect(await remoteTeam(runId)).toContainEqual(["lead", true, here ? "closed" : "registered"]);
        await session.close();
      } finally {
        await proxy.close();
      }
    }, 120_000);

  it("refuses to delegate a collaborating step to a remote that does not list the admit field, before admitting anything", async () => {
    // A daemon with peer collaboration off, as an older one: it lists neither the field nor the bridge methods.
    const older = await startRemote(join(base, "older-prompts.jsonl"), "");
    const proxy = await cuttableProxy(older.port);
    const olderToken = issueCredential(older, "parent-376");
    const discovery = (await older.call("operator.discover", {}, olderToken)) as {
      ok: true;
      result: { principalId: string; target: { workspaceId: string } };
    };
    const work = join(base, "older-work");
    await mkdir(work, { recursive: true });
    const host = new LocalHost({ id: "local", type: "local" });
    const rootRunId = "run_OLDER";
    const turn: TurnContext = {
      runId: rootRunId,
      stepRunId: "step_delegate_older",
      delegationId: "step_delegate_older",
      nodeId: "delegate",
      attempt: 1,
      followUp: 0,
      task: "Answer the lead's questions.",
      deliverables: [],
      collaboration: {
        scope: { scopeId: peerRunScopeId(rootRunId), rootRunId },
        group: GROUP,
        ownerPrincipalId: "operator",
        limits: { maxBatchMessages: 16, maxBatchBytes: 65_536 },
      },
    };
    const open = (peers?: JournalPeerService) =>
      openDaemonSession({
        agent: remoteAgent,
        host,
        cwd: work,
        profile: "direct",
        remoteName: "direct",
        transport: proxy.transport,
        token: olderToken,
        receipts: new DelegationReceipts(join(base, "older-receipts")),
        pollMs: 200,
        binding: {
          ...binding,
          principalId: discovery.result.principalId,
          workspaceId: discovery.result.target.workspaceId,
          credentialId: olderToken.split(".")[1]!,
        },
        originWorkspaceId: PARENT_WS,
        ...(peers ? { peers } : {}),
      });
    try {
      const hello = (await older.call("hello", { client: "test", ...helloOffer() }, olderToken)) as {
        ok: true;
        result: { admitFields?: string[]; methods: string[] };
      };
      expect(hello.result.admitFields ?? []).not.toContain("collaboration");
      expect(hello.result.methods).not.toContain("peers.bridge.claim");
      const peers = new JournalPeerService({ journal: new JsonlMailboxJournal(join(base, "older-mailbox")) });
      const session = await open(peers);
      await expect(session.prompt("ignored", { timeoutMs: 30_000, turn })).rejects.toMatchObject({
        code: "DELEGATION_REFUSED",
        details: { reason: "protocol" },
      });
      await session.close();
      // A daemon with no peer service of its own cannot bridge either, whatever the remote lists.
      const bare = await open();
      await expect(bare.prompt("ignored", { timeoutMs: 30_000, turn })).rejects.toMatchObject({
        code: "PEER_UNSUPPORTED",
      });
      await bare.close();
      // Nothing was admitted on the remote.
      const runs = (await older.call("runs.list", {}, olderToken)) as { ok: true; result: { runs: unknown[] } };
      expect(runs.result.runs).toEqual([]);
    } finally {
      await proxy.close();
      await older.close();
    }
  }, 120_000);
});
