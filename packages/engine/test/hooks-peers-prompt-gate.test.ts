/**
 * Hooks and peers together (#1940 with #376): every prompt an agent step sends, a peer-only inbox
 * turn included, is asked of `prompt.pre` first, once, on the prompt as composed. The gate sees a
 * count where the peer block goes, never a peer message's text; the turn's `promptHash` is of the
 * exact text sent. A blocked prompt sends nothing and gives its claim back untouched
 * (`release(false)`: pending again, not marked a possible repeat). Protected values stay redacted
 * in what the hook gets. Synthetic hooks and a stub runner stand in for programs, as in
 * hooks-gates-1940.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  hookProcessSlots,
  LocalHost,
  type AgentSession,
  type HookCommandRequest,
  type HookCommandResult,
  type PromptOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  derivedPeerIdempotencyKey,
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  parseWorkflow,
  peerRunScopeId,
  resolvePeerLimits,
  TemplateRegistry,
  WorkflowRegistry,
  type DeclaredHook,
  type PeerCaller,
} from "@orrery/core";
import { memoryStores } from "@orrery/store";
import type { HookTrustCheck } from "@orrery/store";
import { FakePeerService } from "@orrery/testing";
import {
  builtinExecutors,
  HookGates,
  LocalWorkspaceProvider,
  Orchestrator,
  type SessionFactory,
} from "../src/index.js";
import type { StepPeerDelivery } from "../src/peers/checkpoint.js";

// Synthetic: no real credential.
const CANARY = "SYNTHETIC-CANARY-HOOKPEERS-q7uL2iO9lX4uK8oW";
// Harmless peer bodies, not secrets: redaction does not touch them, so only the boundary keeps
// them out of what a hook gets.
const BEFORE = "peer-body-before-the-step";
const DURING = "peer-body-during-the-turn";
const sha = (text: string) => createHash("sha256").update(text).digest("hex");

let base: string;
let configDir: string;
let pinned: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-peers-")));
  configDir = join(base, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\ncat > /dev/null\n");
  pinned = join(base, "pinned-gate");
  await writeFile(pinned, "#!/bin/sh\ncat > /dev/null\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

const workflow = `
id: peers
name: peers
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: fake, prompt: "do the work with {{ vars.token }}" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

type Result = HookCommandResult;
const verified = (extra: Partial<Result> = {}): Result => ({
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 5,
  ...extra,
});
const blocked = (): Result => verified({ outcome: "blocked", decision: "block", exitCode: 2 });

interface Envelope {
  payload: { followUp: number; prompt: { length: number; digest: string; text?: string } };
}
const envelopeOf = (request: HookCommandRequest): Envelope =>
  JSON.parse(new TextDecoder().decode(request.envelope)) as Envelope;

/** A `prompt.pre` hook that gets the prompt's text (`payload: full`), so the test can see what it saw. */
const fullHook = (): DeclaredHook => {
  const origin = { scope: "daemon" as const };
  return {
    origin,
    sourceId: "daemon",
    ref: hookRef(origin, "guard"),
    definition: HookDefinitionSchema.parse({
      id: "guard",
      event: "prompt.pre",
      payload: "full",
      command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
    }),
  };
};

const redaction = {
  redactSecrets: <T>(value: T): T => (typeof value === "string" ? value.replaceAll(CANARY, "[REDACTED]") : value) as T,
};

