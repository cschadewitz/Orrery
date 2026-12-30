/**
 * Keyed `operator.answer` and `operator.cancel` and `operator.commandStatus` (#474) through the
 * real authenticated daemon, the file retry journal and the file run store.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, expect, it, vi } from "vitest";
import { OrreryError, parseWorkflow } from "@orrery/core";
import { PausingHumanInput, type ExecutionResumeAuthority } from "@orrery/engine";
import { fileStores } from "@orrery/store";
import { helloOffer, OperatorMutationContracts, type ResponseMessage } from "@orrery/protocol";
import { submissionFixture } from "../../engine/test/request-submission-fixture.js";
import { RegisteredRetryClaims } from "../../engine/src/admission-retry.js";
import { DirectAdmissionService } from "../../engine/src/direct-admission.js";
import { RequestSubmissionService } from "../../engine/src/program/request-submission.js";
import { MemoryAdmissionStore } from "../../engine/src/program/submission-store.js";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { AdmissionRetryModel } from "../src/admission-retry.js";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { ReadModel } from "../src/read-model.js";
import { ControlModel } from "../src/control.js";
import { daemonExecutionRuntime } from "../src/execution-runtime.js";
import { OperatorCommandModel } from "../src/operator-commands.js";
import { startDaemon } from "../src/server.js";

const cleanups: (() => Promise<unknown>)[] = [];
/** Admission returns before its interpreter parks; under a loaded runner that can take a while. */
const WAIT = { timeout: 20_000, interval: 25 };
afterEach(async () => {
  vi.restoreAllMocks();
  for (const close of cleanups.splice(0).reverse()) await close();
});

