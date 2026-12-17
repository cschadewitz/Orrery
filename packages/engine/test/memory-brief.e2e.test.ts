/**
 * The project memory brief in a real agent step (#1396): every template receives it, a template
 * may place it itself, the run's record names what was given without its text, routing never
 * sees it, and with no brief source the prompt is as it was.
 */
import { rm } from "node:fs/promises";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  memorySessionPlace,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type MutationActor,
  type OrreryEvent,
} from "@orrery/core";
import { memoryStores, type Stores } from "@orrery/store";
import {
  daemonOwnerPeople,
  LocalWorkspaceProvider,
  MemoryService,
  Orchestrator,
  type MemoryWrite,
} from "../src/index.js";
import { harness } from "./helpers.js";

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const OWNER = "local-owner";
const owner: MutationActor = { principalId: OWNER };
const people = daemonOwnerPeople(OWNER, [OWNER]);

const dirs: string[] = [];
const services: MemoryService[] = [];
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(() => {
  for (const service of services.splice(0)) service.close();
  vi.unstubAllEnvs();
});

const workflow = (prompt: string) => `
id: brief
name: Brief
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: ${JSON.stringify(prompt)}
    produces:
      - { kind: note, path: ".orrery/brief/note.md" }
  remembered: { type: end, outcome: failure }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: remembered, when: "memory != null" }
  - { from: build, to: done }
`;

const note = (text: string, extra: Partial<MemoryWrite> = {}): MemoryWrite => ({
  kind: "convention",
  text,
  place: { kind: "project", workspace: WORKSPACE },
  visibility: "shareable",
  ...extra,
});

async function setup(prompt: string, withBrief: boolean) {
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow(prompt), "brief.yaml"));
  const stores = memoryStores();
  const h = await harness({ kinds: { note: [{ data: { status: "done" }, body: "noted" }] } }, { workflows, stores });
  dirs.push(h.dir);
  const memory = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people,
  });
  services.push(memory);
  await memory.add(owner, note("Run the linter before committing."));
  if (withBrief) h.orchestrator.memoryBrief = (step) => memory.briefForRun(step.runId, memorySessionPlace(WORKSPACE));
  return { h, stores, memory };
}

const turnStarted = async (stores: Stores, runId: string) =>
  (await stores.events.read(runId)).find(
    (e): e is Extract<OrreryEvent, { type: "agent.turn.started" }> => e.type === "agent.turn.started",
  )!;