function hookGates(answer: (envelope: Envelope) => Result) {
  const calls: HookCommandRequest[] = [];
  const trusted = async (h: DeclaredHook): Promise<HookTrustCheck> => ({
    trusted: true,
    ref: h.ref,
    trustHash: `sha256:${sha("t")}`,
    program: pinned,
    programDigest: `sha256:${sha("p")}`,
  });
  const gates = new HookGates({
    trust: { check: trusted },
    scope: async (event) => {
      const ids = event as { runId: string; stepRunId?: string };
      return {
        hooks: [fullHook()],
        variables: hookCommandVariables(configDir, "posix"),
        run: {
          run: { id: ids.runId, rootRunId: ids.runId, workflowId: "peers", workflowVersion: "1" },
          ...(ids.stepRunId
            ? {
                step: {
                  id: ids.stepRunId,
                  nodeId: "work",
                  nodeType: "agent",
                  attempt: 1,
                  agentId: "fake",
                  hostId: "local",
                },
              }
            : {}),
          secrets: redaction,
        },
      };
    },
    writableRoots: async () => [{ source: "workspace.root", path: join(base, "workspace") }],
    daemon: { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" },
    workspaceRoot: join(base, "workspace"),
    slots: hookProcessSlots(4),
    graceMs: 250,
    runner: async (request) => {
      calls.push(request);
      return answer(envelopeOf(request));
    },
  });
  return { gates, calls };
}

async function peers() {
  const service = new FakePeerService();
  const scope = { kind: "run" as const, scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "checkpoint",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const rx = await join("rx");
  const tx = await join("tx");
  let n = 0;
  const send = (body: string) =>
    service.send(tx, {
      to: [rx.participantId],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(tx.participantId, 1, `c${++n}`),
    });
  const delivery: StepPeerDelivery = { service, caller: () => rx, inboxTurns: 1, limits: resolvePeerLimits() };
  /** Each message's delivery state, in the order sent, and whether it is marked a possible repeat. */
  const deliveries = async () =>
    (await service.messages(scope.scopeId, { participantId: rx.participantId })).items.map((m) => {
      const d = m.deliveries[rx.participantId]! as { state: string; redelivery?: boolean };
      return { state: d.state, redelivery: d.redelivery === true };
    });
  return { send, delivery, deliveries };
}

/** A session that records each prompt, and runs `during` inside the first turn. */
function fakeSessions(during: () => Promise<unknown>) {
  const prompts: { input: string; options: PromptOptions }[] = [];
  const factory: SessionFactory = async (o) => {
    const session: AgentSession = {
      id: "sess_1",
      agentId: o.agent.id,
      hostId: o.host.id,
      cwd: o.cwd,
      acpSessionId: "acp",
      configOptions: [],
      setConfigOption: async () => [],
      closed: new Promise(() => {}),
      async prompt(input, options = {}) {
        prompts.push({ input: typeof input === "string" ? input : JSON.stringify(input), options });
        if (prompts.length === 1) await during();
        return { stopReason: "end_turn", durationMs: 1 };
      },
      onUpdate: () => () => {},
      cancel: async () => {},
      close: async () => {},
    };
    return session;
  };
  return { factory, prompts };
}

async function run(answer: (envelope: Envelope) => Result) {
  const p = await peers();
  await p.send(BEFORE);
  const sessions = fakeSessions(() => p.send(DURING));
  const hooks = hookGates(answer);
  const builtin = builtinExecutors();
  const agentExecutor = builtin.get("agent")!;
  const stores = memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "fake", command: "x", hostId: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(workflow)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(join(base, "workspace")),
    sessionFactory: sessions.factory,
    executors: builtin.register({
      type: "agent",
      execute: (ctx) => agentExecutor.execute({ ...ctx, peers: p.delivery }),
    }),
  });
  orchestrator.lifecycleGates = hooks.gates;
  const state = await orchestrator.startAndRun({ workflowId: "peers", vars: { token: CANARY } });
  const events = await stores.events.read(state.run.id);
  return { state, events, sessions, hooks, peers: p };
}

const INBOX = "While your last turn ran";
const isInbox = (e: Envelope) => (e.payload.prompt.text ?? "").includes(INBOX);

