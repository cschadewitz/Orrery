/**
 * The coordinator's run tools and the coordinator admit field (#1893, protocol 2.87) end to end: a
 * scripted coordinator asks for `start_workflow` and `submit_request` through the real daemon,
 * gateway, guard and admission services; the owner approves over the wire; the run is admitted once,
 * as the approver, under the preflight guards the person approved, and records the thread and action
 * it came through on `run.created` and on its run view. Synthetic credentials and workflows.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, OrreryError, type MutationActor } from "@orrery/core";
import { PausingHumanInput, SessionSlots, type ExecutionResumeAuthority } from "@orrery/engine";
import { fileStores, InMemoryCoordinatorJournal } from "@orrery/store";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  HelloResultSchema,
  PROTOCOL_VERSION,
  RunsGetResultSchema,
  type ResponseMessage,
} from "@orrery/protocol";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { submissionFixture } from "../../engine/test/request-submission-fixture.js";
import { RegisteredRetryClaims } from "../../engine/src/admission-retry.js";
import { DirectAdmissionService } from "../../engine/src/direct-admission.js";
import { RequestSubmissionService } from "../../engine/src/program/request-submission.js";
import { MemoryAdmissionStore } from "../../engine/src/program/submission-store.js";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { AdmissionRetryModel, neverAttached } from "../src/admission-retry.js";
import { RequestSubmissionModel } from "../src/request-submission.js";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { ReadModel } from "../src/read-model.js";
import { ControlModel } from "../src/control.js";
import { daemonExecutionRuntime } from "../src/execution-runtime.js";
import { startDaemon } from "../src/server.js";
import { CoordinatorDispatchLapsed, CoordinatorGateway } from "../src/coordinator/gateway.js";
import { coordinatorToRecord } from "../src/coordinator/admit-field.js";
import { OperatorReadModel } from "../src/operator-read-model.js";

const cleanups: (() => Promise<unknown>)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of cleanups.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });

async function setup() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-run-tools-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const stores = fileStores(dir);
  const f = submissionFixture(stores, new MemoryAdmissionStore(), { nativeCorrelation: true });
  f.orc.humanInput = new PausingHumanInput();
  await f.ready();
  const faults = {
    conflict: () => new OrreryError("RETRY_CONFLICT", "Intent conflict"),
    limit: () => new OrreryError("RETRY_LIMIT", "Intent limit"),
  };
  const claims = new RegisteredRetryClaims(
    new FileRetryClaimStore({ storeDir: dir, execution: stores.execution, faults }),
    faults,
  );
  const requests = new RequestSubmissionService({
    orchestrator: f.orc,
    admissions: f.admissions,
    retries: claims,
    captureLaunch: (selection) => f.generations.captureLaunch({ ...selection, purpose: "request" }),
    restoreLaunch: f.generations.restoreLaunch,
  });
  const direct = new DirectAdmissionService({
    orchestrator: f.orc,
    retries: claims,
    captureLaunch: (selection) => f.generations.captureLaunch(selection),
    restoreLaunch: f.generations.restoreDirectLaunch,
  });
  const tasks = new Set<Promise<void>>();
  // What an admitted run waits on before it is driven: nothing, unless a test holds it.
  let held: Promise<void> = Promise.resolve();
  const execute = (runId: string, authority?: ExecutionResumeAuthority) => {
    const task = runtime.withResumeAuthority(runId, authority, () => held.then(() => f.orc.run(runId))).then(() => {});
    tasks.add(task);
    void task.finally(() => tasks.delete(task)).catch(() => {});
    return task;
  };
  const requestSubmissions = new RequestSubmissionModel({
    service: requests,
    execute,
    shouldDispatch: (id) => neverAttached(f.orc, id),
    checkResumeAuthority: (id, authority) => runtime.checkResumeAuthority(id, authority),
    executionFailed: () => {},
  });
  const admissionRetries = new AdmissionRetryModel({
    claims,
    requests,
    direct,
    orchestrator: f.orc,
    execute,
    executionFailed: () => {},
  });
  const credentials = new CredentialStore({ file: join(dir, "credentials.json") });
  const owner = await credentials.issue({ principal: "owner", preset: "owner" });
  const ownership = new OwnershipStore(join(dir, "ownership.json"));
  const reads = new ReadModel({ orchestrator: f.orc });
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const runtime = daemonExecutionRuntime({ ...identity, orchestrator: f.orc, credentials, ownership });
  f.orc.liveInput = runtime;
  f.orc.admissionExecution = { authorize: (policy) => runtime.authorizeAdmissionExecution(policy) };
  cleanups.push(async () => runtime.close());
  // The script is read at each turn, so a test sets its next turn once it knows the preflight.
  const turns: ScriptedCoordinatorStep[][] = [[{ say: "Ready." }]];
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  cleanups.push(() => rm(scratchRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const records: { calls: { tool: string; result: { content: { text?: string }[] } }[] }[] = [];
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: [],
    workspaceId,
    identity,
    submissionWorkspaceId: workspaceId,
    reads,
    control: new ControlModel({ orchestrator: f.orc, reads }),
    source: f.orc,
    operatorSources: {
      events: stores.events,
      leases: stores.leases,
      generations: f.generations,
      liveState: (target) => runtime.port.inspect(target),
      liveRevision: () => runtime.port.observationRevision,
    },
    requestSubmissions,
    admissionRetries,
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
          mandates: { maxActions: 20, maxHours: 24 },
        }),
        host: {
          sessionFactory: scriptedCoordinatorFactory({
            turns,
            onOpen: (record) => records.push(record),
          }),
          agents: () => registry,
          slots: new SessionSlots(),
          scratchRoot,
        },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(f.orc) },
  });
  cleanups.push(async () => {
    await new Promise<void>((r) => setImmediate(r));
    await Promise.allSettled([...tasks]);
    await daemon.close();
  });
  const callAs = async (token: string, method: string, params: unknown = {}): Promise<ResponseMessage> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: randomUUID(), method, params }),
    });
    return response.json() as Promise<ResponseMessage>;
  };
  const call = async (method: string, params: unknown = {}): Promise<ResponseMessage> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${owner.token}`, "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: randomUUID(), method, params }),
    });
    return response.json() as Promise<ResponseMessage>;
  };
  const value = (response: ResponseMessage): Record<string, unknown> => {
    expect(response.ok, JSON.stringify(response)).toBe(true);
    return (response as { result: Record<string, unknown> }).result;
  };
  const target = value(await call("operator.discover")).target as { workspaceId: string; instanceId: string };
  const preflight = value(await call("operator.preflight", { target, purpose: "workflow", workflowId: "program" }));
  const command = {
    workflowId: preflight.workflowId as string,
    workflowVersion: preflight.workflowVersion as string,
    expectedWorkflowRevision: preflight.expectedWorkflowRevision as string,
    expectedConfigGeneration: preflight.expectedConfigGeneration as string,
    vars: {},
  };
  const threadId = (value(await call("coordinator.threads.open")).thread as { id: string }).id;
  const thread = async () =>
    CoordinatorThreadResultSchema.parse(value(await call("coordinator.threads.get", { threadId }))).thread;
  const turn = async (steps: ScriptedCoordinatorStep[]) => {
    turns.splice(0, turns.length, steps, [{ say: "Noted." }]);
    expect((await call("coordinator.send", { threadId, text: "go" })).ok).toBe(true);
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 5000 });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse(value(await call("coordinator.actions.list", { threadId }))).actions;
  const approve = async (action: { id: string; argsDigest: string }) =>
    value(
      await call("coordinator.actions.decide", {
        threadId,
        actionId: action.id,
        decision: "approve",
        argsDigest: action.argsDigest,
      }),
    ).action as Record<string, unknown>;
  /** Holds every run admitted from here on before its first step, until the returned release. */
  const holdRuns = () => {
    let release!: () => void;
    held = new Promise<void>((resolve) => (release = resolve));
    // Cleanups run last first: a failed test still releases the run before its tasks are awaited.
    cleanups.push(async () => release());
    return release;
  };
  const created = async (runId: string) => {
    const first = (await stores.events.readRange(runId, { limit: 1 }))[0]!;
    expect(first.type).toBe("run.created");
    return first as Extract<typeof first, { type: "run.created" }>;
  };
  const roots = async () => {
    const out: string[] = [];
    for (const id of await stores.events.listRuns()) {
      const first = (await stores.events.readRange(id, { limit: 1 }))[0];
      if (first?.type === "run.created" && !first.payload.parentRunId) out.push(id);
    }
    return out;
  };
  return {
    call,
    callAs,
    credentials,
    value,
    target,
    command,
    threadId,
    turn,
    actions,
    approve,
    holdRuns,
    created,
    roots,
    workspaceId,
    records,
    turns,
  };
}

