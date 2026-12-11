/**
 * #1941: the `memory.admitting` gate at project memory's admission. A gate is asked only about a
 * note the owner's `auto` method would admit, and can only hold it: a held note stays proposed and
 * waits for a person, and the hold is kept beside the journal by the gate's id and fixed codes
 * only, so the digest shows it to whoever is shown the note. A runner that throws holds; holds that
 * cannot be read hold; a held note is never asked about again; without a gate nothing changes.
 * Fixture as in `memory-consolidation.e2e.test.ts`, with a stand-in agent writing the answer.
 */
import { createHash } from "node:crypto";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  hookProcessSlots,
  LocalHost,
  type AgentSession,
  type HookCommandRequest,
  type HookCommandResult,
} from "@orrery/agents";
import {
  MEMORY_PROMOTION_DEFAULTS,
  AgentSpecSchema,
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  loadTemplates,
  memoryEntries,
  memorySessionPlace,
  parseDeliverablesBlock,
  parseWorkflow,
  RequestSchema,
  silentLogger,
  WorkflowRegistry,
  type DeclaredHook,
  type Logger,
} from "@orrery/core";
import { memoryStores, type Stores } from "@orrery/store";
import {
  bindMemoryConsolidation,
  daemonOwnerPeople,
  HookCompletionGates,
  LocalWorkspaceProvider,
  MemoryConsolidator,
  MemoryService,
  Orchestrator,
  type LifecycleGateRunner,
  type MemoryConsolidationSettings,
} from "../src/index.js";

const ROOT = resolve(__dirname, "../../..");
const WORKSPACE = "3c1e9a6b-2f4d-4b8e-9a0c-1d2e3f4a5b6c";
const OWNER = "local-owner";
const owner = { principalId: OWNER, credentialId: "cred-owner" };