describe("prompt.pre with peer checkpoint delivery", () => {
  it("asks the gate before a peer-only inbox turn, on the composed prompt, with a count for the peer block", async () => {
    const r = await run(() => verified({ context: "Mind the peers." }));
    expect(r.state.run.status, JSON.stringify(r.state.run.error)).toBe("completed");
    const [main, inbox] = r.sessions.prompts;
    expect(r.sessions.prompts).toHaveLength(2);
    expect(main!.input).toContain(`| ${BEFORE}`);
    expect(inbox!.input).toContain(`| ${DURING}`);

    // One gate call per prompt sent: the main prompt and the inbox follow-up.
    const seen = r.hooks.calls.map(envelopeOf);
    expect(seen).toHaveLength(2);
    expect(seen.map(isInbox)).toEqual([false, true]);
    for (const envelope of seen) {
      const text = envelope.payload.prompt.text!;
      // A count where the peer block goes, never a body.
      expect(text).toContain("[Orrery: 1 message from other agents here, withheld from hooks]");
      expect(text).not.toContain(BEFORE);
      expect(text).not.toContain(DURING);
      expect(text).not.toContain("Messages from other agents (Orrery peer collaboration)");
      // Protected values stay redacted, and the digest is of the text the hook got.
      expect(text).not.toContain(CANARY);
      expect(envelope.payload.prompt.digest).toBe(`sha256:${sha(text)}`);
    }
    expect(seen[0]!.payload.prompt.text).toContain("do the work with [REDACTED]");
    expect(JSON.stringify(seen)).not.toContain(CANARY);

    // Each turn's hash is of the exact text sent, hook context included; context goes last.
    const block = `<orrery-hook id="guard">\nMind the peers.\n</orrery-hook>`;
    const started = r.events
      .filter((e) => e.type === "agent.turn.started")
      .map((e) => e.payload as Record<string, unknown>);
    expect(started).toHaveLength(2);
    expect(started.map((p) => p.promptHash)).toEqual([sha(main!.input), sha(inbox!.input)]);
    for (const p of started) expect(p.hookContext).toEqual([{ gate: "guard", bytes: Buffer.byteLength(block) }]);
    expect(main!.input.endsWith(`\n\n${block}`)).toBe(true);
    expect(inbox!.input.endsWith(`\n\n${block}`)).toBe(true);
    // No peer body and no protected value in the journal.
    expect(JSON.stringify(r.events)).not.toContain(DURING);
    expect(JSON.stringify(r.events)).not.toContain(BEFORE);
    expect(JSON.stringify(r.events)).not.toContain(CANARY);
    expect((await r.peers.deliveries()).map((d) => d.state)).toEqual(["received", "received"]);
  });

  it("a blocked inbox turn sends nothing, gives its claim back untouched and fails the step", async () => {
    const r = await run((envelope) => (isInbox({ payload: envelope.payload }) ? blocked() : verified()));
    expect(r.state.run.status).toBe("failed");
    // Only the main prompt went out.
    expect(r.sessions.prompts).toHaveLength(1);
    expect(r.sessions.prompts[0]!.input).not.toContain(DURING);
    const failed = r.events.filter((e) => e.type === "step.failed");
    expect(failed).toHaveLength(1);
    expect(failed[0]!.payload).toMatchObject({
      error: { code: "HOOK_BLOCKED", message: "prompt.pre gate guard blocked the prompt", details: { followUp: 0 } },
      willRetry: false,
    });
    // The block came before the turn: one turn started, one delivery recorded (the main prompt's).
    expect(r.events.filter((e) => e.type === "agent.turn.started")).toHaveLength(1);
    expect(r.events.filter((e) => e.type === "agent.peer.delivered").map((e) => e.payload)).toEqual([
      expect.objectContaining({ mode: "prompt" }),
    ]);
    // Released as never sent: pending again, not a possible repeat, so it is not lost.
    expect(await r.peers.deliveries()).toEqual([
      { state: "received", redelivery: false },
      { state: "pending", redelivery: false },
    ]);
  });

  it("a blocked main prompt sends nothing and gives the claimed block back untouched", async () => {
    const r = await run(() => blocked());
    expect(r.state.run.status).toBe("failed");
    expect(r.sessions.prompts).toEqual([]);
    expect(r.events.some((e) => e.type === "agent.turn.started")).toBe(false);
    expect(r.events.some((e) => e.type === "agent.peer.delivered")).toBe(false);
    const seen = r.hooks.calls.map(envelopeOf);
    expect(seen).toHaveLength(1);
    expect(seen[0]!.payload.prompt.text).toContain("[Orrery: 1 message from other agents here, withheld from hooks]");
    expect(seen[0]!.payload.prompt.text).not.toContain(BEFORE);
    expect(await r.peers.deliveries()).toEqual([{ state: "pending", redelivery: false }]);
  });
});