async function fixture() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-operator-commands-"));
  cleanups.push(() => rm(dir, { recursive: true, force: true }));
  const stores = fileStores(dir);
  const f = submissionFixture(stores, new MemoryAdmissionStore(), { nativeCorrelation: true });
  f.orc.workflows.register(
    parseWorkflow(`id: review
name: Review
version: "1"
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Continue?, options: [approve, reject]}
  end: {type: end}
edges: [{from: start, to: gate}, {from: gate, to: end, when: "choice == 'approve'"}, {from: gate, to: end, when: "choice == 'reject'"}]
`),
  );
  f.orc.humanInput = new PausingHumanInput();
  await f.ready();
  const faults = {
    conflict: () => new OrreryError("RETRY_CONFLICT", "Intent conflict"),
    limit: () => new OrreryError("RETRY_LIMIT", "Intent limit"),
  };
  const journal = new FileRetryClaimStore({ storeDir: dir, execution: stores.execution, faults });
  const claims = new RegisteredRetryClaims(journal, faults);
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
  const execute = (runId: string, authority?: ExecutionResumeAuthority) => {
    const task = runtime.withResumeAuthority(runId, authority, () => f.orc.run(runId)).then(() => {});
    tasks.add(task);
    void task.finally(() => tasks.delete(task)).catch(() => {});
    return task;
  };
  const admissionRetries = new AdmissionRetryModel({
    claims,
    requests,
    direct,
    orchestrator: f.orc,
    execute,
    executionFailed: () => {},
  });
  const operatorCommands = new OperatorCommandModel({
    claims,
    runs: { getState: (runId) => f.orc.getState(runId), events: (runId) => stores.events.read(runId) },
  });
  const credentials = new CredentialStore({ file: join(dir, "credentials.json") });
  const owner = await credentials.issue({ principal: "owner", preset: "owner" });
  const spare = await credentials.issue({ principal: "owner", preset: "owner" });
  const other = await credentials.issue({ principal: "other", preset: "owner" });
  const ownership = new OwnershipStore(join(dir, "ownership.json"));
  const reads = new ReadModel({ orchestrator: f.orc });
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const runtime = daemonExecutionRuntime({ ...identity, orchestrator: f.orc, credentials, ownership });
  f.orc.liveInput = runtime;
  f.orc.admissionExecution = { authorize: (policy) => runtime.authorizeAdmissionExecution(policy) };
  cleanups.push(async () => runtime.close());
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
    admissionRetries,
    operatorCommands,
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(f.orc) },
  });
  cleanups.push(async () => {
    await new Promise<void>((r) => setImmediate(r));
    await Promise.allSettled([...tasks]);
    await daemon.close();
  });
  const call = async (method: string, params: unknown, token = owner.token): Promise<ResponseMessage> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: randomUUID(), method, params }),
    });
    return response.json() as Promise<ResponseMessage>;
  };
  const discovery = await call("operator.discover", {});
  if (!discovery.ok) throw new Error(JSON.stringify(discovery));
  const target = (discovery.result as { target: { workspaceId: string; instanceId: string } }).target;
  const preflight = value(
    await call("operator.preflight", { target, purpose: "workflow", workflowId: "review", vars: {} }),
  );
  const p = preflight as Record<string, string>;
  /** A run parked on its gate, admitted the way an operator admits one. */
  const parked = async () => {
    const admitted = OperatorMutationContracts["operator.admitRun"].result.parse(
      value(
        await call("operator.admitRun", {
          target,
          command: {
            workflowId: p.workflowId,
            workflowVersion: p.workflowVersion,
            expectedWorkflowRevision: p.expectedWorkflowRevision,
            expectedConfigGeneration: p.expectedConfigGeneration,
            vars: {},
          },
          retry: { idempotencyKey: `run-${randomUUID()}` },
        }),
      ),
    );
    if (admitted.state !== "resolved" || admitted.result.state !== "accepted") throw new Error("not admitted");
    const runId = admitted.result.runId;
    await vi.waitFor(async () => {
      const listed = value(await call("inputs.list", { runId })) as { inputs: unknown[] };
      expect(listed.inputs).toHaveLength(1);
    }, WAIT);
    // Parked, not still being driven: its interpreter has let go.
    await vi.waitFor(async () => expect((await f.orc.getState(runId)).run.status).toBe("paused"), WAIT);
    await vi.waitFor(async () => expect(await stores.leases.get(`run:${runId}`)).toBeUndefined(), WAIT);
    const input = (
      value(await call("inputs.list", { runId })) as {
        inputs: { id: string; stepRunId: string; presentationRevision?: string }[];
      }
    ).inputs[0]!;
    const decision = {
      lifetime: "durable" as const,
      runId,
      requestId: input.id,
      stepRunId: input.stepRunId,
      optionId: "approve",
      resume: false as const,
    };
    return { runId, input, decision };
  };
  const answers = async (runId: string) => (await stores.events.read(runId)).filter((e) => e.type === "human.answered");
  const cancels = async (runId: string) => (await stores.events.read(runId)).filter((e) => e.type === "run.cancelled");
  return { call, target, owner, spare, other, credentials, stores, journal, parked, answers, cancels, orc: f.orc };
}
function value(response: ResponseMessage): unknown {
  expect(response.ok, JSON.stringify(response)).toBe(true);
  if (!response.ok) throw new Error(JSON.stringify(response));
  return response.result;
}

