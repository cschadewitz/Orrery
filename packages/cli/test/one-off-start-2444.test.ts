// Starting an approved one-off workflow without registering it (#2444), on a real configuration
// directory, file stores and daemon wiring. A restart is a second bootstrap over the same directory.
import { cp, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  checkOneOffWorkflow,
  oneOffReach,
  oneOffWorkflowId,
  parseOrreryConfig,
  silentLogger,
  type OrreryEvent,
} from "@orrery/core";
import {
  Authorizer,
  ConfigModel,
  ControlModel,
  CredentialStore,
  daemonExecutionRuntime,
  oneOffStart,
  ONE_OFF_START_PERMISSIONS,
  orchestratorResolver,
  OwnershipStore,
  ReadModel,
  startDaemon,
  type OneOffStartInput,
  type Permission,
} from "@orrery/daemon";
import { PausingHumanInput, readAdmissionExecutionStatus, SessionSlots, workflowRevision } from "@orrery/engine";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorOneOffActionArgsSchema,
  CoordinatorThreadResultSchema,
  PROTOCOL_VERSION,
  type ResponseMessage,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedAgentSpec, scriptedCoordinatorFactory, type ScriptedCoordinatorRecord } from "@orrery/testing";
import { AdmissionRetryModel } from "../../daemon/src/admission-retry.js";
import type { DirectAdmissionService } from "../../engine/src/direct-admission.js";
import type { RegisteredRetryClaims } from "../../engine/src/admission-retry.js";
import type { RequestSubmissionService } from "../../engine/src/program/request-submission.js";
import { bootstrap } from "../src/bootstrap.js";

const WORKSPACE = "00000000-0000-4000-8000-000000000001";
const VIA = { coordinator: "thr_01J00000000000000000000000", action: "act_1" };
const cleanups: (() => Promise<unknown>)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "one-off-workflows");
});
afterEach(async () => {
  for (const close of cleanups.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const workflow = (id: string, step: string) =>
  `id: ${id}\nname: ${id}\nversion: "1"\nstart: s\nnodes:\n  s: { type: start }\n  x: ${step}\n  e: { type: end }\nedges: [{ from: s, to: x }, { from: x, to: e }]\n`;
const LOOKALIKE = `orrery-one-off-${"0".repeat(32)}`;

async function configuration() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-one-off-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  await writeFile(join(dir, "inner.yaml"), workflow("inner", "{ type: set, vars: { inner: 1 } }"));
  await writeFile(join(dir, "child.yaml"), workflow("child", "{ type: subworkflow, workflow: inner }"));
  await writeFile(join(dir, "mine.yaml"), workflow(LOOKALIKE, "{ type: set, vars: { mine: 1 } }"));
  return dir;
}

/** One daemon process over `dir`. */
async function world(dir: string, playbook: unknown = {}) {
  const written = {
    hosts: [{ id: "local", type: "local" }],
    agents: [
      {
        ...scriptedAgentSpec({
          playbookJson: { kinds: { notes: [{ body: "done" }] }, ...(playbook as object) },
          stateFile: join(dir, ".orrery-test-agent.json"),
          promptLog: join(dir, ".orrery-test-prompts.log"),
        }),
        id: "worker",
      },
    ],
    program: { workflow: "child", itemWorkflow: "child" },
    workflows: ["*.yaml"],
    templates: [],
  };
  const config = parseOrreryConfig(written);
  // Named so that the `*.yaml` pattern above does not take it for a workflow.
  const configFile = join(dir, "orrery.config.yml");
  await writeFile(configFile, JSON.stringify(written));
  const app = await bootstrap({ configDir: dir, config, logger: silentLogger });
  const { orchestrator } = app;
  orchestrator.humanInput = new PausingHumanInput();
  const generations = app.generations;
  const credentials = new CredentialStore({ file: join(dir, ".orrery-test-credentials.json") });
  const ownership = new OwnershipStore(join(dir, ".orrery-test-ownership.json"));
  const runtime = daemonExecutionRuntime({
    instanceId: "one-off-test",
    workspaceId: WORKSPACE,
    orchestrator,
    credentials,
    ownership,
  });
  cleanups.push(async () => runtime.close());
  orchestrator.liveInput = runtime;
  orchestrator.admissionExecution = { authorize: (policy) => runtime.authorizeAdmissionExecution(policy) };
  const driven: Promise<unknown>[] = [];
  const admissions = new AdmissionRetryModel({
    claims: app.retryClaims as RegisteredRetryClaims,
    direct: app.directAdmissions as DirectAdmissionService,
    requests: app.program.submissions as RequestSubmissionService,
    checkpoints: app.checkpointAdmissions,
    orchestrator,
    execute: async (runId, authority) => {
      const task = runtime.withResumeAuthority(runId, authority, () => orchestrator.run(runId));
      driven.push(task);
      await task;
    },
    executionFailed: () => {},
  });
  const start = oneOffStart({
    workspaceId: WORKSPACE,
    authorizer: new Authorizer({ resolver: orchestratorResolver(orchestrator), ownership }),
    principal: async ({ credentialId }) => {
      const now = credentials.current(credentialId!);
      if (!now.ok) throw Object.assign(new Error("revoked"), { code: "AUTH_INVALID" });
      return now.principal;
    },
    admissions,
    generations,
    workflows: orchestrator.stores.workflows,
  });
  /** What the gateway passes for an approved action: everything read from the configuration in use. */
  const approved = (
    approver: OneOffStartInput["approver"],
    graph: Record<string, unknown> = GRAPH,
  ): OneOffStartInput => {
    const context = generations.validationContext();
    const inputs = { area: "app" };
    const checked = checkOneOffWorkflow({ graph, inputs }, context);
    if (!checked.ok) throw new Error(JSON.stringify(checked.validation.errors));
    return {
      task: "Tidy up",
      graph,
      inputs,
      turnLimit: { max: 9 },
      graphRevision: checked.revision,
      configGeneration: generations.current.snapshot.id,
      workflows: oneOffReach(checked.graph, context.workflow).reached.map(({ definition }) => ({
        id: definition.id,
        version: definition.version,
        revision: workflowRevision(definition),
      })),
      approver,
      via: VIA,
      check: () => {},
    };
  };
  const reads = new ReadModel({ orchestrator });
  const serve = async (more: Partial<Parameters<typeof startDaemon>[0]> = {}) => {
    const daemon = await startDaemon({
      orreryVersion: "test",
      workspaceId: WORKSPACE,
      submissionWorkspaceId: WORKSPACE,
      identity: { workspaceId: WORKSPACE, instanceId: "00000000-0000-4000-8000-000000000002" },
      capabilities: [],
      reads,
      control: new ControlModel({ orchestrator, reads }),
      config: new ConfigModel({ generations, configDir: dir, configFile }),
      source: orchestrator,
      operatorSources: { events: orchestrator.stores.events, generations },
      admissionRetries: admissions,
      auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator) },
      ...more,
    });
    cleanups.push(() => daemon.close());
    return async (token: string, method: string, params: unknown = {}) =>
      (await (
        await fetch(`${daemon.url}/rpc`, {
          method: "POST",
          headers: { authorization: `Bearer ${token}` },
          body: JSON.stringify({ kind: "request", id: 1, method, params }),
        })
      ).json()) as ResponseMessage;
  };
  return { dir, app, orchestrator, generations, credentials, ownership, admissions, driven, start, approved, serve };
}
type World = Awaited<ReturnType<typeof world>>;

