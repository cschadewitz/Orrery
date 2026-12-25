/**
 * The mobile command surface (#476, protocol 2.124) through the real authenticated daemon, the
 * file retry journal, the file device registry and the file run store: a phone cancels a run,
 * confirmed with its enrolled confirmation key over the daemon's nonce and authorized by the
 * device's own credential alone, and answers a phone gate (#476, 2.172): a gate its workflow
 * marked `phone: continue-or-stop`, with Orrery's words and none of the author's. Every unmarked
 * gate stays on the desktop, whatever its option ids and labels. Launch is refused.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { generateKeyPairSync, randomUUID, sign, type KeyObject } from "node:crypto";
import { afterEach, describe, expect, it, vi } from "vitest";
import { OrreryError, parseWorkflow } from "@orrery/core";
import { PausingHumanInput, type ExecutionResumeAuthority } from "@orrery/engine";
import { fileStores } from "@orrery/store";
import {
  MOBILE_COMMAND_METHODS,
  MOBILE_COMMAND_REFUSED_MESSAGE,
  MOBILE_COMMANDS_CAPABILITY,
  MobileCatalogResultSchema,
  MobileCommandPresentationSchema,
  MobileCommandReceiptSchema,
  OperatorMutationContracts,
  mobileCommandSigningMessage,
  type MobileCommandPresentation,
  type ResponseMessage,
} from "@orrery/protocol";
import { submissionFixture } from "../../engine/test/request-submission-fixture.js";
import { RegisteredRetryClaims } from "../../engine/src/admission-retry.js";
import { DirectAdmissionService } from "../../engine/src/direct-admission.js";
import { RequestSubmissionService } from "../../engine/src/program/request-submission.js";
import { MemoryAdmissionStore } from "../../engine/src/program/submission-store.js";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { AdmissionRetryModel } from "../src/admission-retry.js";
import {
  CredentialStore,
  DeviceRegistry,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
} from "../src/auth/index.js";
import { ReadModel } from "../src/read-model.js";
import { ControlModel } from "../src/control.js";
import { daemonExecutionRuntime } from "../src/execution-runtime.js";
import { OperatorCommandModel } from "../src/operator-commands.js";
import { commandDigest, idempotencyKey } from "../src/mobile-commands.js";
import { startDaemon } from "../src/server.js";

const cleanups: (() => Promise<unknown>)[] = [];
const WAIT = { timeout: 20_000, interval: 25 };
afterEach(async () => {
  vi.restoreAllMocks();
  for (const close of cleanups.splice(0).reverse()) await close();
});

/** Author-defined gates: workflow id, question, and each option's id and label. */
const GATES: readonly (readonly [string, string, readonly (readonly [string, string])[]])[] = [
  [
    "rollback",
    "Error rate doubled after the deploy",
    [
      ["yes", "Keep the current release"],
      ["no", "Roll back"],
    ],
  ],
  [
    "migration",
    "Run the schema change on production",
    [
      ["approve", "Drop the legacy tables now"],
      ["reject", "Keep writing to both schemas"],
    ],
  ],
  [
    "canonical",
    "Continue?",
    [
      ["approve", "Approve"],
      ["reject", "Reject"],
    ],
  ],
];

/**
 * Author text planted in phone gates (#476, 2.172): the question, each label, a consequence, a
 * node name and a later step's prompt. None of it may reach any mobile reply.
 */
const PLANTED = {
  question: "PLANTED-QUESTION-4c1e",
  continueLabel: "PLANTED-LABEL-CONTINUE-4c1e",
  stopLabel: "PLANTED-LABEL-STOP-4c1e",
  consequence: "PLANTED-CONSEQUENCE-4c1e",
  name: "PLANTED-NAME-4c1e",
  prompt: "PLANTED-PROMPT-4c1e",
} as const;

/** A phone gate, `deploy`: `ship` continues past it, `halt` routes to an end that stops the run. */
const RELEASE = `id: release
name: Release
version: "1"
start: start
nodes:
  start: {type: start}
  deploy:
    type: gate
    name: "${PLANTED.name}"
    phone: continue-or-stop
    question: "${PLANTED.question}"
    options:
      - {id: ship, label: "${PLANTED.continueLabel}", consequence: "${PLANTED.consequence}"}
      - {id: halt, label: "${PLANTED.stopLabel}"}
  publish: {type: set, vars: {published: true}}
  stopped: {type: end, outcome: cancelled}
  done: {type: end}
edges:
  - {from: start, to: deploy}
  - {from: deploy, to: stopped, when: "choice == 'halt'"}
  - {from: deploy, to: publish, when: "choice == 'ship'"}
  - {from: publish, to: done}
`;

/** The same marked gate, continuing into a step whose prompt is author text (a plugin's node). */
const PROMPTED = `id: prompted
name: Prompted
version: "1"
start: start
nodes:
  start: {type: start}
  approve-build:
    type: gate
    phone: continue-or-stop
    question: "${PLANTED.question}"
    options: [{id: go, label: "${PLANTED.continueLabel}"}, {id: stop, label: "${PLANTED.stopLabel}"}]
  build: {type: "custom:notes", description: "${PLANTED.name}", prompt: "${PLANTED.prompt}"}
  stopped: {type: end, outcome: failure}
  done: {type: end}
edges:
  - {from: start, to: approve-build}
  - {from: approve-build, to: build, when: "choice == 'go'"}
  - {from: approve-build, to: stopped}
  - {from: build, to: done}
`;