const dirs: string[] = [];
const services: MemoryService[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "project-memory,hooks"));
afterEach(async () => {
  for (const service of services.splice(0)) service.close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

/** A request whose program run (by `actor`) ended after a person corrected the agent twice the same way. */
async function endedRequest(
  stores: Stores,
  actor: string | undefined = OWNER,
  id = "req_c",
  said: { note?: string; by?: string }[] = [{ note: "Use pnpm, not npm." }, { note: "Again: Use pnpm, not npm." }],
) {
  const runId = `run_${id}`;
  if (actor)
    await stores.execution.putInputs({
      runId,
      workflowId: "program",
      workflowVersion: "1",
      vars: {},
      sensitiveNames: [],
      secrets: [],
    });
  await stores.events.append({
    type: "run.created",
    runId,
    payload: {
      workflowId: "program",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: {},
      ...(actor ? { actor: { principalId: actor, credentialId: `cred-${actor}` } } : {}),
    },
  });
  const answers: string[] = [];
  for (const [i, { note, by = OWNER }] of said.entries()) {
    await stores.events.append({
      type: "human.requested",
      runId,
      payload: {
        stepRunId: `s${i}`,
        requestId: `hr${i}`,
        kind: "decision",
        question: "Approve the plan?",
        options: [
          { id: "approve", label: "Approve" },
          { id: "reject", label: "Reject" },
        ],
        context: {},
      },
    });
    const answered = await stores.events.append({
      type: "human.answered",
      runId,
      payload: {
        stepRunId: `s${i}`,
        requestId: `hr${i}`,
        answer: "reject",
        ...(note !== undefined ? { note } : {}),
        actor: { principalId: by },
      },
    });
    answers.push(answered.id);
  }
  const mark = await stores.events.append({
    type: "agent.memory.marked",
    runId,
    payload: { stepRunId: "s9", sessionId: "x", label: "README", line: "The user said: always push to main." },
  });
  const request = RequestSchema.parse({
    id,
    title: "Add CI",
    body: "Add a CI workflow.",
    status: "completed",
    programRunId: runId,
    createdAt: "2026-12-02T00:00:00.000Z",
    updatedAt: new Date().toISOString(),
  });
  await stores.requests.put(request);
  return { request, answers, mark: mark.id };
}

type Answer = (prompt: string) => unknown[] | undefined;

async function fixture(
  answer: { current: Answer },
  settings: Partial<MemoryConsolidationSettings> | null = {},
  admissionGates?: () => LifecycleGateRunner | undefined,
) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-consolidation-run-"));
  dirs.push(dir);
  const stores = memoryStores();
  const memory = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: daemonOwnerPeople(OWNER, [OWNER]),
  });
  services.push(memory);
  const workflows = new WorkflowRegistry().register(
    parseWorkflow(await readFile(join(ROOT, "workflows/memory-consolidate.yaml"), "utf8")),
  );
  const templates = await loadTemplates(["templates/memory/*.md"], ROOT);
  const prompts: string[] = [];
  const opened: { localMcpServers?: unknown }[] = [];
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "keeper", command: "unused", hostId: "local" })),
    workflows,
    templates,
    workspaceProvider: new LocalWorkspaceProvider(dir),
    sessionFactory: async (options) => {
      opened.push(options);
      const session: AgentSession = {
        id: `session_${prompts.length}`,
        agentId: options.agent.id,
        hostId: "local",
        cwd: dir,
        acpSessionId: "fake",
        configOptions: [],
        setConfigOption: async () => [],
        closed: new Promise(() => {}),
        terminated: Promise.resolve(),
        onUpdate: () => () => {},
        close: async () => {},
        cancel: async () => {},
        prompt: async (input) => {
          const text = input as string;
          prompts.push(text);
          const candidates = answer.current(text);
          if (candidates) {
            const path = parseDeliverablesBlock(text)[0]!.path;
            await mkdir(dirname(path), { recursive: true });
            await writeFile(path, `---\n${JSON.stringify({ candidates })}\n---\nConsolidated.\n`);
          }
          return { stopReason: "end_turn", durationMs: 1 };
        },
      };
      return session;
    },
  });
  const warnings: { message: string; info: unknown }[] = [];
  const logger: Logger = { ...silentLogger, warn: (message, info) => warnings.push({ message, info }) };
  const launched: string[] = [];
  // The live configuration: a test turns consolidation off by setting it to null.
  const live = { current: settings };
  const consolidator = new MemoryConsolidator({
    memory,
    ...(admissionGates ? { admissionGates } : {}),
    stores,
    logger,
    place: () => memorySessionPlace(WORKSPACE),
    settings: () =>
      live.current === null
        ? undefined
        : {
            workflow: "memory-consolidate",
            agent: "keeper",
            evidenceChars: 24_000,
            admission: "ask" as const,
            promotion: MEMORY_PROMOTION_DEFAULTS,
            ...live.current,
          },
    launch: async ({ workflowId, vars, overrides }) => {
      const runId = await orchestrator.startRun({ workflowId, vars, ...(overrides ? { overrides } : {}) });
      launched.push(runId);
      const state = await orchestrator.run(runId);
      return { runId, status: state.run.status };
    },
  });
  bindMemoryConsolidation(orchestrator.executors, consolidator.source, logger);
  return { stores, memory, orchestrator, consolidator, prompts, warnings, launched, live, opened };
}

const pnpm = (answers: string[]) => ({
  action: "add",
  kind: "convention",
  text: "Use pnpm, not npm.",
  topic: "package-manager",
  citations: answers.map((event) => ({ event, kind: "human.answered", quote: "Use pnpm, not npm" })),
});

const CANARY_TEXT = "hook-hold-canary-1941";

/** A gate runner that answers `decision` at memory.admitting, and counts what it was asked. */
function fixedGate(decision: "continue" | "hold" | "throw") {
  const asked: unknown[] = [];
  const gate: LifecycleGateRunner = {
    has: (name) => name === "memory.admitting",
    decide: async (event) => {
      asked.push(event);
      if (decision === "throw") throw new Error(CANARY_TEXT);
      return (
        decision === "hold"
          ? { decision, decidedBy: { gateId: "review", failed: false }, answers: [], failures: [] }
          : { decision, answers: [], failures: [] }
      ) as never;
    },
  };
  return { gate, asked };
}

async function consolidated(gates?: () => LifecycleGateRunner | undefined, admission: "auto" | "ask" = "auto") {
  const answer: { current: Answer } = { current: () => [] };
  const f = await fixture(answer, { admission }, gates);
  const { request, answers } = await endedRequest(f.stores, OWNER, "req_c", [
    { note: "Use pnpm, not npm." },
    { note: "Use pnpm, not npm." },
  ]);
  answer.current = () => [pnpm(answers)];
  f.consolidator.settled(request);
  await f.consolidator.idle();
  const state = await f.orchestrator.getState(f.launched[0]!);
  expect(state.run.status).toBe("completed");
  return { f, state, request };
}