describe("the brief in an agent step", () => {
  it("reaches a template that never mentions memory, once, and is recorded by id and hash only", async () => {
    const { h, stores } = await setup("Build the login form.", true);
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    // Routing never saw memory: the `when: memory != null` edge was not taken.
    expect(state.run.outcome).toBe("success");
    const prompt = (await h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    expect(prompt).toContain("What Orrery remembers for this work");
    expect(prompt.split("Run the linter before committing.")).toHaveLength(2);
    // The brief comes after the task and before Orrery's deliverable instructions.
    expect(prompt.indexOf("What Orrery remembers")).toBeGreaterThan(prompt.indexOf("Build the login form."));
    expect(prompt.indexOf("What Orrery remembers")).toBeLessThan(prompt.indexOf("Use only the explicitly supplied"));
    const started = await turnStarted(stores, state.run.id);
    expect(started.payload.memory?.entries).toHaveLength(1);
    expect(started.payload.memory?.hash).toMatch(/^[0-9a-f]{64}$/);
    const log = JSON.stringify(await stores.events.read(state.run.id));
    expect(log).not.toContain("Run the linter before committing.");
    // A prompt rendered with a brief is withheld from the public preview whole.
    expect(started.payload.promptPreview).toBe("[REDACTED]");
  });

  it("is placed where a template asks for it, and not sent twice", async () => {
    const { h, stores } = await setup("Context first:\n{{ memory }}\nNow build the login form.", true);
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    const prompt = (await h.prompts()).find((p) => p.text.includes("Now build the login form."))!.text;
    expect(prompt.split("What Orrery remembers")).toHaveLength(2);
    expect(prompt.indexOf("What Orrery remembers")).toBeLessThan(prompt.indexOf("Now build the login form."));
    expect(JSON.stringify(await stores.events.read(state.run.id))).not.toContain("Run the linter");
  });

  it("never passes the brief through the template engine: a transform or a repeat cannot alter or duplicate it", async () => {
    const { h, stores } = await setup(
      "First {{ memory }} then {{ upper(memory) }} and {{ memory }} again.\nNow build the login form.",
      true,
    );
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    const prompt = (await h.prompts()).find((p) => p.text.includes("Now build the login form."))!.text;
    // Once, verbatim, at the first placement; no transformed copy of its text anywhere.
    expect(prompt.split("What Orrery remembers")).toHaveLength(2);
    expect(prompt.toUpperCase().split("RUN THE LINTER BEFORE COMMITTING.")).toHaveLength(2);
    expect(prompt.indexOf("What Orrery remembers")).toBeLessThan(prompt.indexOf(" then "));
    const started = await turnStarted(stores, state.run.id);
    expect(started.payload.promptPreview).toBe("[REDACTED]");
    expect(started.payload.memory?.entries).toHaveLength(1);
    expect(JSON.stringify(await stores.events.read(state.run.id)).toUpperCase()).not.toContain("RUN THE LINTER");
  });

  it("records a receipt only on a turn whose prompt held the brief, not on a follow-up", async () => {
    const workflows = new WorkflowRegistry();
    workflows.register(parseWorkflow(workflow("Build the login form."), "brief.yaml"));
    const stores = memoryStores();
    // The first turn delivers nothing, so Orrery asks again with a follow-up prompt.
    const h = await harness(
      { kinds: { note: [{ skip: true }, { data: { status: "done" }, body: "noted" }] } },
      { workflows, stores },
    );
    dirs.push(h.dir);
    const memory = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people,
    });
    services.push(memory);
    await memory.add(owner, note("Run the linter before committing."));
    h.orchestrator.memoryBrief = (step) => memory.briefForRun(step.runId, memorySessionPlace(WORKSPACE));
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    const turns = (await stores.events.read(state.run.id)).filter(
      (e): e is Extract<OrreryEvent, { type: "agent.turn.started" }> => e.type === "agent.turn.started",
    );
    expect(turns.map((t) => t.payload.followUp)).toEqual([0, 1]);
    expect(turns[0]!.payload.memory?.entries).toHaveLength(1);
    for (const turn of turns.slice(1)) expect(turn.payload.memory).toBeUndefined();
  });

  it("without a brief source, the prompt is the one Orrery sends today", async () => {
    const plain = await setup("Build the login form.", false);
    const given = await setup("Build the login form.", true);
    await plain.h.orchestrator.startAndRun({ workflowId: "brief" });
    const state = await given.h.orchestrator.startAndRun({ workflowId: "brief" });
    const without = (await plain.h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    const withBrief = (await given.h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    expect(without).not.toContain("What Orrery remembers");
    const brief = (await given.memory.briefForRun(state.run.id, memorySessionPlace(WORKSPACE)))!.text;
    // The receipt counts the brief it holds, in UTF-8 bytes (#1400), and never carries its text.
    const receipt = (await turnStarted(given.stores, state.run.id)).payload.memory!;
    expect(receipt.bytes).toBe(Buffer.byteLength(brief, "utf8"));
    expect(JSON.stringify(receipt)).not.toContain("linter");
    // The same prompt with the brief taken out, once the per-run paths are made the same.
    const same = (text: string, dir: string, runId: string) =>
      text
        .replaceAll(dir, "<dir>")
        .replaceAll(runId, "<run>")
        .replace(/step_[0-9A-Z]+/g, "<step>");
    const plainRun = (await plain.h.orchestrator.listRuns())[0]!;
    expect(same(withBrief.replace(`\n\n${brief}`, ""), given.h.dir, state.run.id)).toBe(
      same(without, plain.h.dir, plainRun),
    );
  });

  it("a brief that cannot be composed leaves the step without one instead of failing it", async () => {
    const { h, stores } = await setup("Build the login form.", false);
    h.orchestrator.memoryBrief = () => Promise.reject(new Error("home will not open"));
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    const prompt = (await h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    expect(prompt).not.toContain("What Orrery remembers");
    expect((await turnStarted(stores, state.run.id)).payload.memory).toBeUndefined();
  });

  it("leaves out a private entry without the allowance", async () => {
    const { h, stores, memory } = await setup("Build the login form.", true);
    // A private entry (no allowance) and one for another workspace do not reach it.
    await memory.add(owner, note("A private note.", { visibility: "private" }));
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    const prompt = (await h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    expect(prompt).not.toContain("A private note.");
    expect((await turnStarted(stores, state.run.id)).payload.memory?.entries).toHaveLength(1);
  });
});

describe("scope, end to end (#1396)", () => {
  // A run whose actor is sealed with its inputs, as the daemon records it.
  const run = async (stores: Stores, runId: string, actor: string) => {
    await stores.execution.putInputs({
      runId,
      workflowId: "wf",
      workflowVersion: "1",
      vars: {},
      sensitiveNames: [],
      secrets: [],
    });
    await stores.events.append({
      type: "run.created",
      runId,
      payload: {
        workflowId: "wf",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/w" },
        vars: {},
        actor: { principalId: actor, credentialId: `cred-${actor}` },
      },
    });
  };

  it("a user's repo A entry reaches neither their session in repo B nor another principal's in repo A", async () => {
    const stores = memoryStores();
    const repoA = "https://github.com/acme/a";
    const repoB = "https://github.com/acme/b";
    const memory = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people,
      repo: () => memorySessionPlace(WORKSPACE, repoA).repo,
    });
    services.push(memory);
    await run(stores, "run_owner", OWNER);
    await run(stores, "run_bot", "adapter-bot");
    const a = memorySessionPlace(WORKSPACE, repoA);
    await memory.add(owner, note("Repo A uses pnpm.", { owner: "user", place: { kind: "repo", repo: a.repo! } }));
    const text = async (runId: string, remote: string, allowPrivate = true) =>
      (await memory.briefForRun(runId, memorySessionPlace(WORKSPACE, remote), { allowPrivate }))?.text ?? "";
    expect(await text("run_owner", repoA)).toContain("Repo A uses pnpm.");
    expect(await text("run_owner", repoB)).not.toContain("Repo A uses pnpm.");
    expect(await text("run_bot", repoA)).not.toContain("Repo A uses pnpm.");
    // A private entry does not reach a workspace without the allowance.
    await memory.add(owner, note("Shared but private.", { visibility: "private" }));
    expect(await text("run_owner", repoA, true)).toContain("Shared but private.");
    expect(await text("run_owner", repoA, false)).not.toContain("Shared but private.");
  });

  it("forgetting an entry leaves past runs with its id and the brief's hash, never its text", async () => {
    const { h, stores, memory } = await setup("Build the login form.", true);
    const state = await h.orchestrator.startAndRun({ workflowId: "brief" });
    const given = (await turnStarted(stores, state.run.id)).payload.memory!;
    await memory.forget(owner, given.entries[0]!.id);
    const after = await turnStarted(stores, state.run.id);
    expect(after.payload.memory).toEqual(given);
    expect(JSON.stringify(await stores.events.read(state.run.id))).not.toContain("Run the linter");
    expect(JSON.stringify(await stores.memory!.read(WORKSPACE))).not.toContain("Run the linter");
  });
});

describe("delegated workers (#1396 leaves them to #1410)", () => {
  it("compose no brief for a delegating agent, so neither its prompt nor its task holds one", async () => {
    const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
    registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused" }));
    registry.addAgent(
      AgentSpecSchema.parse({
        id: "remote-a",
        type: "orrery-daemon",
        profile: "box-a",
        workflow: "remote-task",
        command: "unused",
      }),
    );
    const workflows = new WorkflowRegistry();
    for (const id of ["local-a", "remote-a"])
      workflows.register(
        parseWorkflow(`
id: to-${id}
name: to-${id}
start: work
nodes:
  work: { type: agent, agent: ${id}, prompt: "Go. {{ memory }}" }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
      );
    const sent: { agentId: string; prompt: string; task: string | undefined }[] = [];
    const orchestrator = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: registry,
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      sessionFactory: async (o: OpenSessionOptions) => {
        const session: AgentSession = {
          id: `sess_${sent.length}`,
          agentId: o.agent.id,
          hostId: o.host.id,
          cwd: o.cwd,
          acpSessionId: "acp",
          closed: new Promise<void>(() => {}),
          terminated: Promise.resolve(),
          configOptions: [],
          setConfigOption: async () => [],
          prompt: async (prompt, options) => {
            sent.push({
              agentId: o.agent.id,
              prompt: typeof prompt === "string" ? prompt : JSON.stringify(prompt),
              task: options?.turn?.task,
            });
            return { stopReason: "end_turn" as const, durationMs: 1 };
          },
          onUpdate: () => () => {},
          cancel: async () => {},
          close: async () => {},
        };
        return session;
      },
    });
    const text =
      "## What Orrery remembers for this work\n\n- [convention · stated · today · from statement] Parent note.";
    const composed = vi.fn(async () => ({
      text,
      tokens: 30,
      entries: [{ id: "mem_parent", revision: "r" }],
      hash: "0".repeat(64),
      omitted: { over: 0, private: 0, core: 0 },
    }));
    orchestrator.memoryBrief = composed;
    const remote = await orchestrator.startAndRun({ workflowId: "to-remote-a" });
    expect(remote.run.status, JSON.stringify(remote.run.error)).toBe("completed");
    expect(composed).not.toHaveBeenCalled();
    const toRemote = sent.find((s) => s.agentId === "remote-a")!;
    expect(toRemote.prompt).not.toContain("Parent note.");
    expect(toRemote.task ?? "").not.toContain("Parent note.");
    expect(toRemote.prompt).not.toContain("orrery-memory-");
    // The same workflow on a local agent is told.
    await orchestrator.startAndRun({ workflowId: "to-local-a" });
    expect(composed).toHaveBeenCalledTimes(1);
    expect(sent.find((s) => s.agentId === "local-a")!.prompt).toContain("Parent note.");
  });
});