it("answers once for a double submit, refuses a changed body, and is found by its key", async () => {
  const f = await fixture();
  const { runId, input, decision } = await f.parked();
  const retry = { idempotencyKey: "answer-key" };
  const params = { target: f.target, decision, retry };
  const [one, two] = await Promise.all([f.call("operator.answer", params), f.call("operator.answer", params)]);
  const settled = [one, two].filter((r) => r.ok).map((r) => (r as { result: Record<string, unknown> }).result);
  // A concurrent duplicate replays the receipt, is told the same operation is in progress, or, when
  // the first is slow to publish its claim (a slow disk), is refused at the retry catalog's lock.
  for (const r of [one, two])
    if (!r.ok)
      expect(r.error).toMatchObject(
        r.error.code === "STORE_LOCK_TIMEOUT"
          ? { details: { path: expect.stringMatching(/[\\/]admission-retries[\\/]catalog\.lock$/) } }
          : { code: "RUN_STATE", details: { state: "in-progress" } },
      );
  expect(settled.length).toBeGreaterThan(0);
  const receipt = OperatorMutationContracts["operator.answer"].result.parse(settled[0]);
  expect(receipt).toMatchObject({ runId, requestId: input.id, outcome: "recorded", operationId: expect.any(String) });
  const replay = OperatorMutationContracts["operator.answer"].result.parse(
    value(await f.call("operator.answer", params)),
  );
  expect(replay).toMatchObject({ operationId: receipt.operationId, replayed: true, outcome: "recorded" });
  expect(await f.answers(runId)).toHaveLength(1);
  expect((await f.answers(runId))[0]).toMatchObject({ payload: { commandId: receipt.operationId } });
  expect(JSON.stringify(replay)).not.toContain("answer-key");

  expect(await f.call("operator.answer", { ...params, decision: { ...decision, optionId: "reject" } })).toMatchObject({
    ok: false,
    error: { code: "RETRY_CONFLICT" },
  });
  expect(await f.answers(runId)).toHaveLength(1);

  const status = (key: string, token?: string, command = "answer") =>
    f.call("operator.commandStatus", { target: f.target, command, idempotencyKey: key }, token);
  expect(value(await status("answer-key"))).toMatchObject({
    state: "resolved",
    operationId: receipt.operationId,
    result: { runId, requestId: input.id, outcome: "recorded" },
  });
  expect(value(await status("never-sent"))).toMatchObject({ state: "absent" });
  // The key is scoped to its command, principal and workspace: nobody else learns of it.
  expect(value(await status("answer-key", undefined, "cancel"))).toMatchObject({ state: "absent" });
  expect(value(await status("answer-key", f.other.token))).toMatchObject({ state: "absent" });
  expect(await f.answers(runId)).toHaveLength(1);
});

it("offers the keyed lookup in hello.methods, never in the list released clients refuse (#2376)", async () => {
  const f = await fixture();
  const hello = value(await f.call("hello", { client: "test", ...helloOffer() }));
  expect(hello).toMatchObject({ methods: expect.arrayContaining(["operator.commandStatus"]) });
  expect(hello).toMatchObject({ capabilities: expect.arrayContaining(["operator.answer"]) });
  expect(hello).toMatchObject({ capabilities: expect.not.arrayContaining(["operator.commandStatus"]) });
});

it("keeps an unkeyed answer and cancel exactly as before", async () => {
  const f = await fixture();
  const { runId, input, decision } = await f.parked();
  const answered = value(await f.call("operator.answer", { target: f.target, decision }));
  expect(Object.keys(answered as object).sort()).toEqual(["asOf", "requestId", "runId"]);
  expect((await f.answers(runId))[0]!.payload).not.toHaveProperty("commandId");
  expect(input.presentationRevision).toMatch(/^pr1_/);
  const cancelled = value(await f.call("operator.cancel", { target: f.target, runId }));
  expect(Object.keys(cancelled as object).sort()).toEqual(["asOf", "runId"]);
});