async function owner(w: World) {
  const issued = await w.credentials.issue({ principal: "owner", preset: "owner" });
  return { token: issued.token, approver: { principalId: "owner", credentialId: issued.credential.id } };
}

const line = (steps: Record<string, unknown>) => {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const work = {
  type: "agent",
  agent: "worker",
  prompt: "Tidy {{ vars.area }}",
  produces: [{ kind: "notes", path: "notes.md" }],
};
/** Two branches, one of them a published workflow that runs another, then a gate, then an agent. */
const GRAPH = {
  ...line({
    both: { type: "parallel", branches: { a: { graph: line({ work }) }, b: { workflow: "child" } } },
    ask: { type: "gate", question: "Go on?", options: ["yes", "no"] },
    after: work,
  }),
  inputSchema: { fields: { area: { type: "string", required: true } } },
};
const QUICK = {
  ...line({ x: { type: "set", vars: { y: 1 } } }),
  inputSchema: { fields: { area: { type: "string", required: true } } },
};

/** The configuration's own files, whole. */
const files = async (dir: string) =>
  Object.fromEntries(
    await Promise.all(
      (await readdir(dir))
        .filter((f) => !f.startsWith("."))
        .map(async (f) => [f, await readFile(join(dir, f), "utf8")]),
    ),
  ) as Record<string, string>;
const created = async (w: World, runId: string) => {
  const [first] = await w.orchestrator.stores.events.readRange(runId, { limit: 1 });
  return first as Extract<OrreryEvent, { type: "run.created" }>;
};
const roots = async (w: World) => {
  const ids = await w.orchestrator.listRuns();
  const all = await Promise.all(ids.map(async (id) => ({ id, first: await created(w, id) })));
  return all.filter(({ first }) => first && !first.payload.parentRunId).map(({ id }) => id);
};

describe("an approved one-off workflow", () => {
  it("runs branches, a published workflow and agents, and goes on from its gate after a restart", async () => {
    const dir = await configuration();
    const first = await world(dir);
    const { approver } = await owner(first);
    const before = {
      files: await files(dir),
      snapshot: structuredClone(first.generations.current.snapshot),
      list: first.app.workflows.list().map((w) => w.id),
    };
    const input = first.approved(approver);
    const answer = await first.start(input);
    expect(answer).toMatchObject({ state: "started" });
    if (answer.state !== "started") return;
    const { runId } = answer;
    await vi.waitFor(() => expect(first.driven).toHaveLength(1));
    await Promise.all(first.driven);
    expect((await first.orchestrator.getSummary(runId)).status).toBe("paused");

    const id = oneOffWorkflowId(VIA.action, input.graphRevision);
    expect((await created(first, runId)).payload).toMatchObject({
      workflowId: id,
      actor: { principalId: "owner" },
      coordinator: { workspaceId: WORKSPACE, threadId: VIA.coordinator, actionId: VIA.action, attribution: "verified" },
      oneOff: { task: "Tidy up", graphRevision: input.graphRevision },
      turnLimit: { max: 9 },
    });
    expect(first.ownership.owner(runId)).toBe("owner");

    const later = await world(dir);
    const [question] = await later.orchestrator.pendingInputs(runId);
    await later.orchestrator.answer(question!.id, "yes", runId);
    const ended = await later.orchestrator.resume(runId);
    expect(ended.run).toMatchObject({ status: "completed", oneOff: { task: "Tidy up" } });
    const prompts = await readFile(join(dir, ".orrery-test-prompts.log"), "utf8");
    expect(prompts.match(/Tidy app/g)).toHaveLength(2);
    // Only the root is marked: its children are its own graphs and the published workflows.
    const summaries = await later.orchestrator.listRunSummaries();
    expect(summaries.filter((s) => s.oneOff).map((s) => s.id)).toEqual([runId]);
    expect(summaries.map((s) => s.workflowId)).toEqual(expect.arrayContaining([id, "child", "inner"]));

    expect(await files(dir)).toEqual(before.files);
    expect(first.generations.current.snapshot).toEqual(before.snapshot);
    for (const w of [first, later]) {
      expect(w.app.workflows.list().map((one) => one.id)).toEqual(before.list);
      expect(w.generations.current.workflows.has(id)).toBe(false);
    }
  });

  it("asks at its turn limit, across its branches and a restart, and ends when it is told to stop", async () => {
    const dir = await configuration();
    const w = await world(dir);
    const { approver } = await owner(w);
    // Two branches that each prompt their agent without end.
    const loop = {
      start: "start",
      nodes: { start: { type: "start" }, work, end: { type: "end" } },
      edges: [
        { from: "start", to: "work" },
        { from: "work", to: "end", when: "vars.area == 'never'" },
        { from: "work", to: "work" },
      ],
    };
    const graph = {
      ...line({ both: { type: "parallel", branches: { a: { graph: loop }, b: { graph: loop } } } }),
      inputSchema: GRAPH.inputSchema,
    };
    const answer = await w.start({ ...w.approved(approver, graph), turnLimit: { max: 3 } });
    if (answer.state !== "started") throw new Error(JSON.stringify(answer));
    const { runId } = answer;
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    const prompts = async () =>
      (await readFile(join(dir, ".orrery-test-prompts.log"), "utf8")).match(/Tidy app/g)?.length;
    expect((await w.orchestrator.getSummary(runId)).status).toBe("paused");
    expect(await prompts()).toBe(3);

    const later = await world(dir);
    expect(await later.orchestrator.turnLimitState(runId)).toEqual({ max: 3, allowed: 3, used: 3, stopped: false });
    const [asked] = await later.orchestrator.pendingInputs();
    expect(asked).toMatchObject({ context: { turnLimit: { used: 3, allowed: 3, more: 3 } } });
    await later.orchestrator.answer(asked!.id, "stop");
    expect((await later.orchestrator.resume(runId)).run.status).toBe("cancelled");
    expect(await prompts()).toBe(3);
  });

  it("answers the same run when it is asked again", async () => {
    const w = await world(await configuration());
    const input = w.approved((await owner(w)).approver, QUICK);
    const first = await w.start(input);
    expect(first).toMatchObject({ state: "started" });
    expect(await w.start(input)).toEqual(first);
    expect(await roots(w)).toHaveLength(1);
  });
});

describe("a start that is refused", () => {
  const cases: [string, (input: OneOffStartInput, w: World) => Partial<OneOffStartInput>, string][] = [
    ["a changed graph", () => ({ graph: { ...QUICK, vars: { more: 1 } } }), "WORKFLOW_INVALID"],
    ["a graph that is not valid", () => ({ graph: { ...QUICK, hooks: [] } }), "WORKFLOW_INVALID"],
    ["an input the graph does not take", () => ({ inputs: { area: 3 } }), "WORKFLOW_INVALID"],
    ["another configuration generation", () => ({ configGeneration: "earlier" }), "CONFIG_STALE"],
    [
      "a lapsed approval",
      () => ({
        check: () => {
          throw Object.assign(new Error("the approval lapsed"), { code: "lapsed" });
        },
      }),
      "lapsed",
    ],
    ["a published workflow nobody approved", (input) => ({ workflows: input.workflows.slice(1) }), "WORKFLOW_INVALID"],
    [
      "a published workflow below another at a different revision",
      ({ workflows }) => ({ workflows: workflows.map((w) => (w.id === "inner" ? { ...w, revision: "old" } : w)) }),
      "WORKFLOW_INVALID",
    ],
  ];
  it.each(cases)("%s", async (_, change, code) => {
    const w = await world(await configuration());
    const input = w.approved((await owner(w)).approver, line({ sub: { type: "subworkflow", workflow: "child" } }));
    const quick = w.approved(input.approver, QUICK);
    const from = code === "WORKFLOW_INVALID" && change(input, w).workflows ? input : quick;
    expect(await w.start({ ...from, ...change(from, w) })).toMatchObject({ state: "refused", code });
    expect(await w.orchestrator.listRuns()).toEqual([]);
    const id = oneOffWorkflowId(VIA.action, from.graphRevision);
    expect(await w.orchestrator.stores.workflows.versions(id)).toEqual([]);
    // Nothing was used up: the approved start still works.
    expect(await w.start(from)).toMatchObject({ state: "started" });
  });

  it("a nested published workflow edited after the approval", async () => {
    const dir = await configuration();
    const w = await world(dir);
    const { approver } = await owner(w);
    const graph = line({ sub: { type: "subworkflow", workflow: "child" } });
    const old = { ...w.approved(approver, graph), inputs: {} };
    const edited = workflow("inner", "{ type: set, vars: { inner: 2 } }").replace('"1"', '"2"');
    await writeFile(join(dir, "inner.yaml"), edited);
    const now = await world(dir);
    expect(await now.start(old)).toMatchObject({ state: "refused", code: "CONFIG_STALE" });
    const stale = { ...old, configGeneration: now.generations.current.snapshot.id };
    expect(await now.start(stale)).toMatchObject({
      state: "refused",
      code: "WORKFLOW_INVALID",
      message: expect.stringContaining("published workflow") as string,
    });
    expect(await now.orchestrator.listRuns()).toEqual([]);
  });

  it("an approver who lacks a grant", async () => {
    const w = await world(await configuration());
    const scope = { workflows: "*" as const, runs: "all" as const };
    for (const missing of ONE_OFF_START_PERMISSIONS) {
      const permissions = ["runs.read" as const, ...ONE_OFF_START_PERMISSIONS.filter((p) => p !== missing)];
      const { credential } = await w.credentials.issue({ principal: missing, permissions, scope });
      const input = w.approved({ principalId: missing, credentialId: credential.id }, QUICK);
      expect(await w.start(input)).toMatchObject({ state: "refused", code: "AUTH_FORBIDDEN" });
    }
    expect(await w.orchestrator.listRuns()).toEqual([]);
  });

  it("is not called refused when the action already has a run its approver may no longer read", async () => {
    const w = await world(await configuration());
    const { approver } = await owner(w);
    const input = w.approved(approver, QUICK);
    expect(await w.start(input)).toMatchObject({ state: "started" });
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    await w.credentials.revoke(approver.credentialId);
    // Neither the run nor its receipt is named to someone who may not read them.
    expect(await w.start(input)).toEqual({ state: "unknown", message: expect.any(String) as string });
    expect(await w.orchestrator.listRuns()).toHaveLength(1);
    // An action that never started anything is refused, whoever asks.
    const other = { ...input, via: { ...input.via, action: "act_2" } };
    expect(await w.start(other)).toMatchObject({ state: "refused", code: "AUTH_INVALID" });
  });

  it.each(["ORRERY_EXPERIMENTAL", "ORRERY_INCUBATING"])("with %s off", async (name) => {
    const w = await world(await configuration());
    const input = w.approved((await owner(w)).approver, QUICK);
    vi.stubEnv(name, "");
    expect(await w.start(input)).toMatchObject({ state: "refused" });
    expect(await w.orchestrator.listRuns()).toEqual([]);
  });
});

describe("a one-off workflow the coordinator proposes (#2445)", () => {
  /** A daemon that starts what is approved with its own admission, as `orrery serve` wires it. */
  async function proposed(
    w: World,
    graph: Record<string, unknown>,
    more: Parameters<World["serve"]>[0] = {},
    /** Awaited as the daemon's own start captures the graph, before its first write. */
    during: { capture?: () => Promise<unknown> } = {},
  ) {
    const COORD = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
    const records: ScriptedCoordinatorRecord[] = [];
    const args = { task: "Tidy up", graph, inputs: { area: "app" }, maxTurns: 3 };
    const { orchestrator, generations } = w;
    const { token, approver } = await owner(w);
    const captureUnlisted: typeof generations.captureUnlisted = async (define) => {
      await during.capture?.();
      return generations.captureUnlisted(define);
    };
    const call = await w.serve({
      ...more,
      coordinatorSource: {
        service: {
          journal: new InMemoryCoordinatorJournal(),
          config: () => ({
            agent: COORD.id,
            maxLiveSessions: 1,
            idleCloseMinutes: 10,
            approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
            mandates: { maxActions: 20, maxHours: 24 },
          }),
          host: {
            sessionFactory: scriptedCoordinatorFactory({
              turns: [[{ call: "run_one_off_workflow", arguments: args }, { say: "Approve it." }], [{ say: "Seen." }]],
              onOpen: (record) => records.push(record),
            }),
            agents: () => new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(COORD),
            slots: new SessionSlots(),
            scratchRoot: join(w.dir, ".orrery-test-scratch"),
          },
          oneOff: {
            material: () => generations.current,
            context: () => generations.validationContext(),
            permissionFiles: [],
            launch: {
              generations: { captureUnlisted, validationContext: (m) => generations.validationContext(m) },
              workflows: orchestrator.stores.workflows,
            },
          },
        },
      },
    });
    const ok = async (method: string, params: unknown = {}) => {
      const answer = await call(token, method, params);
      if (!answer.ok) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
      return answer.result;
    };
    const { thread } = (await ok("coordinator.threads.open")) as { thread: { id: string } };
    const threadId = thread.id;
    const turn = async (text: string) => {
      await ok("coordinator.send", { threadId, text });
      await vi.waitFor(async () => {
        const now = CoordinatorThreadResultSchema.parse(await ok("coordinator.threads.get", { threadId }));
        expect(now.thread.runningTurn).toBeUndefined();
      });
    };
    await turn("tidy up");
    const { actions } = CoordinatorActionsListResultSchema.parse(await ok("coordinator.actions.list", { threadId }));
    const approve = async () => {
      const [{ id: actionId, argsDigest }] = actions as [(typeof actions)[number]];
      const decided = await ok("coordinator.actions.decide", { threadId, actionId, decision: "approve", argsDigest });
      return (decided as { action: Record<string, unknown> }).action;
    };
    return { ok, turn, records, actions, approve, threadId, approver };
  }

  it("runs once one card is approved, as the approver, and nothing is published", async () => {
    const w = await world(await configuration());
    const before = { files: await files(w.dir), list: w.app.workflows.list().map((one) => one.id) };
    const c = await proposed(w, GRAPH);
    expect(c.actions).toHaveLength(1);
    expect(await w.orchestrator.listRuns()).toEqual([]);

    const action = await c.approve();
    const [runId, ...others] = await roots(w);
    expect(others).toEqual([]);
    expect(action).toMatchObject({ status: "executed", outcome: "ok", receipt: runId });
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    expect((await w.orchestrator.getSummary(runId!)).status).toBe("paused");
    expect((await created(w, runId!)).payload).toMatchObject({
      actor: { principalId: "owner" },
      coordinator: { threadId: c.threadId, actionId: c.actions[0]!.id, attribution: "verified" },
      oneOff: { task: "Tidy up" },
      turnLimit: { max: 3 },
    });
    expect(w.ownership.owner(runId!)).toBe("owner");
    await c.turn("how is it going?");
    expect(c.records.flatMap((r) => r.prompts).at(-1)).toContain(`run ${runId}`);
    expect(await files(w.dir)).toEqual(before.files);
    expect(w.app.workflows.list().map((one) => one.id)).toEqual(before.list);
  });

  it("starts nothing while the daemon admits no new work", async () => {
    const w = await world(await configuration());
    let open = true;
    const c = await proposed(w, QUICK, { newAdmissionOpen: () => open });
    open = false;
    expect(await c.approve()).toMatchObject({ outcome: "failed", attempted: false });
    expect(await w.orchestrator.listRuns()).toEqual([]);
  });

  it("starts nothing when the approver's credential is revoked after the card was raised", async () => {
    const nothing = async (w: World, action: { id: string; args?: unknown }) => {
      expect(await w.orchestrator.listRuns()).toEqual([]);
      const { graphRevision } = CoordinatorOneOffActionArgsSchema.parse(action.args).checked;
      expect(await w.orchestrator.stores.workflows.versions(oneOffWorkflowId(action.id, graphRevision))).toEqual([]);
    };
    // Before the approval: it is not taken.
    const early = await world(await configuration());
    const refused = await proposed(early, QUICK);
    await early.credentials.revoke(refused.approver.credentialId);
    await expect(refused.approve()).rejects.toThrow("AUTH_INVALID");
    await nothing(early, refused.actions[0]!);

    // After it: inside the daemon's own start, past its first look at the credential.
    const late = await world(await configuration());
    const during: { capture?: () => Promise<unknown> } = {};
    const c = await proposed(late, QUICK, {}, during);
    during.capture = vi.fn(() => late.credentials.revoke(c.approver.credentialId));
    expect(await c.approve()).toMatchObject({ outcome: "failed", attempted: false, code: "AUTH_INVALID" });
    expect(during.capture).toHaveBeenCalledTimes(1);
    await nothing(late, c.actions[0]!);
  });

  it("is not offered by a daemon without retry-safe admission", async () => {
    const w = await world(await configuration());
    const c = await proposed(w, QUICK, { submissionWorkspaceId: undefined });
    expect(c.actions).toEqual([]);
    const { tools } = (await c.ok("coordinator.tools.list", { threadId: c.threadId })) as { tools: { name: string }[] };
    expect(tools.map((t) => t.name).filter((name) => name.includes("one_off"))).toEqual(["check_one_off_workflow"]);
  });
});

describe("the recorded workflow", () => {
  async function started() {
    const w = await world(await configuration());
    const { token, approver } = await owner(w);
    const input = w.approved(approver, QUICK);
    const answer = await w.start(input);
    if (answer.state !== "started") throw new Error(JSON.stringify(answer));
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    const id = oneOffWorkflowId(VIA.action, input.graphRevision);
    return { ...w, w, token, input, runId: answer.runId, id, call: await w.serve() };
  }

  it("starts no other way", async () => {
    const { w, id, call, token, orchestrator, generations, input } = await started();
    const at = { workflowId: id, workflowVersion: "1", vars: { area: "app" } };
    const refused = { ok: false, error: { message: expect.stringContaining("starts no other way") as string } };
    expect(await call(token, "runs.start", at)).toMatchObject(refused);
    expect(await call(token, "runs.admit", { ...at, idempotencyKey: "a" })).toMatchObject(refused);
    const origin = {
      workspaceId: "00000000-0000-4000-8000-000000000009",
      runId: "run_00000000-0000-4000-8000-000000000009",
    };
    expect(await call(token, "runs.admit", { ...at, origin, idempotencyKey: "b" })).toMatchObject(refused);
    // Nor by saying it is one.
    const oneOff = { task: "Tidy up", graphRevision: input.graphRevision };
    for (const method of ["runs.start", "runs.admit"])
      expect(await call(token, method, { ...at, oneOff })).toMatchObject({
        ok: false,
        error: { message: `invalid params for '${method}'` },
      });

    const message = { message: expect.stringContaining("starts no other way") as string };
    const [parent] = await roots(w);
    await expect(orchestrator.startRun(at)).rejects.toMatchObject(message);
    await expect(orchestrator.startRun({ ...at, parentRunId: parent! })).rejects.toMatchObject(message);
    const evalTrial = { experimentId: "e", trialId: "t", caseId: "c", variantId: "v", repeat: 1 };
    await expect(orchestrator.validateStartRun({ ...at, evalTrial })).rejects.toMatchObject(message);
    for (const purpose of ["workflow", "request"] as const) {
      const launch = await generations.captureLaunch({ purpose, workflowId: id, workflowVersion: "1" });
      await expect(launch.startRun({ actor: input.approver, vars: at.vars })).rejects.toMatchObject(message);
    }
    // The marker passes the guard only with the action whose id the workflow has.
    const coordinator = {
      workspaceId: WORKSPACE,
      threadId: VIA.coordinator,
      actionId: "other",
      attribution: "verified",
    } as const;
    await expect(orchestrator.startRun({ ...at, oneOff, coordinator })).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(orchestrator.startRun({ ...at, oneOff })).rejects.toMatchObject({ code: "RUN_STATE" });
    // Nor is a one-off run also an eval trial.
    const own = { ...coordinator, actionId: VIA.action };
    await expect(orchestrator.validateStartRun({ ...at, oneOff, evalTrial, coordinator: own })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    // An admission that names one needs the authority of its action.
    await expect(
      w.app.directAdmissions!.admitRun(
        { ...at, oneOff, coordinator: { ...coordinator, actionId: VIA.action } },
        { idempotencyKey: "c" },
        { actor: input.approver, workspaceId: WORKSPACE, authorize: async () => {}, onRunAdmitted: async () => {} },
      ),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(await roots(w)).toEqual([parent]);
  });

  it("does not stop a person's workflow whose id looks like one", async () => {
    const { call, token, driven, orchestrator } = await started();
    const answer = await call(token, "runs.admit", { workflowId: LOOKALIKE, idempotencyKey: "mine" });
    expect(answer).toMatchObject({ ok: true, result: { state: "accepted" } });
    await vi.waitFor(() => expect(driven).toHaveLength(2));
    await Promise.all(driven);
    const { runId } = (answer as { result: { runId: string } }).result;
    const { status, oneOff } = await orchestrator.getSummary(runId);
    expect({ status, oneOff }).toEqual({ status: "completed", oneOff: undefined });
  });

  it("is not taken for a person's workflow that is registered under the same id", async () => {
    const w = await world(await configuration());
    const { token, approver } = await owner(w);
    const { workflows } = w.orchestrator.stores;
    const mine = w.app.workflows.get(LOOKALIKE);
    await workflows.put({ ...structuredClone(mine), version: "2", vars: { other: 1 } });
    const call = await w.serve();
    const refused = { message: expect.stringContaining("starts no other way") as string };
    const stored = { workflowId: LOOKALIKE, workflowVersion: "2" };
    expect(await call(token, "runs.start", stored)).toMatchObject({ ok: false, error: refused });
    expect(await call(token, "runs.admit", { ...stored, idempotencyKey: "a" })).toMatchObject({
      ok: false,
      error: refused,
    });
    await expect(w.orchestrator.startRun({ ...stored, actor: approver })).rejects.toMatchObject(refused);
    expect(await w.orchestrator.listRuns()).toEqual([]);
    // The registered one starts, with and without its version.
    for (const [idempotencyKey, version] of [
      ["b", {}],
      ["c", { workflowVersion: "1" }],
    ] as const)
      expect(await call(token, "runs.admit", { workflowId: LOOKALIKE, ...version, idempotencyKey })).toMatchObject({
        ok: true,
        result: { state: "accepted" },
      });
    await vi.waitFor(() => expect(w.driven).toHaveLength(2));
    await Promise.all(w.driven);
  });

  it("is hidden, with everything it runs, from a credential limited to named workflows", async () => {
    const w = await world(await configuration());
    const { approver } = await owner(w);
    const graph = line({ sub: { type: "subworkflow", workflow: "child" } });
    const input = { ...w.approved(approver, graph), inputs: {} };
    expect(await w.start(input)).toMatchObject({ state: "started" });
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    const runs = await w.orchestrator.listRuns();
    expect(runs).toHaveLength(3);
    const call = await w.serve();
    const { token } = await w.credentials.issue({
      principal: "limited",
      permissions: ["runs.read", "runs.start", "workflows.read"],
      scope: { workflows: ["child", "inner"], runs: "all" },
    });
    expect(await call(token, "runs.list")).toMatchObject({ ok: true, result: { runs: [] } });
    for (const runId of runs) expect(await call(token, "runs.get", { runId })).toMatchObject({ ok: false });
    const workflowId = oneOffWorkflowId(VIA.action, input.graphRevision);
    for (const [method, params] of [
      ["runs.start", { workflowId, workflowVersion: "1" }],
      ["runs.admit", { workflowId, workflowVersion: "1", idempotencyKey: "x" }],
      ["workflows.get", { id: workflowId, version: "1" }],
    ] as const)
      expect(await call(token, method, params)).toMatchObject({ ok: false, error: { code: "WORKFLOW_NOT_FOUND" } });
  });
});

describe("saving a one-off run as a workflow (#2446)", () => {
  const save = (runId: string, workflowId = "tidy") => ({
    workflowId,
    name: "Tidy: the area",
    from: { kind: "run" as const, runId },
  });
  async function paused(graph?: Record<string, unknown>) {
    const w = await world(await configuration());
    const { token, approver } = await owner(w);
    const input = w.approved(approver, graph);
    const answer = await w.start(input);
    if (answer.state !== "started") throw new Error(JSON.stringify(answer));
    await vi.waitFor(() => expect(w.driven).toHaveLength(1));
    await Promise.all(w.driven);
    const id = oneOffWorkflowId(VIA.action, input.graphRevision);
    return { w, token, input, runId: answer.runId, id, call: await w.serve() };
  }

  it("makes a draft of the whole graph, which validates and publishes, and leaves the run alone", async () => {
    const { w, token, runId, id, call } = await paused();
    const recorded = (await w.orchestrator.stores.workflows.get(id, "1"))!;
    const events = await w.orchestrator.eventsRange(runId);
    const before = await files(w.dir);

    // No name shows the id Orrery made: the run has its task's, and a graph inside it its place.
    const listed = await call(token, "runs.list");
    if (!listed.ok) throw new Error(JSON.stringify(listed));
    const names = (listed.result as { runs: { name: string }[] }).runs.map((run) => run.name);
    expect(names.sort()).toEqual(["Tidy up", "both::a", "child", "inner"]);

    const created = await call(token, "workflowDrafts.create", save(runId));
    expect(created).toMatchObject({
      ok: true,
      result: { workflowId: "tidy", revision: 0, base: { version: "0" }, layout: { graphs: {} } },
    });
    // Saving is not publishing: no workflow file and no workflow yet.
    expect(await files(w.dir)).toEqual(before);

    const review = await call(token, "workflowDrafts.review", { workflowId: "tidy", expectedRevision: 0 });
    if (!review.ok) throw new Error(JSON.stringify(review));
    const { text, reviewToken } = review.result as { text: string; reviewToken: string };
    // What a load fills in is not written out, at any depth.
    expect(text).not.toMatch(/completion|concurrency|failFast|inputs: \[\]|vars: \{\}/);
    const published = await call(token, "workflowDrafts.publish", {
      workflowId: "tidy",
      expectedRevision: 0,
      reviewToken,
    });
    expect(published).toMatchObject({ ok: true, result: { version: "1", apply: { outcome: "applied" } } });
    expect(w.generations.current.workflows.get("tidy")).toEqual({
      ...recorded,
      id: "tidy",
      name: "Tidy: the area",
      version: "1",
    });
    expect(w.generations.current.workflows.has(id)).toBe(false);
    expect(await w.orchestrator.eventsRange(runId)).toEqual(events);
    expect(await w.orchestrator.stores.workflows.get(id, "1")).toEqual(recorded);
  });

  it("refuses a run that is not one-off, one below it, and one that is not there", async () => {
    const { w, token, runId, call } = await paused(line({ sub: { type: "subworkflow", workflow: "child" } }));
    const child = (await w.orchestrator.listRuns()).find((one) => one !== runId)!;
    const plain = await w.orchestrator.startRun({ workflowId: "child" });
    for (const other of [child, plain])
      expect(await call(token, "workflowDrafts.create", save(other))).toMatchObject({
        ok: false,
        error: { code: "CONFIG_INVALID", message: "Only a one-off run's graph can be saved as a workflow." },
      });
    const absent = "run_00000000-0000-4000-8000-000000000009";
    expect(await call(token, "workflowDrafts.create", save(absent))).toMatchObject({
      ok: false,
      error: { code: "RUN_NOT_FOUND" },
    });
  });

  it("needs the grants a new draft needs, and the run", async () => {
    const { w, token, runId, call } = await paused(QUICK);
    const all = { workflows: "*" as const, runs: "all" as const };
    const as = async (principal: string, permissions: Permission[]) =>
      call(
        (await w.credentials.issue({ principal, permissions, scope: all })).token,
        "workflowDrafts.create",
        save(runId),
      );
    expect(await as("a", ["runs.read", "config.read"])).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(await as("b", ["runs.read", "config.write"])).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    // A run the caller may not read answers as one that is not there.
    const hidden = { error: { code: "RUN_NOT_FOUND" } };
    expect(await as("c", ["config.read", "config.write"])).toMatchObject(hidden);
    const some: Permission[] = ["runs.read", "config.read", "config.write"];
    expect(await call(token, "workflowDrafts.listNew")).toMatchObject({
      ok: true,
      result: { target: { folder: "." }, drafts: [], sources: expect.arrayContaining(["run"]) as string[] },
    });
    // `hello` lists no create for someone who may only look, which is what the app says it from.
    const reader = await w.credentials.issue({ principal: "r", permissions: ["runs.read", "config.read"], scope: all });
    const methods = async (who: string) => {
      const hello = await call(who, "hello", { protocol: PROTOCOL_VERSION, client: "test" });
      return hello.ok ? (hello.result as { methods: string[] }).methods : [];
    };
    expect(await methods(token)).toContain("workflowDrafts.create");
    expect(await methods(reader.token)).not.toContain("workflowDrafts.create");
    // It is called what it was asked to do, not the id Orrery made.
    expect(await call(token, "runs.get", { runId })).toMatchObject({ result: { run: { name: "Tidy up" } } });
    expect(await as("d", some)).toMatchObject({ ok: true });
  });
});

it("a checkpoint attempt of a failed one-off run is that run again", async () => {
  const w = await world(await configuration(), {
    kinds: { notes: [{ skip: true }, { skip: true }, { skip: true }, {}] },
  });
  const { token, approver } = await owner(w);
  const input = w.approved(approver, {
    ...line({ first: { type: "set", vars: { y: 1 } }, work }),
    inputSchema: QUICK.inputSchema,
  });
  const answer = await w.start(input);
  if (answer.state !== "started") throw new Error(JSON.stringify(answer));
  await vi.waitFor(() => expect(w.driven).toHaveLength(1));
  await Promise.allSettled(w.driven);
  const failed = await w.orchestrator.getState(answer.runId);
  expect(failed.run.status).toBe("failed");
  const step = Object.values(failed.steps).find((s) => s.nodeId === "work")!;
  await w.orchestrator.reviewEffect(answer.runId, step.id, "run-again");
  const recovered = await (await w.serve())(token, "runs.recover", { runId: answer.runId, idempotencyKey: "again" });
  expect(recovered).toMatchObject({ ok: true, result: { state: "accepted" } });
  await vi.waitFor(() => expect(w.driven).toHaveLength(2));
  await w.driven[1];
  const attempt = await w.orchestrator.getState((recovered as { result: { runId: string } }).result.runId);
  expect(attempt.run).toMatchObject({
    status: "completed",
    oneOff: { graphRevision: input.graphRevision },
    turnLimit: { max: 9 },
  });
});

describe("a daemon that stops during the start", () => {
  /** From the `n`th write on, every write of `w` fails, as if the process had ended before it. */
  function stopBefore(w: World, n: number) {
    let writes = 0;
    const wrap = (target: object, names: string[]) => {
      for (const name of names) {
        const original = (target as Record<string, (...args: unknown[]) => unknown>)[name]!.bind(target);
        (target as Record<string, unknown>)[name] = async (...args: unknown[]) => {
          if (writes++ >= n) throw new Error("the process has ended");
          return original(...args);
        };
      }
    };
    const { workflows, execution, events } = w.orchestrator.stores;
    wrap(workflows, ["put"]);
    wrap(execution, ["putGeneration", "putInputs", "putPayload"]);
    wrap(events, ["append"]);
    wrap(w.app.retryClaimStore!, ["claim", "write"]);
    wrap(w.ownership, ["flush"]);
    return () => writes;
  }

  it("never runs the graph twice, and never calls a run it made refused", async () => {
    // One configured directory, copied for each point, so that every point starts from the same state.
    const template = await configuration();
    const outcome = async (n: number) => {
      const dir = await mkdtemp(join(tmpdir(), "orrery-one-off-stop-"));
      cleanups.push(() => rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
      await cp(template, dir, { recursive: true });
      const w = await world(dir);
      const { approver, token } = await owner(w);
      const input = w.approved(approver, QUICK);
      const writes = stopBefore(w, n);
      const told = await w.start(input);
      const made = writes();
      // A run that was started is driven a moment later. Without the wait, this daemon would go on with it
      // beside the next one.
      if (told.state === "started") await vi.waitFor(() => expect(w.driven).toHaveLength(1));
      await Promise.allSettled(w.driven);

      const later = await world(dir);
      const seen = await roots(later);
      const again = await later.start({ ...input, configGeneration: later.generations.current.snapshot.id });
      // The person reconciles whatever receipt there is, with their ordinary authority.
      const call = await later.serve();
      const operationId = "operationId" in again ? again.operationId : undefined;
      if (operationId) await call(token, "admissions.reconcile", { operationId });
      const after = await roots(later);
      const count = async (id: string) =>
        (await later.orchestrator.events(id)).filter((e) => e.type === "run.started").length;
      // The reconcile drives a run nobody had begun on. One whose first start was cut short halfway
      // stays blocked, like any admitted run (#2151), so it is not started a second time either.
      const execution = async () => (await readAdmissionExecutionStatus(later.orchestrator.stores, after[0]!)).state;
      if (after[0])
        await vi.waitFor(async () => expect(await execution()).toMatch(/^(started|blocked)$/), { timeout: 15_000 });
      // A start in progress reads as blocked too, so it is read again once every drive has ended.
      await Promise.allSettled(later.driven);
      const blocked = after[0] !== undefined && (await execution()) === "blocked";
      const starts = await Promise.all(after.map(count));
      return { n, made, told: told.state, seen: seen.length, again: again.state, after: after.length, starts, blocked };
    };
    const results: Awaited<ReturnType<typeof outcome>>[] = [];
    // Until a start needs no more writes than it was allowed.
    for (let n = 0; n < 40; n += 4) {
      results.push(...(await Promise.all([n, n + 1, n + 2, n + 3].map(outcome))));
      if (results.at(-1)!.told === "started" && results.at(-1)!.made < results.at(-1)!.n) break;
    }
    const told = results.map((r) => r.told);
    expect(new Set(told)).toEqual(new Set(["refused", "unknown", "started"]));
    expect(results.at(-1)).toMatchObject({ told: "started" });
    expect(results.some((r) => r.told === "unknown" && r.starts[0] === 1)).toBe(true);
    for (const r of results) {
      expect(r.after, JSON.stringify(r)).toBeLessThanOrEqual(1);
      // A run that was made is started once, in the first daemon or the next, unless it is blocked.
      expect(r.starts, JSON.stringify(r)).toEqual(r.after ? [r.blocked ? 0 : 1] : []);
      if (r.told === "refused") expect(r.seen, JSON.stringify(r)).toBe(0);
      if (r.told === "started") expect(r.seen, JSON.stringify(r)).toBe(1);
      // An interrupted start is reported, and creates nothing afterwards.
      if (r.told === "unknown") expect(r.after, JSON.stringify(r)).toBe(r.seen);
    }
  }, 60_000);
});