describe("the coordinator's run tools (#1893)", () => {
  it("announces the admit field and offers the run tools without it, nor the target or retry key", async () => {
    const s = await setup();
    const hello = HelloResultSchema.parse(
      s.value(await s.call("hello", { client: "test", protocol: PROTOCOL_VERSION })),
    );
    expect(hello.protocol).toEqual({ major: 2, minor: 170 });
    expect(hello.admitFields).toContain("coordinator");
    const tools = s.value(await s.call("coordinator.tools.list", { threadId: s.threadId })).tools as {
      name: string;
      effect: string;
      inputSchema: { properties?: Record<string, { properties?: Record<string, unknown> }> };
    }[];
    // continue_run is offered where the daemon has continuation admission; this one has none.
    for (const name of ["start_workflow", "submit_request", "cancel_run", "reconcile_admission", "resume_run"])
      expect(tools.find((t) => t.name === name)).toMatchObject({ effect: name === "cancel_run" ? "mutate" : "run" });
    const start = tools.find((t) => t.name === "start_workflow")!;
    expect(Object.keys(start.inputSchema.properties ?? {}).sort()).toEqual(["command"]);
    expect(Object.keys(start.inputSchema.properties!.command!.properties ?? {})).not.toContain("coordinator");
    const resume = tools.find((t) => t.name === "resume_run")!;
    expect(Object.keys(resume.inputSchema.properties ?? {})).toEqual(["runId"]);
  });

  it("start_workflow admits once, as the approver, under the approved guards, recording thread and action", async () => {
    const s = await setup();
    await s.turn([{ call: "start_workflow", arguments: { command: s.command } }]);
    const [action] = await s.actions();
    expect(action).toMatchObject({ tool: "start_workflow", status: "proposed", args: { command: s.command } });
    expect(await s.roots()).toEqual([]);

    const executed = await s.approve(action!);
    expect(executed).toMatchObject({ status: "executed", outcome: "ok", idempotencyKey: `coordinator:${action!.id}` });
    const [runId] = await s.roots();
    expect(runId).toBeDefined();
    const event = await s.created(runId!);
    const record = { workspaceId: s.workspaceId, threadId: s.threadId, actionId: action!.id };
    // This daemon's own coordinator path made the call, so the record is verified.
    expect(event.payload.coordinator).toEqual({ ...record, attribution: "verified" });
    // The approver admitted it. Admission binds its execution authority to the principal and credential
    // alone, so the route is the admit field's to record on an admitted run.
    expect(event.payload.actor).toMatchObject({ principalId: "owner" });
    // The guards the person approved are what admission pinned: nothing re-resolved at execution.
    expect(event.payload.workflowVersion).toBe(s.command.workflowVersion);
    expect(event.payload.provenance).toMatchObject({ configGeneration: s.command.expectedConfigGeneration });

    const view = RunsGetResultSchema.parse(s.value(await s.call("runs.get", { runId }))).run;
    expect(view.coordinator).toEqual({ ...record, attribution: "verified" });
    expect(view.startedBy).toMatchObject({ principalId: "owner" });

    // Never twice: a second approval is refused and there is still one run.
    const again = await s.call("coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(again).toMatchObject({ ok: false, error: { details: { reason: "not-pending" } } });
    // The action's key is bound to the exact command it admitted, its verified record included: the
    // same public command under that key, from a caller without the coordinator route, conflicts.
    expect(
      await s.call("operator.admitRun", {
        target: s.target,
        command: s.command,
        retry: { idempotencyKey: `coordinator:${action!.id}` },
      }),
    ).toMatchObject({ ok: false, error: { code: "RETRY_CONFLICT" } });
    expect(await s.roots()).toEqual([runId]);
  });

  it("refuses a stale guard at admission rather than re-pinning it", async () => {
    const s = await setup();
    const stale = { ...s.command, expectedWorkflowRevision: `sha256:${"0".repeat(64)}` };
    await s.turn([{ call: "start_workflow", arguments: { command: stale } }]);
    const [action] = await s.actions();
    const executed = await s.approve(action!);
    expect(executed).toMatchObject({ status: "executed", outcome: "failed" });
    expect(await s.roots()).toEqual([]);
  });

  it("submit_request records the coordinator on the Request's run", async () => {
    const s = await setup();
    const command = { ...s.command, title: "Coordinator request", body: "Synthetic task" };
    await s.turn([{ call: "submit_request", arguments: { command } }]);
    const [action] = await s.actions();
    expect(await s.approve(action!)).toMatchObject({ status: "executed", outcome: "ok" });
    const [runId] = await s.roots();
    const event = await s.created(runId!);
    expect(event.payload.coordinator).toEqual({
      workspaceId: s.workspaceId,
      threadId: s.threadId,
      actionId: action!.id,
      attribution: "verified",
    });
    expect(event.payload.requestId).toEqual(expect.any(String));
  });

  it("never lets the model state the admit field, and no caller name this daemon's coordinator", async () => {
    const s = await setup();
    const forged = { workspaceId: s.workspaceId, threadId: s.threadId, actionId: "act_forged" };
    await s.turn([{ call: "start_workflow", arguments: { command: { ...s.command, coordinator: forged } } }]);
    expect(await s.actions()).toEqual([]);
    expect(s.records[0]!.calls[0]!.result.content[0]!.text).toContain("invalid arguments");

    // The public operator commands take no coordinator record from any caller, with or without an
    // attribution, naming this daemon's workspace or another's: the strict schema refuses it.
    const linked = { workspaceId: randomUUID(), threadId: s.threadId, actionId: "act_linked" };
    const request = { ...s.command, title: "Coordinator request", body: "Synthetic task" };
    for (const stated of [forged, linked, { ...linked, attribution: "verified" }]) {
      for (const [method, command] of [
        ["operator.admitRun", s.command],
        ["operator.submitRequest", request],
      ] as const)
        expect(
          await s.call(method, {
            target: s.target,
            command: { ...command, coordinator: stated },
            retry: { idempotencyKey: `stated-${method}-${stated.actionId}` },
          }),
        ).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
    }
    expect(await s.roots()).toEqual([]);
    // An ordinary operator admission still works, and records no coordinator.
    const plain = s.value(
      await s.call("operator.admitRun", { target: s.target, command: s.command, retry: { idempotencyKey: "plain" } }),
    ) as { result: { runId: string } };
    expect((await s.created(plain.result.runId)).payload.coordinator).toBeUndefined();

    // The daemon-to-daemon `runs.admit` keeps the caller's statement: this daemon's own workspace is
    // refused without the coordinator route, a caller cannot state the attribution...
    expect(
      await s.call("runs.admit", { ...s.command, coordinator: forged, idempotencyKey: "forged-admit" }),
    ).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    for (const attribution of ["verified", "caller-reported"])
      expect(
        await s.call("runs.admit", {
          ...s.command,
          coordinator: { ...linked, attribution },
          idempotencyKey: `claims-admit-${attribution}`,
        }),
      ).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
    // ...and another daemon's coordinator is recorded as that caller's unverified report, granting nothing.
    const direct = s.value(
      await s.call("runs.admit", { ...s.command, coordinator: linked, idempotencyKey: "linked-admit" }),
    ) as { runId: string };
    const event = await s.created(direct.runId);
    expect(event.payload.coordinator).toEqual({ ...linked, attribution: "caller-reported" });
    expect(event.payload.actor?.via).toBeUndefined();
    const view = RunsGetResultSchema.parse(s.value(await s.call("runs.get", { runId: direct.runId }))).run;
    expect(view.coordinator).toEqual({ ...linked, attribution: "caller-reported" });
  });

  it("a mandate admits a named workflow without a card, and covers the run it started (#1894)", async () => {
    const s = await setup();
    /** One turn in the same session, whatever its prompt count. */
    const turn = async (steps: ScriptedCoordinatorStep[]) => {
      s.turns.splice(0, s.turns.length, steps);
      expect((await s.call("coordinator.send", { threadId: s.threadId, text: "go" })).ok).toBe(true);
      await vi.waitFor(
        async () =>
          expect(
            CoordinatorThreadResultSchema.parse(
              s.value(await s.call("coordinator.threads.get", { threadId: s.threadId })),
            ).thread.runningTurn,
          ).toBeUndefined(),
        { timeout: 5000 },
      );
    };
    await turn([
      {
        call: "request_mandate",
        arguments: {
          summary: "Start program and cancel it if it stalls.",
          tools: ["start_workflow", "cancel_run"],
          workflows: [s.command.workflowId],
          maxActions: 2,
          expiresInMinutes: 60,
        },
      },
    ]);
    const [request] = await s.actions();
    expect(await s.approve(request!)).toMatchObject({ status: "executed", outcome: "ok", kind: "mandate" });
    const mandateId = request!.id && ((await s.actions()).find((a) => a.id === request!.id)!.receipt as string);

    // The program is start to end, so holding it back is what keeps it unfinished until the cancel:
    // on a slow machine it would otherwise complete first, and a finished run has no `cancelledBy`.
    const release = s.holdRuns();
    await turn([{ call: "start_workflow", arguments: { command: s.command } }]);
    const [runId] = await s.roots();
    expect(runId).toBeDefined();
    const admitted = (await s.actions()).find((a) => a.tool === "start_workflow")!;
    expect(admitted).toMatchObject({ status: "executed", outcome: "ok", mandateId, decidedBy: "owner" });
    // Recorded verified, from the guard-bound `via`, and started by the approver.
    expect((await s.created(runId!)).payload.coordinator).toMatchObject({
      actionId: admitted.id,
      attribution: "verified",
    });
    const mandate = s.value(await s.call("coordinator.mandates.list", { threadId: s.threadId })).mandates as {
      startedRuns: string[];
      used: number;
    }[];
    expect(mandate[0]).toMatchObject({ startedRuns: [runId], used: 1 });

    // The run it started is covered for its run tools; any other workflow still asks.
    await turn([{ call: "cancel_run", arguments: { runId, reason: "stalled" } }]);
    expect((await s.actions()).find((a) => a.tool === "cancel_run")).toMatchObject({ status: "executed", mandateId });
    // Nothing was driving the run, so the cancel wrote `run.cancelled` itself before the tool answered.
    const view = RunsGetResultSchema.parse(s.value(await s.call("runs.get", { runId }))).run;
    expect(view.cancelledBy).toMatchObject({ principalId: "owner", via: { mandate: mandateId } });
    release();
  });

  it("resume_run is an action like the others: proposed, never called on the agent's say-so", async () => {
    const s = await setup();
    await s.turn([{ call: "resume_run", arguments: { runId: "run-missing" } }]);
    const [action] = await s.actions();
    expect(action).toMatchObject({ tool: "resume_run", effect: "run", status: "proposed" });
    // Approved, it is made as the approver through the guarded table, which refuses an unknown run.
    expect(await s.approve(action!)).toMatchObject({ status: "executed", outcome: "failed" });
  });
});

describe("the admit field's checks (#1893)", () => {
  const workspaceId = randomUUID();
  const via = { coordinator: "thr_01JZ0000000000000000000000", action: "act_1" };
  const own = { workspaceId, threadId: via.coordinator, actionId: via.action };
  const approver: MutationActor = { principalId: "owner", credentialId: "cred", via };
  const linkedCaller: MutationActor = { principalId: "linked", credentialId: "cred-linked" };

  it("fills in and pins the record for a call made for a coordinator action, as verified", () => {
    expect(coordinatorToRecord(undefined, approver, workspaceId)).toEqual({ ...own, attribution: "verified" });
    expect(coordinatorToRecord(own, approver, workspaceId)).toEqual({ ...own, attribution: "verified" });
    for (const other of [
      { ...own, actionId: "act_2" },
      { ...own, threadId: "thr_01JZ0000000000000000000001" },
      { ...own, workspaceId: randomUUID() },
    ])
      expect(() => coordinatorToRecord(other, approver, workspaceId)).toThrow(
        expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
      );
    expect(() => coordinatorToRecord(undefined, approver, undefined)).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
  });

  it("records any other caller's statement as caller-reported, never verified", () => {
    const linked = { ...own, workspaceId: randomUUID() };
    expect(coordinatorToRecord(linked, linkedCaller, workspaceId)).toEqual({
      ...linked,
      attribution: "caller-reported",
    });
    // Even a statement that claims verification is the caller's report: only `via` verifies.
    const claimed = { ...linked, attribution: "verified" } as unknown as typeof linked;
    expect(coordinatorToRecord(claimed, linkedCaller, workspaceId)).toEqual({
      ...linked,
      attribution: "caller-reported",
    });
    // Without its own workspace id the daemon still records only a report, never a verified record.
    expect(coordinatorToRecord(linked, linkedCaller, undefined)).toMatchObject({ attribution: "caller-reported" });
    expect(() => coordinatorToRecord(own, linkedCaller, workspaceId)).toThrow(
      expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
    );
    expect(coordinatorToRecord(undefined, linkedCaller, workspaceId)).toBeUndefined();
  });

  it("is not taken with the flag off", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(() => coordinatorToRecord(own, { principalId: "owner" }, randomUUID())).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
    expect(coordinatorToRecord(undefined, approver, workspaceId)).toBeUndefined();
  });

  it("is never sent by the gateway: the daemon records it from `via`, the same call on every retry", async () => {
    const target = { workspaceId, instanceId: randomUUID() };
    const made: { method: string; params: unknown }[] = [];
    const reads = new OperatorReadModel({
      target,
      orreryVersion: "test",
      protocol: PROTOCOL_VERSION,
      current: async () => ({
        id: "owner",
        kind: "credential",
        credentialId: "cred",
        scope: { runs: "all", workflows: "*" },
        permissions: new Set(["runs.read", "workflows.read"]),
      }),
      allowsRun: async () => true,
      collections: {},
      operations: () => ["operator.discover"],
    });
    const gateway = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover") return reads.discover();
        throw new OrreryError("NOT_SUPPORTED", method);
      },
      approvals: () => ({ read: "allow", run: "ask" }),
      mayAct: () => true,
      execute: async (_approver, method, params, _via, due) => {
        // As the guarded table does (#1885): the approval's deadline is asked before the handler.
        if (!due()) throw new CoordinatorDispatchLapsed();
        made.push({ method, params });
        return {
          state: "resolved",
          operationId: "retry_00000000-0000-4000-8000-000000000000",
          replayed: made.length > 1,
          result: { state: "accepted", admissionId: "adm", runId: "run-1" },
        };
      },
    });
    const command = {
      workflowId: "program",
      workflowVersion: "1",
      expectedWorkflowRevision: "rev",
      expectedConfigGeneration: "gen",
      vars: {},
    };
    const due = () => true;
    const first = await gateway.execute(approver, "start_workflow", { command }, via, due);
    expect(first.made, JSON.stringify(first)).toBe(true);
    // Exactly the public command the person approved: no coordinator record rides along.
    expect(made[0]!.params).toEqual({ target, command, retry: { idempotencyKey: "coordinator:act_1" } });
    await gateway.execute(approver, "start_workflow", { command }, via, due);
    await gateway.execute(approver, "start_workflow", { command }, via, due);
    // A retry of the same action sends exactly the same call, so admission replays it.
    expect(made[1]!.params).toEqual(made[0]!.params);
    expect(made[2]!.params).toEqual(made[0]!.params);
    // An approval that lapsed before the dispatch admits nothing (#1885).
    expect(await gateway.execute(approver, "start_workflow", { command }, via, () => false)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    let asked = 0;
    expect(await gateway.execute(approver, "start_workflow", { command }, via, () => ++asked < 2)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    expect(made).toHaveLength(3);
  });
});