it("refuses an answer to a question that changed since it was shown, keyed or not", async () => {
  const f = await fixture();
  const { runId, input, decision } = await f.parked();
  const page = value(await f.call("operator.page", { target: f.target, collection: "inputs", runId })) as {
    items: { presentationRevision?: string }[];
  };
  expect(page.items[0]!.presentationRevision).toBe(input.presentationRevision);
  const stale = { ...decision, presentationRevision: "pr1_shown-before-it-was-asked-again" };
  expect(await f.call("operator.answer", { target: f.target, decision: stale })).toMatchObject({
    ok: false,
    error: { code: "INPUT_STALE", details: { runId, requestId: input.id } },
  });
  const retry = { idempotencyKey: "stale-key" };
  expect(await f.call("operator.answer", { target: f.target, decision: stale, retry })).toMatchObject({
    ok: false,
    error: { code: "INPUT_STALE" },
  });
  // Refused before a claim is published: the key is not spent.
  expect(
    value(await f.call("operator.commandStatus", { target: f.target, command: "answer", idempotencyKey: "stale-key" })),
  ).toMatchObject({ state: "absent" });
  expect(await f.answers(runId)).toHaveLength(0);
  const current = { ...decision, presentationRevision: input.presentationRevision };
  expect(value(await f.call("operator.answer", { target: f.target, decision: current, retry }))).toMatchObject({
    outcome: "recorded",
  });
  expect(await f.answers(runId)).toHaveLength(1);
});

it("checks the revision and the credential under the run's writer lease", async () => {
  const f = await fixture();
  const { runId, decision, input } = await f.parked();
  const acquire = f.stores.leases.acquire.bind(f.stores.leases);
  let revoked = false;
  vi.spyOn(f.stores.leases, "acquire").mockImplementation(async (request) => {
    // The answer's own lease: revoke while it is being taken, after every earlier check.
    if (!revoked && request.resource === `run:${runId}` && request.holder.startsWith("orc")) {
      revoked = true;
      await f.credentials.revoke(f.owner.credential.id);
    }
    return acquire(request);
  });
  const params = {
    target: f.target,
    decision: { ...decision, presentationRevision: input.presentationRevision },
    retry: { idempotencyKey: "revoke-race" },
  };
  expect(await f.call("operator.answer", params)).toMatchObject({ ok: false, error: { code: "AUTH_INVALID" } });
  expect(revoked).toBe(true);
  expect(await f.answers(runId)).toHaveLength(0);
  vi.restoreAllMocks();
  // The bound claim has no outcome; the same principal's other credential sees it pending and
  // finishes it with the same command.
  expect(
    value(
      await f.call(
        "operator.commandStatus",
        { target: f.target, command: "answer", idempotencyKey: "revoke-race" },
        f.spare.token,
      ),
    ),
  ).toMatchObject({ state: "in-progress" });
  expect(value(await f.call("operator.answer", params, f.spare.token))).toMatchObject({
    outcome: "recorded",
    replayed: true,
  });
  expect(await f.answers(runId)).toHaveLength(1);
});

it("recovers a crash before the answer is recorded by applying it once", async () => {
  const f = await fixture();
  const { runId, decision } = await f.parked();
  const acquire = f.stores.leases.acquire.bind(f.stores.leases);
  let crashed = false;
  vi.spyOn(f.stores.leases, "acquire").mockImplementation(async (request) => {
    if (!crashed && request.resource === `run:${runId}` && request.holder.startsWith("orc")) {
      crashed = true;
      throw new Error("process died before the answer was appended");
    }
    return acquire(request);
  });
  const params = { target: f.target, decision, retry: { idempotencyKey: "crash-before" } };
  expect((await f.call("operator.answer", params)).ok).toBe(false);
  expect(await f.answers(runId)).toHaveLength(0);
  const receipt = value(await f.call("operator.answer", params));
  expect(receipt).toMatchObject({ outcome: "recorded", replayed: true });
  expect(await f.answers(runId)).toHaveLength(1);
});