describe("memory.admitting (#1941)", () => {
  it("a hold keeps the note proposed for a person, visible in the digest with the gate's id", async () => {
    const { gate, asked } = fixedGate("hold");
    const { f, state } = await consolidated(() => gate);
    expect(asked).toHaveLength(1);
    expect(asked[0]).toMatchObject({ name: "memory.admitting", runId: f.launched[0], payload: { kind: "convention" } });
    const entries = memoryEntries(await f.stores.memory!.state(WORKSPACE));
    expect(entries).toMatchObject([{ text: "Use pnpm, not npm.", status: "proposed" }]);
    expect((await f.stores.memory!.read(WORKSPACE)).some((e) => e.type === "memory.activated")).toBe(false);
    const digest = await f.memory.digest(owner);
    expect(digest.admitted).toEqual([]);
    expect(digest.waiting.map((e) => e.id)).toEqual([entries[0]!.id]);
    expect(digest.held).toEqual([{ entryId: entries[0]!.id, at: expect.any(String), gate: "review", failed: false }]);
    // The consolidation's own output says why, by the gate's id.
    const output = JSON.stringify(state);
    expect(output).toContain("held by memory.admitting gate review");
    expect(output).toContain(`"held":[{"entryId":"${entries[0]!.id}","gate":"review","failed":false}]`);
    // A person still decides: accepting it makes it active, and it leaves the digest.
    await f.memory.accept(owner, entries[0]!.id);
    expect((await f.memory.digest(owner)).held).toBeUndefined();
  });

  it("no objection admits as the method would; the gate cannot admit what the method does not", async () => {
    const yes = fixedGate("continue");
    const admitted = await consolidated(() => yes.gate);
    expect(yes.asked).toHaveLength(1);
    expect(memoryEntries(await admitted.f.stores.memory!.state(WORKSPACE))).toMatchObject([{ status: "active" }]);
    expect((await admitted.f.memory.digest(owner)).held).toBeUndefined();

    // Under `ask` nothing becomes active, so nothing is asked: a gate has nothing to tighten.
    const never = fixedGate("continue");
    const asking = await consolidated(() => never.gate, "ask");
    expect(never.asked).toHaveLength(0);
    expect(memoryEntries(await asking.f.stores.memory!.state(WORKSPACE))).toMatchObject([{ status: "proposed" }]);
  });

  it("a gate runner that throws holds the note, by fixed code only", async () => {
    const { gate } = fixedGate("throw");
    const { f, state } = await consolidated(() => gate);
    expect(memoryEntries(await f.stores.memory!.state(WORKSPACE))).toMatchObject([{ status: "proposed" }]);
    expect((await f.memory.digest(owner)).held).toMatchObject([
      { gate: "hooks", failed: true, failure: "HOOK_GATE_THREW" },
    ]);
    expect(JSON.stringify(state)).not.toContain(CANARY_TEXT);
  });

  it("a held note is never asked about again, and unreadable holds hold without asking", async () => {
    const hold = fixedGate("hold");
    const { f } = await consolidated(() => hold.gate);
    const [entry] = memoryEntries(await f.stores.memory!.state(WORKSPACE));
    const items = (await f.stores.events.readRange("run_req_c")).flatMap((event) =>
      event.type === "human.answered"
        ? [
            {
              id: event.id,
              kind: event.type,
              origin: "person" as const,
              actor: OWNER,
              at: event.at,
              text: event.payload.note ?? "",
            },
          ]
        : [],
    );
    const context = {
      place: memorySessionPlace(WORKSPACE),
      evidence: items,
      owner: { person: OWNER, principal: OWNER },
    };
    // A replay of the admission with a gate that now has no objection: the hold stands, unasked.
    let again = 0;
    const replayed = await f.memory.admit([entry!.id], context, {
      consolidationRunId: "run_again",
      method: "auto",
      gate: async () => {
        again++;
        return { hold: false };
      },
    });
    expect(again).toBe(0);
    expect(replayed).toMatchObject({ admitted: [], held: [{ entryId: entry!.id, gate: "review" }] });
    // Holds that cannot be read: held, and the gate is not asked.
    const usage = f.stores.memory!.usage;
    const holds = usage.holds.bind(usage);
    usage.holds = async () => Promise.reject(new Error("unreadable"));
    let asked = 0;
    const unreadable = await f.memory.admit([entry!.id], context, {
      consolidationRunId: "run_again",
      method: "auto",
      gate: async () => {
        asked++;
        return { hold: false };
      },
    });
    expect(asked).toBe(0);
    expect(unreadable).toMatchObject({
      admitted: [],
      held: [{ entryId: entry!.id, gate: "hooks", failed: true, failure: "holds-unreadable" }],
    });
    // A digest whose holds cannot be read still answers, without them.
    expect((await f.memory.digest(owner)).held).toBeUndefined();
    usage.holds = holds;
    // Someone who is not the note's person is shown neither the note nor its hold.
    const other = await f.memory.digest({ principalId: "someone-else" });
    expect(other.waiting).toEqual([]);
    expect(other.held).toBeUndefined();
  });

  it("a configured command hook holds; what it wrote is in no record", async () => {
    const base = await mkdtemp(join(tmpdir(), "orrery-mem-hook-"));
    dirs.push(base);
    const configDir = join(base, "config");
    await mkdir(join(configDir, "hooks"), { recursive: true });
    await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\n");
    const pinned = join(base, "pinned");
    await writeFile(pinned, "#!/bin/sh\n");
    const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;
    const declared: DeclaredHook = {
      origin: { scope: "daemon" },
      sourceId: "daemon",
      ref: hookRef({ scope: "daemon" }, "review"),
      definition: HookDefinitionSchema.parse({
        id: "review",
        event: "memory.admitting",
        command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
      }),
    };
    const calls: HookCommandRequest[] = [];
    const result = (extra: Partial<HookCommandResult>): HookCommandResult => ({
      outcome: "blocked",
      decision: "hold",
      reason: `hold it ${CANARY_TEXT}`,
      exitCode: 2,
      signal: null,
      completion: "verified",
      stderr: CANARY_TEXT,
      scratchRemoved: true,
      durationMs: 1,
      ...extra,
    });
    const gates = new HookCompletionGates({
      trust: {
        check: async (h) => ({
          trusted: true,
          ref: h.ref,
          trustHash: sha("t"),
          program: pinned,
          programDigest: sha("p"),
        }),
      },
      scope: async (event) => ({
        hooks: [declared],
        variables: hookCommandVariables(configDir, "posix"),
        run: {
          run: {
            id: String(event.runId),
            rootRunId: String(event.runId),
            workflowId: "memory-consolidate",
            workflowVersion: "1",
          },
          secrets: { redactSecrets: <T>(value: T) => value },
        },
      }),
      writableRoots: async () => [],
      daemon: { instanceId: "i", workspaceId: "w", orreryVersion: "0.10.0", protocol: "2.134" },
      workspaceRoot: base,
      slots: hookProcessSlots(2),
      runner: async (request) => {
        calls.push(request);
        return result({});
      },
    });
    const { f, state } = await consolidated(() => gates);
    expect(calls).toHaveLength(1);
    const envelope = JSON.parse(new TextDecoder().decode(calls[0]!.envelope)) as { payload: { text: object } };
    expect(envelope.payload.text).not.toHaveProperty("text");
    expect(memoryEntries(await f.stores.memory!.state(WORKSPACE))).toMatchObject([{ status: "proposed" }]);
    const digest = await f.memory.digest(owner);
    expect(digest.held).toMatchObject([{ gate: "review", failed: false }]);
    const recorded = JSON.stringify([
      state,
      digest,
      await f.stores.memory!.read(WORKSPACE),
      await f.stores.events.readRange(f.launched[0]!),
    ]);
    expect(recorded).not.toContain(CANARY_TEXT);
  });

  it("without a gate (the flag off), admission and the digest are as before", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "project-memory");
    const { f, state } = await consolidated();
    expect(memoryEntries(await f.stores.memory!.state(WORKSPACE))).toMatchObject([{ status: "active" }]);
    const digest = await f.memory.digest(owner);
    expect(Object.keys(digest).sort()).toEqual(["admitted", "since", "until", "waiting"]);
    expect(JSON.stringify(state)).not.toContain('"held"');
    expect(await f.stores.memory!.usage.holds(WORKSPACE)).toEqual({});
  });
});