describe("the coordinator's launch reads, as the person (#1875)", () => {
  const SCOPED = ["preflight_launch", "get_admission", "list_launch_choices"];
  const ALL = { workflows: "*", runs: "all" } as const;
  const toolNames = async (s: Awaited<ReturnType<typeof setup>>, token: string) => {
    const opened = s.value(await s.callAs(token, "coordinator.threads.open")) as { thread: { id: string } };
    const listed = s.value(await s.callAs(token, "coordinator.tools.list", { threadId: opened.thread.id }));
    return (listed.tools as { name: string; effect: string }[]).map((t) => t.name);
  };
  /** What the scripted agent was answered for its `index`th call. */
  const answered = (s: Awaited<ReturnType<typeof setup>>, index: number) => {
    const calls = s.records.flatMap((r) => r.calls);
    return calls[index]!;
  };

  it("offers preflight, admission and launch choices to an owner who holds runs.start and config.read, as reads", async () => {
    const s = await setup();
    const tools = s.value(await s.call("coordinator.tools.list", { threadId: s.threadId })).tools as {
      name: string;
      effect: string;
    }[];
    for (const name of SCOPED)
      expect(
        tools.find((t) => t.name === name),
        name,
      ).toMatchObject({ effect: "read" });
    // Host telemetry is never offered, whatever the person holds.
    expect(tools.map((t) => t.name)).not.toContain("get_daemon_resources");
  });

  it("offers each only when the person's own credential holds its grant", async () => {
    const s = await setup();
    const base = ["runs.read", "workflows.read", "coordinator.use"] as const;
    const viewer = await s.credentials.issue({ principal: "viewer", permissions: [...base], scope: ALL });
    const starter = await s.credentials.issue({
      principal: "starter",
      permissions: [...base, "runs.start"],
      scope: ALL,
    });
    const configurer = await s.credentials.issue({
      principal: "configurer",
      permissions: [...base, "config.read"],
      scope: ALL,
    });
    const viewerTools = await toolNames(s, viewer.token);
    expect(viewerTools).toContain("list_runs");
    for (const name of SCOPED) expect(viewerTools).not.toContain(name);
    const starterTools = await toolNames(s, starter.token);
    expect(starterTools).toEqual(expect.arrayContaining(["preflight_launch", "get_admission"]));
    expect(starterTools).not.toContain("list_launch_choices");
    const configurerTools = await toolNames(s, configurer.token);
    expect(configurerTools).toContain("list_launch_choices");
    expect(configurerTools).not.toContain("preflight_launch");
    expect(configurerTools).not.toContain("get_admission");
  });

  it("preflights without admitting anything, answering the guards start_workflow takes and no step selections", async () => {
    const s = await setup();
    await s.turn([{ call: "preflight_launch", arguments: { purpose: "workflow", workflowId: "program" } }]);
    const call = answered(s, 0);
    expect(call.tool).toBe("preflight_launch");
    const result = JSON.parse(call.result.content[0]!.text!) as Record<string, unknown>;
    expect(result).toMatchObject({
      workflowId: s.command.workflowId,
      workflowVersion: s.command.workflowVersion,
      expectedWorkflowRevision: s.command.expectedWorkflowRevision,
      expectedConfigGeneration: s.command.expectedConfigGeneration,
    });
    // Read without config.read: the resolved agents, MCP servers and skills are left out.
    expect(result.selections).toBeUndefined();
    // A read: no action, no run.
    expect(await s.actions()).toEqual([]);
    expect(await s.roots()).toEqual([]);
  });

  it("reads the person's own admission by id, and lists launch choices", async () => {
    const s = await setup();
    await s.turn([{ call: "start_workflow", arguments: { command: s.command } }]);
    const [action] = await s.actions();
    const executed = (await s.approve(action!)) as { receipt?: string };
    const operationId = executed.receipt!;
    expect(operationId).toEqual(expect.any(String));
    const before = s.records.flatMap((r) => r.calls).length;
    // The session's second prompt reads the script's second turn.
    const reads: ScriptedCoordinatorStep[] = [
      { call: "get_admission", arguments: { operationId } },
      { call: "list_launch_choices" },
    ];
    s.turns.splice(0, s.turns.length, reads, reads, [{ say: "Noted." }]);
    expect((await s.call("coordinator.send", { threadId: s.threadId, text: "check" })).ok).toBe(true);
    await vi.waitFor(() => expect(s.records.flatMap((r) => r.calls).length).toBe(before + 2), { timeout: 5000 });
    const admission = answered(s, before);
    expect(admission.tool).toBe("get_admission");
    expect(JSON.parse(admission.result.content[0]!.text!)).toMatchObject({
      state: "resolved",
      operationId,
      result: { state: "accepted" },
    });
    const choices = answered(s, before + 1);
    expect(choices.tool).toBe("list_launch_choices");
    const page = JSON.parse(choices.result.content[0]!.text!) as { items: { kind: string }[] };
    expect(page.items.length).toBeGreaterThan(0);
    // Identifiers only: no command, host or environment of any agent.
    for (const row of page.items) expect(Object.keys(row)).not.toEqual(expect.arrayContaining(["command"]));
    // Still one action, and the reads were reads.
    expect(await s.actions()).toHaveLength(1);
  });

  it("answers another principal's admission as missing", async () => {
    const s = await setup();
    // The owner admits directly; another person with runs.start cannot read that admission through their coordinator.
    const admitted = s.value(
      await s.call("operator.admitRun", {
        target: s.target,
        command: s.command,
        retry: { idempotencyKey: "direct-1" },
      }),
    ) as { operationId: string };
    const other = await s.credentials.issue({
      principal: "other",
      permissions: ["runs.read", "workflows.read", "runs.start", "coordinator.use"],
      scope: ALL,
    });
    const opened = s.value(await s.callAs(other.token, "coordinator.threads.open")) as { thread: { id: string } };
    s.turns.splice(0, s.turns.length, [{ call: "get_admission", arguments: { operationId: admitted.operationId } }]);
    expect((await s.callAs(other.token, "coordinator.send", { threadId: opened.thread.id, text: "check" })).ok).toBe(
      true,
    );
    await vi.waitFor(
      async () => {
        const thread = CoordinatorThreadResultSchema.parse(
          s.value(await s.callAs(other.token, "coordinator.threads.get", { threadId: opened.thread.id })),
        ).thread;
        expect(thread.runningTurn).toBeUndefined();
        expect(Object.keys(thread.toolCalls)).toHaveLength(1);
      },
      { timeout: 5000 },
    );
    const call = s.records.flatMap((r) => r.calls).at(-1)!;
    expect(call.tool).toBe("get_admission");
    // The same refusal as an id that names nothing: possession of an id grants no authority.
    expect(call.result).toMatchObject({ isError: true });
    expect(call.result.content[0]!.text).not.toContain(s.command.expectedConfigGeneration);
    expect(call.result.content[0]!.text).not.toContain(admitted.operationId);
  });
});