it("recovers a crash after the answer is recorded without answering again", async () => {
  const f = await fixture();
  const { runId, decision } = await f.parked();
  const write = f.journal.write.bind(f.journal);
  let crashed = false;
  vi.spyOn(f.journal, "write").mockImplementation(async (record) => {
    if (!crashed && record.kind === "input.answer" && record.phase === "accepted") {
      crashed = true;
      throw new Error("process died before the receipt was published");
    }
    return write(record);
  });
  const params = { target: f.target, decision, retry: { idempotencyKey: "crash-after" } };
  expect((await f.call("operator.answer", params)).ok).toBe(false);
  expect(await f.answers(runId)).toHaveLength(1);
  // The reply was lost: the lookup says nothing is recorded yet, and never finishes it.
  const lookup = { target: f.target, command: "answer", idempotencyKey: "crash-after" };
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({ state: "in-progress" });
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({ state: "in-progress" });
  const receipt = value(await f.call("operator.answer", params)) as { operationId: string };
  expect(receipt).toMatchObject({ outcome: "recorded", replayed: true });
  expect(await f.answers(runId)).toHaveLength(1);
  expect((await f.answers(runId))[0]).toMatchObject({ payload: { commandId: receipt.operationId } });
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({
    state: "resolved",
    operationId: receipt.operationId,
  });
});

it("cancels once under a key, replays it, and says when the run had already ended", async () => {
  const f = await fixture();
  const { runId } = await f.parked();
  const params = { target: f.target, runId, reason: "Synthetic", retry: { idempotencyKey: "cancel-key" } };
  const first = value(await f.call("operator.cancel", params)) as { operationId: string };
  expect(first).toMatchObject({ runId, outcome: "cancelled", status: "cancelled", replayed: false });
  expect((await f.cancels(runId))[0]).toMatchObject({ payload: { commandId: first.operationId } });
  expect(value(await f.call("operator.cancel", params))).toMatchObject({
    operationId: first.operationId,
    replayed: true,
    outcome: "cancelled",
  });
  expect(await f.call("operator.cancel", { ...params, reason: "Different" })).toMatchObject({
    ok: false,
    error: { code: "RETRY_CONFLICT" },
  });
  expect(
    value(await f.call("operator.cancel", { ...params, retry: { idempotencyKey: "cancel-again" } })),
  ).toMatchObject({ outcome: "ended", status: "cancelled" });
  expect((await f.stores.events.read(runId)).filter((e) => e.type === "run.cancelled")).toHaveLength(1);
  expect(
    value(
      await f.call("operator.commandStatus", { target: f.target, command: "cancel", idempotencyKey: "cancel-key" }),
    ),
  ).toMatchObject({ state: "resolved", result: { outcome: "cancelled" } });
});

/** Fail the first `run.cancelled` append of `runId`: the process stops at the cancel's marker. */
function crashAtCancelMarker(f: Awaited<ReturnType<typeof fixture>>, runId: string) {
  const append = f.stores.events.append.bind(f.stores.events);
  const state = { crashed: false };
  vi.spyOn(f.stores.events, "append").mockImplementation(async (event) => {
    if (!state.crashed && event.type === "run.cancelled" && event.runId === runId) {
      state.crashed = true;
      throw new Error("process died before run.cancelled was appended");
    }
    return append(event);
  });
  return state;
}

it("recovers a cancel that stopped before its marker by cancelling once", async () => {
  const f = await fixture();
  const { runId } = await f.parked();
  const crash = crashAtCancelMarker(f, runId);
  const params = { target: f.target, runId, retry: { idempotencyKey: "cancel-crash-before" } };
  expect((await f.call("operator.cancel", params)).ok).toBe(false);
  expect(crash.crashed).toBe(true);
  expect(await f.cancels(runId)).toHaveLength(0);
  expect((await f.orc.getState(runId)).run.status).not.toBe("cancelled");
  const lookup = { target: f.target, command: "cancel", idempotencyKey: "cancel-crash-before" };
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({ state: "in-progress" });
  vi.restoreAllMocks();
  const receipt = value(await f.call("operator.cancel", params)) as { operationId: string };
  expect(receipt).toMatchObject({ runId, outcome: "cancelled", status: "cancelled", replayed: true });
  expect(await f.cancels(runId)).toHaveLength(1);
  expect((await f.cancels(runId))[0]).toMatchObject({ payload: { commandId: receipt.operationId } });
});