async function fixture(opts: { mobile?: boolean } = {}) {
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
  // Gates whose option ids are the familiar ones and whose labels, the words the desktop shows,
  // say something else, or only the same thing. A phone cannot tell them apart: all stay on the
  // desktop.
  for (const [id, question, options] of GATES) {
    const listed = options.map(([option, label]) => `{id: "${option}", label: "${label}"}`).join(", ");
    const edges = options.map(([option]) => `{from: gate, to: end, when: "choice == '${option}'"}`).join(", ");
    f.orc.workflows.register(
      parseWorkflow(`id: ${id}
name: ${id}
version: "1"
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: "${question}", options: [${listed}]}
  end: {type: end}
edges: [{from: start, to: gate}, ${edges}]
`),
    );
  }
  f.orc.workflows.register(parseWorkflow(RELEASE));
  f.orc.workflows.register(parseWorkflow(PROMPTED));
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
  const registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  const audit = new MemoryAuditSink();
  const owner = await credentials.issue({ principal: "owner", preset: "owner" });
  const spare = await credentials.issue({ principal: "owner", preset: "owner" });
  const other = await credentials.issue({ principal: "other", preset: "owner" });
  // The desktop's device administration, which the owner preset gives only with the flag on.
  const admin = await credentials.issue({
    principal: "owner",
    permissions: ["devices.manage"],
    scope: { workflows: "*", runs: "all" },
  });
  const ownership = new OwnershipStore(join(dir, "ownership.json"));
  const reads = new ReadModel({ orchestrator: f.orc });
  const control = new ControlModel({ orchestrator: f.orc, reads });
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
    control,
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
    ...(opts.mobile === false ? {} : { devicesSource: { registry, pushFile: join(dir, "device-push.json") } }),
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(f.orc), audit },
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
  const preflightOf = async (workflowId: string) =>
    value(await call("operator.preflight", { target, purpose: "workflow", workflowId, vars: {} })) as Record<
      string,
      string
    >;
  const p = await preflightOf("review");
  /** A run parked on its gate, admitted the way an operator admits one. */
  const parked = async (workflowId = "review") => {
    const pf = workflowId === "review" ? p : await preflightOf(workflowId);
    const admitted = OperatorMutationContracts["operator.admitRun"].result.parse(
      value(
        await call("operator.admitRun", {
          target,
          command: {
            workflowId: pf.workflowId,
            workflowVersion: pf.workflowVersion,
            expectedWorkflowRevision: pf.expectedWorkflowRevision,
            expectedConfigGeneration: pf.expectedConfigGeneration,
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
  const parkedOf = async (runId: string) => (await f.orc.getState(runId)).run.status === "paused";
  return {
    call,
    target,
    owner,
    spare,
    other,
    credentials,
    stores,
    journal,
    parked,
    answers,
    registry,
    audit,
    p,
    workspaceId,
    parkedOf,
    control,
    operatorCommands,
    admin: admin.token,
  };
}
function value(response: ResponseMessage): unknown {
  expect(response.ok, JSON.stringify(response)).toBe(true);
  if (!response.ok) throw new Error(JSON.stringify(response));
  return response.result;
}

type Fixture = Awaited<ReturnType<typeof fixture>>;

interface Phone {
  token: string;
  enrollmentId: string;
  credentialId: string;
  confirm: KeyObject;
}

const spki = (key: KeyObject) => key.export({ format: "der", type: "spki" }).toString("base64");
const p256 = () => generateKeyPairSync("ec", { namedCurve: "prime256v1" });

/**
 * An enrolled phone of `principal`, with a confirmation key unless `confirmKey` is false. Its
 * credential holds the command grant exactly when the policy is `commands`, as
 * `devices.setPolicy` leaves it, unless `grant` says otherwise.
 */
async function enroll(
  f: Fixture,
  policy: { mode: "read-only" | "commands"; artifactBodies?: "none" | "allowlisted" },
  opts: {
    principal?: string;
    confirmKey?: boolean;
    grant?: boolean;
    scope?: { workflows: "*" | string[]; runs: "all" | "owned" };
  } = {},
): Promise<Phone> {
  const enrollmentId = `enrollment-${randomUUID().slice(0, 8)}`;
  const principal = opts.principal ?? "owner";
  const scope = opts.scope ?? { workflows: "*" as const, runs: "all" as const };
  const grant = opts.grant ?? policy.mode === "commands";
  const issued = await f.credentials.issue({
    principal,
    scope,
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions: grant ? ["mobile.read", "mobile.command"] : ["mobile.read"],
    ttlMs: 600_000,
  });
  const device = p256();
  const confirm = p256();
  const at = new Date();
  await f.registry.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal,
      credentialId: issued.credential.id,
      deviceKey: spki(device.publicKey),
      ...(opts.confirmKey === false ? {} : { confirmKey: spki(confirm.publicKey) }),
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope,
      policy,
      policyRevision: `policy-${randomUUID().slice(0, 8)}`,
      createdAt: at.toISOString(),
      expiresAt: new Date(at.getTime() + 600_000).toISOString(),
    });
  });
  return { token: issued.token, enrollmentId, credentialId: issued.credential.id, confirm: confirm.privateKey };
}

const commandId = () => randomUUID().replaceAll("-", "");

/** The submission for `presentation`, signed by `key` (the phone's confirmation key by default). */
function signed(
  f: Fixture,
  phone: Phone,
  presentation: MobileCommandPresentation,
  overrides: { commandId?: string; nonce?: string; key?: KeyObject; payload?: Record<string, string> } = {},
) {
  const id = overrides.commandId ?? commandId();
  const payload = overrides.payload ?? presentation.payload;
  const message = mobileCommandSigningMessage({
    workspaceId: f.workspaceId,
    enrollmentId: phone.enrollmentId,
    commandId: id,
    kind: presentation.kind,
    presentationRevision: presentation.presentationRevision,
    nonce: overrides.nonce ?? presentation.nonce!,
    target: presentation.target,
    payload,
  });
  return {
    commandId: id,
    kind: presentation.kind,
    target: presentation.target,
    presentationRevision: presentation.presentationRevision,
    payload,
    signature: sign("sha256", Buffer.from(message, "utf8"), overrides.key ?? phone.confirm).toString("base64"),
  };
}

async function prepare(f: Fixture, phone: Phone, kind: string, target: object, payload: object = {}) {
  return MobileCommandPresentationSchema.parse(
    value(await f.call("mobile.commandPrepare", { kind, target, payload }, phone.token)),
  );
}

function refused(response: ResponseMessage, reason: string): void {
  expect(response).toMatchObject({
    ok: false,
    error: {
      code: "MOBILE_COMMAND_REFUSED",
      message: MOBILE_COMMAND_REFUSED_MESSAGE,
      details: { retryable: false, reason },
    },
  });
}

/** How many times `runId` was cancelled, by its log. */
const cancelled = async (f: Fixture, runId: string) =>
  (await f.stores.events.read(runId)).filter((e) => e.type === "run.cancelled").length;

const answerTarget = (parked: Awaited<ReturnType<Fixture["parked"]>>) => ({
  runId: parked.runId,
  stepRunId: parked.input.stepRunId,
  requestId: parked.input.id,
});

describe("mobile commands", () => {
  it("are absent with the flag off: no device source, no method", async () => {
    const f = await fixture({ mobile: false });
    const hello = value(await f.call("hello", { client: "t", protocol: { major: 2, minor: 0 } })) as {
      methods: string[];
    };
    for (const method of MOBILE_COMMAND_METHODS) {
      expect(hello.methods).not.toContain(method);
      expect((await f.call(method, {})).ok).toBe(false);
    }
  });

  it("refuse a read-only enrollment, and only the owner can enable them", async () => {
    const f = await fixture();
    const phone = await enroll(f, { mode: "read-only" });
    for (const method of MOBILE_COMMAND_METHODS.filter((m) => m !== "mobile.commandGet"))
      expect(await f.call(method, {}, phone.token)).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    const session = value(await f.call("mobile.session", {}, phone.token)) as {
      data: { mode: string; policy: { mode: string }; capabilities: string[] };
    };
    expect(session.data).toMatchObject({ mode: "read-only", policy: { mode: "read-only" } });
    expect(session.data.capabilities).not.toContain(MOBILE_COMMANDS_CAPABILITY);
    // A device can never set its own policy.
    const upgrade = { enrollmentId: phone.enrollmentId, policy: { mode: "commands" } };
    expect(await f.call("devices.setPolicy", upgrade, phone.token)).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN" },
    });
    // The owner can, and the revision moves.
    const before = f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policyRevision;
    expect(value(await f.call("devices.setPolicy", upgrade, f.admin))).toMatchObject({
      device: { policy: { mode: "commands" }, confirmKeyFingerprint: expect.stringMatching(/^sha256:/) },
    });
    const after = f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policyRevision;
    expect(after).not.toBe(before);
    // The device's own credential gained the command grant, and nothing else.
    const granted = f.credentials.current(phone.credentialId);
    expect(granted.ok && [...granted.principal.mobilePermissions!].sort()).toEqual(["mobile.command", "mobile.read"]);
    expect(granted.ok && granted.principal.permissions.size).toBe(0);
    const enabled = value(await f.call("mobile.session", {}, phone.token)) as typeof session;
    expect(enabled.data).toMatchObject({ mode: "read-only", policy: { mode: "commands" } });
    expect(enabled.data.capabilities).toContain(MOBILE_COMMANDS_CAPABILITY);
    // Without a confirmation key, commands cannot be enabled at all.
    const keyless = await enroll(f, { mode: "read-only" }, { confirmKey: false });
    expect(
      await f.call("devices.setPolicy", { enrollmentId: keyless.enrollmentId, policy: { mode: "commands" } }, f.admin),
    ).toMatchObject({ ok: false, error: { code: "NOT_SUPPORTED", details: { reason: "no-confirm-key" } } });
  });

  it("setMode switches the mode alone: a toggle from a stale list cannot restore withdrawn artifact bodies", async () => {
    const f = await fixture();
    const phone = await enroll(f, { mode: "read-only", artifactBodies: "allowlisted" });
    // The owner's list, drawn while the grant stood...
    const listed = value(await f.call("devices.list", {}, f.admin)) as {
      devices: { enrollmentId: string; policy: { artifactBodies?: string } }[];
    };
    expect(listed.devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policy.artifactBodies).toBe(
      "allowlisted",
    );
    // ...then the grant is withdrawn in another client...
    value(
      await f.call(
        "devices.setPolicy",
        { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "none" } },
        f.admin,
      ),
    );
    // ...and Allow commands and Make read-only, sent as devices.setMode, leave it withdrawn.
    let revision = f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policyRevision;
    for (const mode of ["commands", "read-only"] as const) {
      expect(value(await f.call("devices.setMode", { enrollmentId: phone.enrollmentId, mode }, f.admin))).toMatchObject(
        {
          device: { policy: { mode, artifactBodies: "none" } },
        },
      );
      const stored = f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!;
      expect(stored.policy).toEqual({ mode, artifactBodies: "none" });
      // The policy revision moved, as for every change; the grant did not come back.
      expect(stored.policyRevision).not.toBe(revision);
      revision = stored.policyRevision;
      const granted = f.credentials.current(phone.credentialId);
      expect(granted.ok && granted.principal.mobilePermissions!.has("mobile.command")).toBe(mode === "commands");
    }
    // A grant made after the list is kept the same way.
    value(
      await f.call(
        "devices.setPolicy",
        { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
        f.admin,
      ),
    );
    expect(
      value(await f.call("devices.setMode", { enrollmentId: phone.enrollmentId, mode: "commands" }, f.admin)),
    ).toMatchObject({ device: { policy: { mode: "commands", artifactBodies: "allowlisted" } } });
  });

  it("setMode is the owner's only: a phone cannot call it, and it keeps setPolicy's refusals", async () => {
    const f = await fixture();
    const phone = await enroll(f, { mode: "read-only" });
    const hello = value(await f.call("hello", { client: "t", protocol: { major: 2, minor: 0 } }, f.admin)) as {
      methods: string[];
    };
    expect(hello.methods).toContain("devices.setMode");
    // A device credential is refused it, as every owner method, and changes nothing.
    const before = f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!;
    for (const mode of ["commands", "read-only"] as const)
      expect(await f.call("devices.setMode", { enrollmentId: phone.enrollmentId, mode }, phone.token)).toMatchObject({
        ok: false,
        error: { code: "AUTH_FORBIDDEN" },
      });
    expect(f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)).toEqual(before);
    // Without a confirmation key, commands cannot be enabled through it either.
    const keyless = await enroll(f, { mode: "read-only" }, { confirmKey: false });
    expect(
      await f.call("devices.setMode", { enrollmentId: keyless.enrollmentId, mode: "commands" }, f.admin),
    ).toMatchObject({ ok: false, error: { code: "NOT_SUPPORTED", details: { reason: "no-confirm-key" } } });
    // It takes the mode and the enrollment, nothing else: no grant rides along.
    expect(
      await f.call(
        "devices.setMode",
        { enrollmentId: phone.enrollmentId, mode: "read-only", artifactBodies: "allowlisted" },
        f.admin,
      ),
    ).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
    expect(
      await f.call("devices.setMode", { enrollmentId: "enr_no_such_phone", mode: "read-only" }, f.admin),
    ).toMatchObject({ ok: false, error: { code: "DEVICE_NOT_FOUND" } });
  });

  it("setPolicy still replaces the whole policy: a caller that omits artifactBodies withdraws it", async () => {
    const f = await fixture();
    const phone = await enroll(f, { mode: "read-only", artifactBodies: "allowlisted" });
    // What a v0.10.0 client sends to take the grant away, on this daemon.
    expect(
      value(
        await f.call("devices.setPolicy", { enrollmentId: phone.enrollmentId, policy: { mode: "commands" } }, f.admin),
      ),
    ).toMatchObject({ device: { policy: { mode: "commands", artifactBodies: "none" } } });
    expect(f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policy).toEqual({
      mode: "commands",
      artifactBodies: "none",
    });
  });

  it("applies a confirmed command once, replays the receipt, and refuses a changed body under the id", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const other = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const presentation = await prepare(f, phone, "cancel", { runId: parked.runId });
    expect(presentation).toMatchObject({
      actionable: true,
      consequence: { key: "CANCEL_RUN" },
      evidence: { completeness: "complete" },
    });
    // Preparing changed nothing.
    expect(await cancelled(f, parked.runId)).toBe(0);
    const params = signed(f, phone, presentation);
    const receipt = MobileCommandReceiptSchema.parse(value(await f.call("mobile.commandSubmit", params, phone.token)));
    expect(receipt).toMatchObject({
      state: "resolved",
      commandId: params.commandId,
      outcome: "cancelled",
      replayed: false,
      runId: parked.runId,
      attribution: { principalId: "owner", enrollmentId: phone.enrollmentId, via: "mobile" },
    });
    expect(await cancelled(f, parked.runId)).toBe(1);
    // The same submission again: the original receipt, and still one cancel.
    expect(value(await f.call("mobile.commandSubmit", params, phone.token))).toMatchObject({
      state: "resolved",
      replayed: true,
      outcome: "cancelled",
    });
    expect(await cancelled(f, parked.runId)).toBe(1);
    // A different command under the same id is refused, whatever it signs.
    const elsewhere = await prepare(f, phone, "cancel", { runId: other.runId });
    const changed = signed(f, phone, elsewhere, { commandId: params.commandId });
    refused(await f.call("mobile.commandSubmit", changed, phone.token), "conflict");
    expect(await cancelled(f, other.runId)).toBe(0);
    // A copied bearer without the confirmation key cannot replay it either.
    const forged = signed(f, phone, presentation, { commandId: params.commandId, key: p256().privateKey });
    refused(await f.call("mobile.commandSubmit", forged, phone.token), "signature");
    expect(await cancelled(f, parked.runId)).toBe(1);
    // The lookup reads the receipt, for this enrollment only.
    expect(value(await f.call("mobile.commandGet", { commandId: params.commandId }, phone.token))).toMatchObject({
      state: "resolved",
      outcome: "cancelled",
    });
    const second = await enroll(f, { mode: "commands" });
    expect(value(await f.call("mobile.commandGet", { commandId: params.commandId }, second.token))).toMatchObject({
      state: "absent",
    });
    // Audited with its attribution.
    const audited = f.audit.records.filter((r) => r.operation === "mobile.commandSubmit" && r.event === "operation");
    expect(audited[0]).toMatchObject({
      actor: { principal: "owner", credential: phone.credentialId },
      target: { enrollmentId: phone.enrollmentId, commandId: params.commandId, kind: "cancel", via: "mobile" },
      outcome: "succeeded",
      reason: "cancelled",
    });
    expect(audited.some((r) => r.outcome === "failed" && r.reason === "conflict")).toBe(true);
  });

  it("requires the confirmation key's signature over this nonce and this revision", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const target = { runId: parked.runId };
    // Another key.
    let presentation = await prepare(f, phone, "cancel", target);
    refused(
      await f.call("mobile.commandSubmit", signed(f, phone, presentation, { key: p256().privateKey }), phone.token),
      "signature",
    );
    // The nonce was spent by that attempt: the right key over it is now refused too.
    refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "nonce");
    // Another nonce.
    presentation = await prepare(f, phone, "cancel", target);
    refused(
      await f.call("mobile.commandSubmit", signed(f, phone, presentation, { nonce: "a".repeat(43) }), phone.token),
      "signature",
    );
    // A revision that was never presented has no nonce.
    presentation = await prepare(f, phone, "cancel", target);
    const unpresented = { ...presentation, presentationRevision: "mp1_never-presented" };
    refused(await f.call("mobile.commandSubmit", signed(f, phone, unpresented), phone.token), "nonce");
    // A signature without the field is not a submission at all.
    const { signature: _signature, ...unsigned } = signed(f, phone, presentation);
    expect(await f.call("mobile.commandSubmit", unsigned, phone.token)).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_MESSAGE" },
    });
    expect(await cancelled(f, parked.runId)).toBe(0);
    expect(await f.parkedOf(parked.runId)).toBe(true);
  });

  it("refuses a presentation that went stale, and one made before the policy changed", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const target = { runId: parked.runId };
    const presentation = await prepare(f, phone, "cancel", target);
    // Cancelled on the desktop meanwhile: the phone's presentation no longer holds.
    value(await f.call("operator.cancel", { target: f.target, runId: parked.runId }));
    refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "stale");
    expect(await cancelled(f, parked.runId)).toBe(1);
    // Now there is nothing to confirm.
    expect(await prepare(f, phone, "cancel", target)).toMatchObject({
      actionable: false,
      blocked: "not-available",
    });
    // A policy change after a presentation spends its standing: the nonce is refused.
    const next = await f.parked();
    const before = await prepare(f, phone, "cancel", { runId: next.runId });
    value(
      await f.call("devices.setPolicy", { enrollmentId: phone.enrollmentId, policy: { mode: "commands" } }, f.admin),
    );
    refused(await f.call("mobile.commandSubmit", signed(f, phone, before), phone.token), "nonce");
    // Disabled again: the phone is refused outright.
    value(
      await f.call("devices.setPolicy", { enrollmentId: phone.enrollmentId, policy: { mode: "read-only" } }, f.admin),
    );
    expect(
      await f.call(
        "mobile.commandPrepare",
        { kind: "cancel", target: { runId: next.runId }, payload: {} },
        phone.token,
      ),
    ).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN" },
    });
    expect(await cancelled(f, next.runId)).toBe(0);
    // And its credential no longer holds the command grant.
    const withdrawn = f.credentials.current(phone.credentialId);
    expect(withdrawn.ok && [...withdrawn.principal.mobilePermissions!]).toEqual(["mobile.read"]);
  });

  it("serves only the catalog: launch, unknown and reserved kinds, and options it does not offer are refused", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const catalog = MobileCatalogResultSchema.parse(value(await f.call("mobile.catalog", {}, phone.token)));
    expect(catalog.commands.map((c) => c.kind)).toEqual(["answer", "cancel"]);
    expect(catalog.launch).toEqual([]);
    const ask = (kind: string, target: object, payload: object = {}) =>
      f.call("mobile.commandPrepare", { kind, target, payload }, phone.token);
    refused(await ask("coordinator.ask", { runId: parked.runId }), "kind-reserved");
    refused(await ask("runs.revise", { runId: parked.runId }), "kind-unknown");
    // Launch keeps its name and is not served: no runtime authority a phone may hold exists yet.
    refused(await ask("launch", { workflowId: f.p.workflowId! }), "not-available");
    // Free text and extra members are not commands.
    expect(await ask("cancel", { runId: parked.runId }, { reason: "free text" })).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_MESSAGE" },
    });
    expect(await ask("answer", answerTarget(parked), { optionId: "not-offered" })).toMatchObject({
      ok: true,
      result: { actionable: false, blocked: "not-available" },
    });
    // A submission of a reserved or unserved kind is refused before anything is read.
    const submit = (kind: string, target: object) =>
      f.call(
        "mobile.commandSubmit",
        { commandId: commandId(), kind, target, payload: {}, presentationRevision: "mp1_x", signature: "AAAA" },
        phone.token,
      );
    refused(await submit("coordinator.ask", { runId: parked.runId }), "kind-reserved");
    refused(await submit("launch", { workflowId: f.p.workflowId! }), "not-available");
    // The owner cannot pin a launch list either: it is refused, not stored for later.
    expect(
      await f.call(
        "devices.setPolicy",
        {
          enrollmentId: phone.enrollmentId,
          policy: {
            mode: "commands",
            launch: [{ workflowId: f.p.workflowId!, workflowRevision: f.p.expectedWorkflowRevision! }],
          },
        },
        f.admin,
      ),
    ).toMatchObject({ ok: false, error: { code: "NOT_SUPPORTED", details: { reason: "launch-not-available" } } });
    expect(f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!.policy).not.toHaveProperty(
      "launch",
    );
  });

  it("cancels a run in scope once, and reports what the log says", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const presentation = await prepare(f, phone, "cancel", { runId: parked.runId });
    expect(presentation).toMatchObject({ actionable: true, consequence: { key: "CANCEL_RUN" } });
    const params = signed(f, phone, presentation);
    expect(value(await f.call("mobile.commandSubmit", params, phone.token))).toMatchObject({
      state: "resolved",
      outcome: "cancelled",
      status: "cancelled",
    });
    expect(value(await f.call("mobile.commandGet", { commandId: params.commandId }, phone.token))).toMatchObject({
      state: "resolved",
      outcome: "cancelled",
    });
    expect((await f.stores.events.read(parked.runId)).filter((e) => e.type === "run.cancelled")).toHaveLength(1);
    expect(await prepare(f, phone, "cancel", { runId: parked.runId })).toMatchObject({
      actionable: false,
      blocked: "not-available",
    });
  });

  it("acts with the device credential's own grant and scope, never combining another credential's", async () => {
    const f = await fixture();
    const parked = await f.parked();
    // Synthetic fake authority: alice's desktop credential holds both permissions and covers the run.
    await f.credentials.issue({
      principal: "alice",
      permissions: ["runs.read", "runs.control", "inputs.answer"],
      scope: { workflows: "*", runs: "all" },
    });
    const forbidden = { ok: false, error: { code: "AUTH_FORBIDDEN" } };
    const cancelOf = (phone: Phone) =>
      f.call("mobile.commandPrepare", { kind: "cancel", target: { runId: parked.runId }, payload: {} }, phone.token);
    const answerOf = (phone: Phone) =>
      f.call(
        "mobile.commandPrepare",
        { kind: "answer", target: answerTarget(parked), payload: { optionId: "approve" } },
        phone.token,
      );
    // The scope is on the phone, the permission only on the desktop credential: refused.
    const ungranted = await enroll(f, { mode: "commands" }, { principal: "alice", grant: false });
    expect(await cancelOf(ungranted)).toMatchObject(forbidden);
    expect(await answerOf(ungranted)).toMatchObject(forbidden);
    // The permission is on the phone, the scope only on the desktop credential: refused.
    const narrow = await enroll(
      f,
      { mode: "commands" },
      { principal: "alice", scope: { workflows: ["synthetic-other-workflow"], runs: "all" } },
    );
    expect(await cancelOf(narrow)).toMatchObject({ ok: false, error: { code: "RUN_NOT_FOUND" } });
    expect(await answerOf(narrow)).toMatchObject({ ok: false, error: { code: "RUN_NOT_FOUND" } });
    // Without that desktop credential, a phone whose own credential holds both acts by itself.
    const own = await enroll(f, { mode: "commands" }, { principal: "nobody" });
    const presentation = await prepare(f, own, "cancel", { runId: parked.runId });
    expect((await f.stores.events.read(parked.runId)).filter((e) => e.type === "run.cancelled")).toHaveLength(0);
    expect(value(await f.call("mobile.commandSubmit", signed(f, own, presentation), own.token))).toMatchObject({
      state: "resolved",
      outcome: "cancelled",
      attribution: { principalId: "nobody", enrollmentId: own.enrollmentId },
    });
    expect(await f.answers(parked.runId)).toHaveLength(0);
  });

  it("checks the device's own grant again at the effect boundary, under the run's lease", async () => {
    const f = await fixture();
    const parked = await f.parked();
    const phone = await enroll(f, { mode: "commands" });
    const presentation = await prepare(f, phone, "cancel", { runId: parked.runId });
    const acquire = f.stores.leases.acquire.bind(f.stores.leases);
    let withdrawn = false;
    vi.spyOn(f.stores.leases, "acquire").mockImplementation(async (request) => {
      // The cancel's own lease: the grant goes while it is taken, after every earlier check.
      if (!withdrawn && request.resource === `run:${parked.runId}` && request.note === "cancel") {
        withdrawn = true;
        await f.credentials.setDeviceCommandGrant(phone.credentialId, false);
      }
      return acquire(request);
    });
    expect(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token)).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN" },
    });
    expect(withdrawn).toBe(true);
    expect((await f.stores.events.read(parked.runId)).filter((e) => e.type === "run.cancelled")).toHaveLength(0);
    expect(await f.parkedOf(parked.runId)).toBe(true);
  });

  describe("gate answers stay on the desktop", () => {
    const mobileAudit = (f: Fixture) =>
      f.audit.records.filter((r) => typeof r.operation === "string" && r.operation.startsWith("mobile.command"));

    /**
     * Every way a phone can ask about this gate's answer is refused `not-available` with no
     * nonce, no option ids and none of the gate's own words, and changes nothing.
     */
    async function refusesGate(f: Fixture, workflowId: string, question: string, options: readonly string[][]) {
      const parked = await f.parked(workflowId);
      const phone = await enroll(f, { mode: "commands" });
      const target = answerTarget(parked);
      const device = () => f.registry.read().devices.find((d) => d.enrollmentId === phone.enrollmentId)!;
      const before = { device: device(), audit: mobileAudit(f).length };
      const authorText = [question, ...options.map(([, label]) => label!)];
      const notOffered = (response: ResponseMessage, sent: readonly string[]) => {
        expect(response, workflowId).toMatchObject({
          ok: true,
          result: { actionable: false, blocked: "not-available" },
        });
        const result = response.ok ? (response.result as Record<string, unknown>) : {};
        for (const member of ["nonce", "expiresAt", "options"]) expect(result, workflowId).not.toHaveProperty(member);
        const text = JSON.stringify(response);
        for (const words of authorText) if (!sent.includes(words)) expect(text, workflowId).not.toContain(words);
        // No option id the phone did not send itself.
        for (const [id] of options) if (!sent.includes(id!)) expect(text, workflowId).not.toContain(`"${id}"`);
        return MobileCommandPresentationSchema.parse(result);
      };
      const ask = (payload: Record<string, string>) =>
        f.call("mobile.commandPrepare", { kind: "answer", target, payload }, phone.token);
      // The probe the phone made to learn a gate's options (an option the gate does not offer):
      // the same refusal, and none of the gate's ids.
      const probed = notOffered(await ask({ optionId: "orrery-phone-options" }), ["orrery-phone-options"]);
      expect(probed.consequence.key).toBe("ANSWER_RECORD_ONLY");
      // Each of the gate's own options, named directly: refused the same way.
      for (const [id] of options) notOffered(await ask({ optionId: id! }), [id!]);
      // Nothing happened and nothing was kept: no answer, no command record, no audit entry.
      expect(await f.answers(parked.runId)).toHaveLength(0);
      expect(device()).toEqual(before.device);
      expect(mobileAudit(f)).toHaveLength(before.audit);
      // No nonce stands behind any of those presentations, so none can be submitted.
      refused(
        await f.call(
          "mobile.commandSubmit",
          signed(f, phone, probed, { nonce: "a".repeat(43), payload: { optionId: options[0]![0]! } }),
          phone.token,
        ),
        "nonce",
      );
      // And a submission without an option is not a command at all.
      expect(
        await f.call(
          "mobile.commandSubmit",
          signed(f, phone, probed, { nonce: "a".repeat(43), payload: {} }),
          phone.token,
        ),
      ).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
      expect(await f.answers(parked.runId)).toHaveLength(0);
      expect(await f.parkedOf(parked.runId)).toBe(true);
      // The desktop still answers it.
      value(
        await f.call("operator.answer", {
          target: f.target,
          decision: { ...parked.decision, optionId: options[0]![0]! },
        }),
      );
      expect(await f.answers(parked.runId)).toHaveLength(1);
    }

    it("refuses allowlisted ids paired with custom labels: the probe and the chosen option alike, with no nonce", async () => {
      const f = await fixture();
      for (const [id, question, options] of GATES.filter(([id]) => id !== "canonical"))
        await refusesGate(
          f,
          id,
          question,
          options.map((option) => [...option]),
        );
    });

    it("refuses a gate whose labels look canonical, and one with bare ids, the same way", async () => {
      const f = await fixture();
      const [, question, options] = GATES.find(([id]) => id === "canonical")!;
      await refusesGate(
        f,
        "canonical",
        question,
        options.map((option) => [...option]),
      );
      // `review` declares bare ids: its labels are its ids.
      await refusesGate(f, "review", "Continue?", [
        ["approve", "approve"],
        ["reject", "reject"],
      ]);
    });

    it("gives a read-only, an ungranted, an out-of-scope or a keyless device no options", async () => {
      const f = await fixture();
      const parked = await f.parked();
      const ask = (phone: Phone) =>
        f.call(
          "mobile.commandPrepare",
          { kind: "answer", target: answerTarget(parked), payload: { optionId: "orrery-phone-options" } },
          phone.token,
        );
      const readOnly = await enroll(f, { mode: "read-only" });
      const ungranted = await enroll(f, { mode: "commands" }, { grant: false });
      const outOfScope = await enroll(
        f,
        { mode: "commands" },
        { scope: { workflows: ["synthetic-other-workflow"], runs: "all" } },
      );
      const keyless = await enroll(f, { mode: "commands" }, { confirmKey: false });
      for (const [phone, code] of [
        [readOnly, "AUTH_FORBIDDEN"],
        [ungranted, "AUTH_FORBIDDEN"],
        [outOfScope, "RUN_NOT_FOUND"],
      ] as const) {
        const response = await ask(phone);
        expect(response, code).toMatchObject({ ok: false, error: { code } });
        expect(JSON.stringify(response)).not.toContain("approve");
      }
      // A phone with commands allowed but no confirmation key may prepare; it is refused the same
      // way as any other phone, and could never sign anyway.
      const response = await ask(keyless);
      expect(response).toMatchObject({ ok: true, result: { actionable: false, blocked: "not-available" } });
      for (const member of ["nonce", "expiresAt", "options"])
        expect(response.ok ? response.result : {}).not.toHaveProperty(member);
      expect(JSON.stringify(response)).not.toContain("approve");
      expect(await f.answers(parked.runId)).toHaveLength(0);
    });
  });

  describe("phone gates (2.172)", () => {
    type Parked = Awaited<ReturnType<Fixture["parked"]>>;
    const RELEASE_GATE = {
      shape: "continue-or-stop",
      workflowId: "release",
      stepName: "deploy",
      continueOptionId: "ship",
      stopOptionId: "halt",
    };
    const attention = async (f: Fixture, phone: Phone) =>
      value(await f.call("mobile.attention", {}, phone.token)) as {
        data: { items: { runId: string; source: string; phoneGate?: unknown }[] };
      };
    const itemOf = async (f: Fixture, phone: Phone, parked: Parked) =>
      (await attention(f, phone)).data.items.find((i) => i.runId === parked.runId && i.source === "gate");
    const events = async (f: Fixture, runId: string) => (await f.stores.events.read(runId)).map((e) => e.type);
    /** Resume on the desktop, as the person would, and wait for the run to finish. */
    async function resumed(f: Fixture, runId: string) {
      value(await f.call("runs.resume", { runId }));
      await vi.waitFor(async () => {
        const run = (await f.stores.events.read(runId)).find(
          (e) =>
            e.type.startsWith("run.") &&
            e.type !== "run.created" &&
            ["run.completed", "run.failed", "run.cancelled"].includes(e.type),
        );
        expect(run).toBeDefined();
      }, WAIT);
      return (await f.stores.events.read(runId)).find((e) =>
        ["run.completed", "run.failed", "run.cancelled"].includes(e.type),
      )!;
    }

    it("lists a marked gate with its verified marker for a phone that may answer it, and the desktop says so", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      expect((await itemOf(f, phone, parked))?.phoneGate).toEqual(RELEASE_GATE);
      // The desktop's inputs.list carries the same marker, beside the author's own text.
      const listed = value(await f.call("inputs.list", { runId: parked.runId })) as {
        inputs: { phoneGate?: unknown; question: string }[];
      };
      expect(listed.inputs[0]).toMatchObject({ question: PLANTED.question, phoneGate: RELEASE_GATE });
      // An unmarked gate has none, on either side.
      const review = await f.parked();
      expect((await itemOf(f, phone, review))?.phoneGate).toBeUndefined();
      const unmarked = value(await f.call("inputs.list", { runId: review.runId })) as { inputs: object[] };
      expect(unmarked.inputs[0]).not.toHaveProperty("phoneGate");
    });

    it("answers Continue once, with exactly one effect, and the run goes on past the gate when resumed", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      const presentation = await prepare(f, phone, "answer", answerTarget(parked), { optionId: "ship" });
      expect(presentation).toMatchObject({
        actionable: true,
        consequence: { key: "ANSWER_CONTINUE" },
        phoneGate: RELEASE_GATE,
        options: ["ship", "halt"],
      });
      expect(presentation.consequence.text).toContain("continues past deploy");
      expect(await f.answers(parked.runId)).toHaveLength(0);
      const params = signed(f, phone, presentation);
      const receipt = MobileCommandReceiptSchema.parse(
        value(await f.call("mobile.commandSubmit", params, phone.token)),
      );
      expect(receipt).toMatchObject({
        state: "resolved",
        kind: "answer",
        outcome: "recorded",
        replayed: false,
        runId: parked.runId,
        attribution: { principalId: "owner", enrollmentId: phone.enrollmentId, via: "mobile" },
      });
      const answered = await f.answers(parked.runId);
      expect(answered).toHaveLength(1);
      expect(answered[0]).toMatchObject({ payload: { answer: "ship" } });
      expect(await cancelled(f, parked.runId)).toBe(0);
      // Recorded, not resumed: the run is still parked until the desktop resumes it.
      expect(await f.parkedOf(parked.runId)).toBe(true);
      // Again under the same id: the original receipt, and still one answer.
      expect(value(await f.call("mobile.commandSubmit", params, phone.token))).toMatchObject({
        state: "resolved",
        replayed: true,
        outcome: "recorded",
      });
      expect(value(await f.call("mobile.commandGet", { commandId: params.commandId }, phone.token))).toMatchObject({
        state: "resolved",
        outcome: "recorded",
      });
      expect(await f.answers(parked.runId)).toHaveLength(1);
      // Answered: nothing to confirm any more.
      expect(await prepare(f, phone, "answer", answerTarget(parked), { optionId: "halt" })).toMatchObject({
        actionable: false,
        blocked: "not-available",
      });
      const finished = await resumed(f, parked.runId);
      expect(finished).toMatchObject({ type: "run.completed", payload: { outcome: "success" } });
      expect(await events(f, parked.runId)).not.toContain("run.cancelled");
    });

    it("answers Stop the run once, and the run stops at the gate when resumed", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      const presentation = await prepare(f, phone, "answer", answerTarget(parked), { optionId: "halt" });
      expect(presentation).toMatchObject({
        actionable: true,
        consequence: { key: "ANSWER_STOP" },
        phoneGate: RELEASE_GATE,
      });
      const params = signed(f, phone, presentation);
      expect(value(await f.call("mobile.commandSubmit", params, phone.token))).toMatchObject({
        state: "resolved",
        outcome: "recorded",
      });
      const answered = await f.answers(parked.runId);
      expect(answered).toHaveLength(1);
      expect(answered[0]).toMatchObject({ payload: { answer: "halt" } });
      // The phone's answer is the only effect: no cancel, no second answer.
      expect(await cancelled(f, parked.runId)).toBe(0);
      const finished = await resumed(f, parked.runId);
      expect(finished).toMatchObject({ type: "run.completed", payload: { outcome: "cancelled" } });
      // The publish step never ran.
      const steps = (await f.stores.events.read(parked.runId)).filter((e) => e.type === "step.scheduled");
      expect(steps.map((e) => (e.payload as { nodeId: string }).nodeId)).not.toContain("publish");
    });

    it("refuses an option the gate does not declare, and the cancel surface is unchanged", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      const other = await prepare(f, phone, "answer", answerTarget(parked), { optionId: "approve" });
      expect(other).toMatchObject({ actionable: false, blocked: "not-available" });
      for (const member of ["nonce", "options", "phoneGate"]) expect(other).not.toHaveProperty(member);
      const cancel = await prepare(f, phone, "cancel", { runId: parked.runId });
      expect(cancel).toMatchObject({ actionable: true, consequence: { key: "CANCEL_RUN" } });
      expect(cancel).not.toHaveProperty("phoneGate");
      expect(value(await f.call("mobile.commandSubmit", signed(f, phone, cancel), phone.token))).toMatchObject({
        outcome: "cancelled",
      });
      expect(await f.answers(parked.runId)).toHaveLength(0);
    });

    it("refuses a gate edited after it was read, at prepare and at submit", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      const target = answerTarget(parked);
      // eslint-disable-next-line @typescript-eslint/unbound-method -- applied with the instance below
      const original = ReadModel.prototype.inputPhoneGate;
      const edit = (change: (gate: Awaited<ReturnType<typeof original>>) => Awaited<ReturnType<typeof original>>) =>
        vi.spyOn(ReadModel.prototype, "inputPhoneGate").mockImplementation(async function (this: ReadModel, ...args) {
          return change(await original.apply(this, args));
        });
      // Its effects swapped after the phone read it: the confirmed revision no longer holds.
      let presentation = await prepare(f, phone, "answer", target, { optionId: "ship" });
      let spy = edit((gate) => gate && { ...gate, continueOptionId: "halt", stopOptionId: "ship" });
      refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "stale");
      spy.mockRestore();
      // Its marker gone after the phone read it: refused, and then not offered at all.
      presentation = await prepare(f, phone, "answer", target, { optionId: "ship" });
      spy = edit(() => undefined);
      refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "stale");
      const now = await prepare(f, phone, "answer", target, { optionId: "ship" });
      expect(now).toMatchObject({ actionable: false, blocked: "not-available" });
      for (const member of ["nonce", "options", "phoneGate"]) expect(now).not.toHaveProperty(member);
      expect((await itemOf(f, phone, parked))?.phoneGate).toBeUndefined();
      // Its step renamed: a different presentation as well.
      spy.mockRestore();
      presentation = await prepare(f, phone, "answer", target, { optionId: "halt" });
      spy = edit((gate) => gate && { ...gate, stepName: "deploy-prod" });
      refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "stale");
      spy.mockRestore();
      expect(await f.answers(parked.runId)).toHaveLength(0);
      expect(await f.parkedOf(parked.runId)).toBe(true);
      // A policy change between prepare and submit spends the nonce, as for any command.
      presentation = await prepare(f, phone, "answer", target, { optionId: "ship" });
      value(
        await f.call("devices.setPolicy", { enrollmentId: phone.enrollmentId, policy: { mode: "commands" } }, f.admin),
      );
      refused(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token), "nonce");
      expect(await f.answers(parked.runId)).toHaveLength(0);
    });

    it("never gives a read-only, ungranted, keyless or out-of-scope phone the marker", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const readOnly = await enroll(f, { mode: "read-only" });
      const ungranted = await enroll(f, { mode: "commands" }, { grant: false });
      const keyless = await enroll(f, { mode: "commands" }, { confirmKey: false });
      const outOfScope = await enroll(f, { mode: "commands" }, { scope: { workflows: ["review"], runs: "all" } });
      for (const phone of [readOnly, ungranted, keyless, outOfScope]) {
        const text = JSON.stringify(await f.call("mobile.attention", {}, phone.token));
        expect(text).not.toContain("phoneGate");
        expect(text).not.toContain('"ship"');
      }
      // The scoped-out phone does not see the item at all; the others see it with no marker.
      expect(await itemOf(f, outOfScope, parked)).toBeUndefined();
      expect(await itemOf(f, readOnly, parked)).toMatchObject({ source: "gate" });
      const ask = (phone: Phone) =>
        f.call(
          "mobile.commandPrepare",
          { kind: "answer", target: answerTarget(parked), payload: { optionId: "ship" } },
          phone.token,
        );
      expect(await ask(readOnly)).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
      expect(await ask(ungranted)).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
      expect(await ask(outOfScope)).toMatchObject({ ok: false, error: { code: "RUN_NOT_FOUND" } });
      // A keyless phone could never sign: it is prepared nothing it could confirm.
      const keylessAsk = await ask(keyless);
      expect(keylessAsk.ok).toBe(true);
      expect(JSON.stringify(keylessAsk)).not.toContain("phoneGate");
      expect(await f.answers(parked.runId)).toHaveLength(0);
    });

    it("sends none of the author's words in any mobile reply", async () => {
      const f = await fixture();
      const replies: ResponseMessage[] = [];
      const record = async (response: Promise<ResponseMessage>) => {
        const got = await response;
        replies.push(got);
        return got;
      };
      for (const [workflowId, ids] of [
        ["release", ["ship", "halt"]],
        ["prompted", ["go", "stop"]],
      ] as const) {
        const parked = await f.parked(workflowId);
        const phone = await enroll(f, { mode: "commands" });
        expect((await itemOf(f, phone, parked))?.phoneGate).toMatchObject({ continueOptionId: ids[0] });
        await record(f.call("mobile.session", {}, phone.token));
        await record(f.call("mobile.attention", {}, phone.token));
        await record(f.call("mobile.runs", {}, phone.token));
        await record(f.call("mobile.run", { runId: parked.runId }, phone.token));
        await record(f.call("mobile.catalog", {}, phone.token));
        const target = answerTarget(parked);
        await record(
          f.call("mobile.commandPrepare", { kind: "answer", target, payload: { optionId: ids[1] } }, phone.token),
        );
        const prepared = await record(
          f.call("mobile.commandPrepare", { kind: "answer", target, payload: { optionId: ids[0] } }, phone.token),
        );
        const params = signed(f, phone, MobileCommandPresentationSchema.parse(value(prepared)));
        expect(value(await record(f.call("mobile.commandSubmit", params, phone.token)))).toMatchObject({
          outcome: "recorded",
        });
        await record(f.call("mobile.commandGet", { commandId: params.commandId }, phone.token));
        await record(f.call("mobile.attention", {}, phone.token));
        await record(f.call("mobile.run", { runId: parked.runId }, phone.token));
      }
      const text = JSON.stringify(replies);
      expect(replies.every((r) => r.ok)).toBe(true);
      for (const planted of Object.values(PLANTED)) expect(text).not.toContain(planted);
    });
  });

  describe("an answer recorded by an earlier build (upgrade)", () => {
    /**
     * The device record an earlier build wrote for a phone answer, before applying it: the
     * command's digest, the nonce it was signed over and the gate's #474 revision as its basis.
     * Returns the submission that build's phone would retry with, signed over that nonce.
     */
    async function legacyAnswer(
      f: Fixture,
      phone: Phone,
      parked: Awaited<ReturnType<Fixture["parked"]>>,
      optionId = "approve",
    ) {
      const target = answerTarget(parked);
      const payload = { optionId };
      const presentationRevision = `mp1_${"L".repeat(43)}`;
      const nonce = randomUUID().replaceAll("-", "");
      const id = commandId();
      await f.registry.transaction((draft) => {
        const device = draft.devices.find((d) => d.enrollmentId === phone.enrollmentId)!;
        device.commands = [
          ...(device.commands ?? []),
          {
            commandId: id,
            kind: "answer",
            digest: commandDigest("answer", target, payload, presentationRevision),
            nonce,
            presentationRevision,
            basis: parked.input.presentationRevision!,
            target,
            at: new Date().toISOString(),
          },
        ];
      });
      const presentation = { kind: "answer", target, payload, presentationRevision, nonce };
      return signed(f, phone, presentation as unknown as MobileCommandPresentation, { commandId: id });
    }
    const commandRecord = (f: Fixture, phone: Phone, id: string) =>
      f.registry
        .read()
        .devices.find((d) => d.enrollmentId === phone.enrollmentId)
        ?.commands?.find((c) => c.commandId === id);

    it("refuses an unfinished one with no effect, and keeps it readable", async () => {
      const f = await fixture();
      const parked = await f.parked();
      const phone = await enroll(f, { mode: "commands" });
      const params = await legacyAnswer(f, phone, parked);
      const applied = vi.spyOn(OperatorCommandModel.prototype, "answer");
      const answered = vi.spyOn(ControlModel.prototype, "answerInput");
      // Retried after the upgrade, twice: refused, and nothing is claimed, answered or resumed.
      for (let i = 0; i < 2; i++) refused(await f.call("mobile.commandSubmit", params, phone.token), "not-available");
      expect(applied).not.toHaveBeenCalled();
      expect(answered).not.toHaveBeenCalled();
      expect(await f.answers(parked.runId)).toHaveLength(0);
      expect(await f.parkedOf(parked.runId)).toBe(true);
      expect(
        await f.operatorCommands.status("answer", idempotencyKey(phone.enrollmentId, params.commandId), {
          principalId: "owner",
          workspaceId: f.workspaceId,
          authorize: async () => {},
        }),
      ).toEqual({ state: "absent" });
      // The record stays, and the lookup reads it without applying anything.
      expect(commandRecord(f, phone, params.commandId)).toBeDefined();
      expect(
        MobileCommandReceiptSchema.parse(
          value(await f.call("mobile.commandGet", { commandId: params.commandId }, phone.token)),
        ),
      ).toMatchObject({ state: "in-progress", commandId: params.commandId, kind: "answer" });
      expect(applied).not.toHaveBeenCalled();
      expect(await f.answers(parked.runId)).toHaveLength(0);
      // The desktop still answers the gate.
      answered.mockRestore();
      value(await f.call("operator.answer", { target: f.target, decision: parked.decision }));
      expect(await f.answers(parked.runId)).toHaveLength(1);
    });

    it("keeps one recorded for a gate that is now a phone gate read-only too", async () => {
      const f = await fixture();
      const parked = await f.parked("release");
      const phone = await enroll(f, { mode: "commands" });
      const params = await legacyAnswer(f, phone, parked, "ship");
      const applied = vi.spyOn(OperatorCommandModel.prototype, "answer");
      refused(await f.call("mobile.commandSubmit", params, phone.token), "not-available");
      expect(applied).not.toHaveBeenCalled();
      expect(await f.answers(parked.runId)).toHaveLength(0);
      expect(commandRecord(f, phone, params.commandId)).toBeDefined();
      // A phone gate answer the person confirms now is applied as usual.
      const presentation = await prepare(f, phone, "answer", answerTarget(parked), { optionId: "ship" });
      expect(value(await f.call("mobile.commandSubmit", signed(f, phone, presentation), phone.token))).toMatchObject({
        outcome: "recorded",
      });
      expect(await f.answers(parked.runId)).toHaveLength(1);
    });

    it("reads a completed one's receipt, unchanged and read-only", async () => {
      const f = await fixture();
      const parked = await f.parked();
      const phone = await enroll(f, { mode: "commands" });
      const params = await legacyAnswer(f, phone, parked);
      const target = answerTarget(parked);
      // The earlier build applied it through #474's keyed answer, under the phone's key.
      const settled = await f.operatorCommands.answer(
        { ...target, optionId: "approve", presentationRevision: parked.input.presentationRevision! },
        { idempotencyKey: idempotencyKey(phone.enrollmentId, params.commandId) },
        { principalId: "owner", workspaceId: f.workspaceId, authorize: async () => {} },
        {
          answer: async (command, guard) => {
            await f.control.answerInput(
              { runId: command.runId, requestId: command.requestId, optionId: command.optionId, resume: false },
              { principalId: "owner", credentialId: phone.credentialId },
              undefined,
              {
                runId: command.runId,
                requestId: command.requestId,
                stepRunId: command.stepRunId,
                kind: "decision",
                guard,
              },
            );
          },
          cancel: () => Promise.reject(new Error("not a cancel")),
        },
      );
      expect(settled).toMatchObject({ state: "resolved", result: { outcome: "recorded" } });
      expect(await f.answers(parked.runId)).toHaveLength(1);
      const applied = vi.spyOn(OperatorCommandModel.prototype, "answer");
      const answered = vi.spyOn(ControlModel.prototype, "answerInput");
      const receipt = {
        state: "resolved",
        commandId: params.commandId,
        kind: "answer",
        replayed: true,
        outcome: "recorded",
        runId: parked.runId,
        attribution: { principalId: "owner", enrollmentId: phone.enrollmentId, via: "mobile" },
      };
      for (let i = 0; i < 2; i++) {
        const replay = MobileCommandReceiptSchema.parse(
          value(await f.call("mobile.commandSubmit", params, phone.token)),
        );
        expect(replay).toMatchObject(receipt);
        expect(Object.keys(replay).sort()).toEqual([...Object.keys(receipt), "asOf"].sort());
      }
      expect(
        MobileCommandReceiptSchema.parse(
          value(await f.call("mobile.commandGet", { commandId: params.commandId }, phone.token)),
        ),
      ).toMatchObject(receipt);
      expect(applied).not.toHaveBeenCalled();
      expect(answered).not.toHaveBeenCalled();
      expect(await f.answers(parked.runId)).toHaveLength(1);
      expect(commandRecord(f, phone, params.commandId)).toBeDefined();
    });
  });

  it("holds submissions to their own allowance", async () => {
    const f = await fixture();
    const phone = await enroll(f, { mode: "commands" });
    const junk = {
      commandId: commandId(),
      kind: "nope",
      target: {},
      payload: {},
      presentationRevision: "x",
      signature: "AAAA",
    };
    const replies = [];
    for (let i = 0; i < 12; i++) replies.push(await f.call("mobile.commandSubmit", junk, phone.token));
    expect(replies.filter((r) => !r.ok && r.error.code === "MOBILE_RATE_LIMITED").length).toBeGreaterThan(0);
  });
});