it("recovers a cancel that stopped after its marker without cancelling again", async () => {
  const f = await fixture();
  const { runId } = await f.parked();
  const write = f.journal.write.bind(f.journal);
  let crashed = false;
  vi.spyOn(f.journal, "write").mockImplementation(async (record) => {
    if (!crashed && record.kind === "run.cancel" && record.phase === "accepted") {
      crashed = true;
      throw new Error("process died before the receipt was published");
    }
    return write(record);
  });
  const params = { target: f.target, runId, retry: { idempotencyKey: "cancel-crash-after" } };
  expect((await f.call("operator.cancel", params)).ok).toBe(false);
  expect(crashed).toBe(true);
  const marker = (await f.cancels(runId))[0];
  expect(marker).toMatchObject({ payload: { commandId: expect.any(String) } });
  const lookup = { target: f.target, command: "cancel", idempotencyKey: "cancel-crash-after" };
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({ state: "in-progress" });
  const cancel = vi.spyOn(f.orc, "cancel");
  const receipt = value(await f.call("operator.cancel", params)) as { operationId: string };
  // Found by its marker: the original outcome, and the engine's cancel is never called again.
  expect(receipt).toMatchObject({ runId, outcome: "cancelled", status: "cancelled", replayed: true });
  expect(receipt.operationId).toBe((marker!.payload as { commandId: string }).commandId);
  expect(cancel).not.toHaveBeenCalled();
  expect(await f.cancels(runId)).toHaveLength(1);
  expect(value(await f.call("operator.commandStatus", lookup))).toMatchObject({
    state: "resolved",
    operationId: receipt.operationId,
    result: { outcome: "cancelled" },
  });
});

it("says unknown, and cancels nothing, when an interrupted cancel's run ended without its marker", async () => {
  const f = await fixture();
  const { runId } = await f.parked();
  crashAtCancelMarker(f, runId);
  const params = { target: f.target, runId, retry: { idempotencyKey: "cancel-unknown" } };
  expect((await f.call("operator.cancel", params)).ok).toBe(false);
  vi.restoreAllMocks();
  // Someone else ends the run before the retry.
  value(await f.call("operator.cancel", { target: f.target, runId }));
  expect(await f.cancels(runId)).toHaveLength(1);
  expect((await f.cancels(runId))[0]!.payload).not.toHaveProperty("commandId");
  const cancel = vi.spyOn(f.orc, "cancel");
  expect(value(await f.call("operator.cancel", params))).toMatchObject({
    runId,
    outcome: "unknown",
    status: "cancelled",
    replayed: true,
  });
  expect(cancel).not.toHaveBeenCalled();
  expect(await f.cancels(runId)).toHaveLength(1);
});

it("checks the cancel's credential under the run's lease, before its marker", async () => {
  const f = await fixture();
  const { runId } = await f.parked();
  const acquire = f.stores.leases.acquire.bind(f.stores.leases);
  let revoked = false;
  vi.spyOn(f.stores.leases, "acquire").mockImplementation(async (request) => {
    if (!revoked && request.resource === `run:${runId}` && request.note === "cancel") {
      revoked = true;
      await f.credentials.revoke(f.owner.credential.id);
    }
    return acquire(request);
  });
  const params = { target: f.target, runId, retry: { idempotencyKey: "cancel-revoked" } };
  expect(await f.call("operator.cancel", params)).toMatchObject({ ok: false, error: { code: "AUTH_INVALID" } });
  expect(revoked).toBe(true);
  expect(await f.cancels(runId)).toHaveLength(0);
  vi.restoreAllMocks();
  expect(value(await f.call("operator.cancel", params, f.spare.token))).toMatchObject({
    outcome: "cancelled",
    replayed: true,
  });
  expect(await f.cancels(runId)).toHaveLength(1);
});
