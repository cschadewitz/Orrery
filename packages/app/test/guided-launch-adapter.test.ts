/** Real client/schema/journal composition over synthetic HTTP and a temporary prepared Git checkout. */
import { createCipheriv, createDecipheriv, randomBytes, randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { OperatorMutationContracts, type ConfigGetResult, type RequestsSubmitParams } from "@orrery/protocol";
import { CONFIG_GET } from "../renderer/test/fixtures-config.js";
import type { LaunchReview } from "../src/configuration-launch-contract.js";
import type { DaemonTargetSnapshot } from "../src/daemon-connection.js";
import { DaemonClient } from "../src/client/daemon-client.js";
import { AdmissionIntents, type IntentEncryption } from "../src/main/admission-intents.js";
import { GuidedLaunchAdapter } from "../src/main/guided-launch-adapter.js";
import { FIRST_RUN_SAMPLE, FIRST_RUN_SAMPLE_FILES, FIRST_RUN_SAMPLE_TASK } from "../src/first-run-sample.js";
import { observePreparedCheckout } from "../src/main/guided-checkout.js";
import { launchSelectionProvenance } from "../src/launch-provenance.js";
import type { VerifiedEndpoint } from "../src/main/intent-target.js";

const dirs: string[] = [];
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function fixture(options: { workflowId?: string; workflowRevision?: string; choices?: boolean; runs?: boolean } = {}) {
  const workflowId = options.workflowId ?? "safe-fixture";
  const workflowRevision = options.workflowRevision ?? "digest-1";
  const vars =
    workflowId === FIRST_RUN_SAMPLE.id
      ? { task: FIRST_RUN_SAMPLE_TASK }
      : { task: "private task needle", count: 0, enabled: false, nullable: null };
  const dir = mkdtempSync(join(tmpdir(), "orrery-launch-adapter-"));
  dirs.push(dir);
  const git = (...args: string[]) =>
    execFileSync("git", ["-C", dir, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  git("init", "-b", "prepared");
  writeFileSync(join(dir, "source.txt"), "small source\n");
  git("add", "source.txt");
  git(
    "-c",
    "user.name=Fixture",
    "-c",
    "user.email=fixture@example.invalid",
    "commit",
    "--no-gpg-sign",
    "-m",
    "fixture",
  );
  if (workflowId === FIRST_RUN_SAMPLE.id) {
    mkdirSync(join(dir, "first-run"));
    for (const [name, text] of Object.entries(FIRST_RUN_SAMPLE_FILES)) writeFileSync(join(dir, name), text);
  }
  let target: DaemonTargetSnapshot = {
    epoch: 1,
    source: "bundled",
    url: "http://localhost:7331",
    environmentOverride: false,
    identity: {
      workspaceId: "11111111-1111-4111-8111-111111111111",
      instanceId: "22222222-2222-4222-8222-222222222222",
    },
  };
  const workspace = { path: dir, readOnly: false, source: "default" as const };
  let endpoint: VerifiedEndpoint | undefined;
  let registered = true;
  let configForbidden = false;
  let generation = "generation-1",
    token = "alice",
    lose = false,
    failure: false | "RUN_STATE" | "HOOK_REFUSED" = false,
    explained = true,
    unavailable = false,
    rotateOnConfigRead = false;
  let choiceGeneration = "generation-1";
  let admittedMode: "direct" | "request" = "direct";
  /** The status the daemon's `runs` page reports for run-1 (#1019); `undefined` leaves it out. */
  let runStatus: string | undefined = "running";
  let runPageFails = false;
  /** What the daemon answers when a palette start's key is fenced (#2595). */
  let fenceAnswer: "accepted" | "fenced" | "expired" | "in-progress" = "accepted";
  const calls: { method: string; params: Record<string, unknown>; token: string }[] = [];
  const operationId = "retry_33333333-3333-4333-8333-333333333333";
  /** Retry keys in the order the daemon first admitted them; admission n has run-n. */
  const admissions: string[] = [];
  const operationIds = () => admissions.map((_, i) => `${operationId.slice(0, -2)}${String(33 + i).padStart(2, "0")}`);
  const config: ConfigGetResult = {
    ...structuredClone(CONFIG_GET),
    config: {
      ...CONFIG_GET.config,
      path: join(dir, "orrery.config.yaml"),
      parsed: { workspace: { provider: "local", root: ".", hostId: "local" } },
    },
    generation: {
      savedRevision: CONFIG_GET.config.revision,
      activeRevision: CONFIG_GET.config.revision,
      activeGeneration: generation,
      state: "active",
      restartRequired: [],
    },
  };
  const fetcher: typeof fetch = async (_input, init) => {
    if (typeof init?.body !== "string") throw new Error("Expected a JSON request body");
    const request = JSON.parse(init.body) as { id: number; method: string; params: Record<string, unknown> };
    const credential = new Headers(init?.headers).get("authorization")?.replace("Bearer ", "") ?? "";
    calls.push({ ...request, token: credential });
    const identity = target.identity!;
    let result: unknown;
    if (request.method === "operator.discover")
      result = {
        target: identity,
        protocol: { major: 1, minor: 0 },
        orreryVersion: "fixture",
        principalId: credential,
        authentication: "credential",
        scope: { runs: "owned", workflows: "*", permissions: [] },
        operations: [
          "operator.admitRun",
          "operator.submitRequest",
          "operator.admission",
          "operator.reconcileAdmission",
        ],
        collections: [...(options.choices === false ? [] : ["choices"]), ...(options.runs ? ["runs"] : [])],
        asOf: "2026-10-08T00:00:00Z",
      };
    else if (request.method === "operator.config") {
      if (unavailable) throw new Error("private config transport needle");
      if (configForbidden)
        return Response.json({
          kind: "response",
          id: request.id,
          ok: false,
          error: { code: "AUTH_FORBIDDEN", message: "private refusal needle" },
        });
      result = {
        target: identity,
        activeGeneration: generation,
        activeRevision: CONFIG_GET.config.revision,
        savedRevision: CONFIG_GET.config.revision,
        state: "active",
        asOf: "2026-10-08T00:00:00Z",
      };
    } else if (request.method === "config.get") {
      if (rotateOnConfigRead) token = "bob";
      result = { ...config, generation: { ...config.generation, activeGeneration: generation } };
    } else if (request.method === "workflows.list")
      result = {
        workflows: registered
          ? [{ id: workflowId, name: "Safe fixture", version: "1", nodeCount: 2, edgeCount: 1, start: "start" }]
          : [],
        asOf: "2026-10-08T00:00:00Z",
      };
    else if (request.method === "workflows.get")
      result = {
        workflow: {
          id: workflowId,
          name: "Safe fixture",
          version: "1",
          start: "start",
          nodes: [],
          edges: [],
          inputSchema: {
            fields: {
              task: { type: "string", required: true },
              count: { type: "integer" },
              enabled: { type: "boolean" },
              nullable: { type: "string", nullable: true },
            },
          },
        },
        asOf: "2026-10-08T00:00:00Z",
      };
    else if (request.method === "admissions.fence") {
      if (fenceAnswer === "expired")
        return Response.json({
          kind: "response",
          id: request.id,
          ok: false,
          error: { code: "RETRY_EXPIRED", message: "expired", details: { runId: "run-1" } },
        });
      result =
        fenceAnswer === "in-progress"
          ? { state: "in-progress", operationId, recovery: "inspect-or-retry" }
          : {
              state: "resolved",
              operationId,
              replayed: true,
              result:
                fenceAnswer === "fenced"
                  ? { state: "fenced", admissionId: "fence" }
                  : { state: "accepted", admissionId: "palette", runId: "run-1" },
            };
    } else if (request.method === "operator.page" && request.params.collection === "runs") {
      if (runPageFails) throw new Error("private run page needle");
      result = {
        target: identity,
        revision: "runs-revision",
        restartRequired: false,
        truncated: false,
        items:
          typeof request.params.runId === "string" &&
          /^run-\d+$/.test(request.params.runId) &&
          Number(request.params.runId.slice(4)) <= Math.max(1, admissions.length)
            ? [
                {
                  id: request.params.runId,
                  kind: "run",
                  runId: request.params.runId,
                  workflowId,
                  workflowVersion: "1",
                  ...(runStatus === undefined ? {} : { status: runStatus }),
                },
              ]
            : [],
        asOf: "2026-10-08T00:00:00Z",
      };
    } else if (request.method === "operator.page")
      result = {
        target: identity,
        revision: choiceGeneration,
        restartRequired: false,
        truncated: false,
        items: [
          { id: "agent-1", kind: "agent", agentId: "agent-1", configGeneration: choiceGeneration },
          { id: "build", kind: "role", agentId: "agent-1", configGeneration: choiceGeneration },
          {
            id: "model-row",
            kind: "model",
            agentId: "agent-1",
            modelId: "model-1",
            configGeneration: choiceGeneration,
          },
          { id: "pack-1", kind: "template-pack", templatePack: "pack-1", configGeneration: choiceGeneration },
          { id: "item-1", kind: "item-workflow", workflowId: "item-1", configGeneration: choiceGeneration },
        ],
        asOf: "2026-10-08T00:00:00Z",
      };
    else if (request.method === "operator.preflight")
      result = {
        target: identity,
        workflowId,
        workflowVersion: "1",
        expectedWorkflowRevision: workflowRevision,
        expectedConfigGeneration: generation,
        validation: { ok: true, errors: [], warnings: [] },
        inputSchema: {
          fields: {
            task: { type: "string", required: true },
            count: { type: "integer" },
            enabled: { type: "boolean" },
            nullable: { type: "string", nullable: true },
          },
        },
        selections: [
          {
            nodeId: "build",
            role: "build",
            agent: { value: "agent-1", source: "configuration" },
            model: { value: "model-1", source: "override" },
            template: { value: "instruction-1", revision: "instruction-revision-1", source: "workflow" },
          },
        ],
        ...(request.params.purpose === "request"
          ? {
              itemWorkflow: { value: "item-1", source: "override" },
              templatePack: { value: "pack-1", source: "override" },
            }
          : {}),
        asOf: "2026-10-08T00:00:00Z",
      };
    else if (request.method === "admissions.get") {
      if (!explained) throw new Error("lost");
      const message = "run.admit gate daemon/hg failed (untrusted), which counts as a refusal";
      result = {
        state: "resolved",
        operationId: request.params.operationId,
        replayed: true,
        result: {
          state: "recoverable-failure",
          admissionId: "admission-1",
          failure: { code: failure, message, recovery: "reconcile" },
        },
      };
    } else {
      const method = request.method as keyof typeof OperatorMutationContracts;
      const contract = OperatorMutationContracts[method];
      contract.params.parse(request.params);
      if (lose) {
        lose = false;
        throw new Error("lost response with private transport needle");
      }
      const command = request.params.command as { title?: string } | undefined;
      if (command) admittedMode = command.title ? "request" : "direct";
      const mode = admittedMode;
      // One admission per retry key, as the daemon keeps them: the first key is admission 1 with run-1, and a
      // replay of a key, or a lookup of its operation, answers with the same admission.
      const key = (request.params.retry as { idempotencyKey?: string } | undefined)?.idempotencyKey;
      if (key !== undefined && !admissions.includes(key)) admissions.push(key);
      const n =
        key !== undefined
          ? admissions.indexOf(key) + 1
          : Math.max(1, operationIds().indexOf(request.params.operationId as string) + 1);
      result = {
        state: "resolved",
        operationId: operationIds()[n - 1] ?? operationId,
        replayed: request.method.includes("Admission"),
        result: failure
          ? {
              state: "recoverable-failure",
              admissionId: `admission-${n}`,
              ...(mode === "request" ? { requestId: `request-${n}` } : {}),
              failure: { code: failure, recovery: "reconcile" },
            }
          : {
              state: "accepted",
              admissionId: `admission-${n}`,
              ...(mode === "request" ? { requestId: `request-${n}` } : {}),
              runId: `run-${n}`,
            },
      };
    }
    return new Response(JSON.stringify({ kind: "response", id: request.id, ok: true, result }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };
  const client = new DaemonClient(target.url, fetcher, {
    auth: { read: () => token, refresh: () => false },
    requireAuthentication: true,
  });
  const key = randomBytes(32);
  const encryption: IntentEncryption = {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: () => "gnome_libsecret",
    encryptString(value) {
      const nonce = randomBytes(12),
        cipher = createCipheriv("aes-256-gcm", key, nonce);
      const bytes = Buffer.concat([cipher.update(value, "utf8"), cipher.final()]);
      return Buffer.concat([nonce, cipher.getAuthTag(), bytes]);
    },
    decryptString(bytes) {
      const cipher = createDecipheriv("aes-256-gcm", key, bytes.subarray(0, 12));
      cipher.setAuthTag(bytes.subarray(12, 28));
      return Buffer.concat([cipher.update(bytes.subarray(28)), cipher.final()]).toString("utf8");
    },
  };
  // App data lives outside the checkout, as it does in the app: a journal write never changes checkout evidence.
  const appData = mkdtempSync(join(tmpdir(), "orrery-launch-adapter-app-"));
  dirs.push(appData);
  const journalPath = join(appData, "intent.enc");
  const journal = new AdmissionIntents(journalPath, encryption);
  const make = () =>
    new GuidedLaunchAdapter(new AdmissionIntents(journalPath, encryption), () => {
      const epoch = target.epoch;
      return {
        client,
        target,
        endpoint,
        workspace,
        assertCurrent: () => {
          if (target.epoch !== epoch) throw new Error("stale target");
        },
      };
    });
  const adapter = make();
  const review = async (
    mode: "direct" | "request" = "direct",
    overrides?: RequestsSubmitParams["overrides"],
  ): Promise<LaunchReview> => {
    const observed = await adapter.preflight({
      target: target.identity!,
      purpose: mode === "direct" ? "workflow" : "request",
      workflowId,
      vars,
      ...(mode === "request" ? { request: { title: "Task", body: "private body needle" } } : {}),
      ...(overrides === undefined ? {} : { overrides }),
    });
    const params = {
      workflowId,
      workflowVersion: "1",
      expectedWorkflowRevision: workflowRevision,
      expectedConfigGeneration: generation,
      vars,
      ...(overrides === undefined ? {} : { overrides }),
    };
    return {
      target: { ...target.identity!, epoch: target.epoch },
      draftSequence: 1,
      reviewId: randomUUID(),
      reviewedAt: Date.now(),
      workflowId: params.workflowId,
      workflowVersion: params.workflowVersion,
      expectedWorkflowRevision: params.expectedWorkflowRevision,
      expectedConfigGeneration: generation,
      checkout: observed.checkout,
      selectionProvenance: launchSelectionProvenance(observed.preflight),
      command:
        mode === "direct"
          ? { mode, params }
          : { mode, params: { ...params, title: "Task", body: "private body needle" } },
    };
  };
  return {
    adapter,
    journal,
    journalPath,
    make,
    review,
    calls,
    config,
    workspace,
    git,
    dir,
    target: () => target,
    rotate: () => {
      rotateOnConfigRead = true;
    },
    token: (next: string) => {
      token = next;
    },
    generation: () => {
      generation = "generation-2";
    },
    choiceGeneration: (next: string) => {
      choiceGeneration = next;
    },
    lose: () => {
      lose = true;
    },
    fenceAnswer: (next: typeof fenceAnswer) => {
      fenceAnswer = next;
    },
    runStatus: (next: string | undefined) => {
      runStatus = next;
    },
    /** Admitted runs, one per distinct retry key the daemon was sent. */
    runs: () => admissions.map((_, i) => `run-${i + 1}`),
    runPageFails: () => {
      runPageFails = true;
    },
    /** A `run.admit` gate refuses the launch; the daemon says which, unless `quiet`. */
    refuse: (quiet = false) => {
      failure = "HOOK_REFUSED";
      explained = !quiet;
    },
    admit: () => {
      failure = false;
    },
    fail: () => {
      failure = "RUN_STATE";
    },
    unavailable: () => {
      unavailable = true;
    },
    unregister: () => {
      registered = false;
    },
    forbidConfig: () => {
      configForbidden = true;
    },
    /** Connected through an SSH profile whose tunnel listens on `port` this time. */
    overSsh: (port: number) => {
      target = {
        ...target,
        epoch: target.epoch + 1,
        source: "saved",
        url: `http://127.0.0.1:${port}`,
        profile: { id: "prof-1", name: "lab", destination: "orrery@build-host" },
      };
      endpoint = { id: "prof-1", server: "orrery@build-host:22", remotePort: 6722, pins: "pinned key needle" };
    },
    reconnect: () => {
      target = {
        ...target,
        epoch: target.epoch + 1,
        identity: { ...target.identity!, instanceId: "44444444-4444-4444-8444-444444444444" },
      };
    },
  };
}
describe("production guided launch composition", () => {
  it("binds typed declarations and authorized override choices to the same preflight generation", async () => {
    const f = fixture();
    const snapshot = await f.adapter.snapshot();
    expect(snapshot.workflows[0]?.inputSchema?.fields.task).toEqual({ type: "string", required: true });
    expect(snapshot.workflows[0]?.selectionProvenance?.selections?.[0]?.template).toMatchObject({
      value: "instruction-1",
      revision: "instruction-revision-1",
    });
    expect(snapshot.choices?.map((row) => row.kind)).toEqual([
      "agent",
      "role",
      "model",
      "template-pack",
      "item-workflow",
    ]);
    expect(f.calls.some((call) => call.method === "workflows.get")).toBe(false);
    f.choiceGeneration("older-generation");
    const staleChoices = await f.adapter.snapshot();
    expect(staleChoices.choices).toBeUndefined();
    expect(staleChoices.workflows).toHaveLength(1);
    expect(staleChoices.checkout.state).toBe("verified");
  });
  it("independently revalidates Request descriptors, overrides and exact provenance before protected retention", async () => {
    const f = fixture();
    const overrides = {
      roles: { build: "agent-1" },
      model: { "agent-1": "model-1" },
      itemWorkflow: "item-1",
      templatePack: "pack-1",
    };
    const review = await f.review("request", overrides);
    const submitted = await f.adapter.controller.submit(review);
    const checks = f.calls.filter((call) => call.method === "operator.preflight");
    expect(checks.at(-1)?.params).toMatchObject({
      purpose: "request",
      expectedConfigGeneration: "generation-1",
      expectedWorkflowRevision: "digest-1",
      request: { title: "Task", body: "private body needle" },
      overrides,
    });
    expect((await f.adapter.load(submitted.intent.intentId)).review.selectionProvenance).toEqual(
      review.selectionProvenance,
    );
    expect(f.calls.find((call) => call.method === "operator.submitRequest")?.params.command).toEqual(
      review.command.params,
    );
    const changed = fixture();
    const other = await changed.review("request", overrides);
    await expect(
      changed.adapter.controller.submit({ ...other, selectionProvenance: { selections: [] } }),
    ).rejects.toThrow("cannot verify");
    expect(await changed.adapter.controller.retained()).toEqual([]);
    expect(changed.calls.some((call) => call.method === "operator.submitRequest")).toBe(false);
  });
  it("refuses caller-supplied Request overrides without authorized choices before retention or mutation", async () => {
    const f = fixture({ choices: false });
    const review = await f.review("request", { model: "model-1" });
    await expect(f.adapter.controller.submit(review)).rejects.toThrow("cannot verify");
    expect(await f.adapter.controller.retained()).toEqual([]);
    expect(f.calls.some((call) => call.method === "operator.submitRequest")).toBe(false);
  });
  it.each(["direct", "request"] as const)(
    "retains exact %s command before guarded send and pins the discovered credential",
    async (mode) => {
      const f = fixture();
      const review = await f.review(mode);
      f.rotate();
      const submitted = await f.adapter.controller.submit(review);
      const sent = f.calls.find(
        (call) => call.method === (mode === "direct" ? "operator.admitRun" : "operator.submitRequest"),
      )!;
      expect(sent.token).toBe("alice");
      expect(sent.params.command).toEqual(review.command.params);
      expect(sent.params.target).toEqual(
        review.target && { workspaceId: review.target.workspaceId, instanceId: review.target.instanceId },
      );
      expect(sent.params.retry).toEqual({ idempotencyKey: expect.any(String) });
      expect(submitted.response).toMatchObject({
        kind: "retry",
        receipt: { state: "resolved", operationId: expect.any(String), result: { runId: "run-1" } },
      });
      expect(readFileSync(f.journalPath).toString()).not.toContain("private task needle");
    },
  );
  it("resolves only the exact protected review and recovers its original key after reconnect/generation movement", async () => {
    const f = fixture();
    const review = await f.review();
    f.lose();
    await expect(f.adapter.controller.submit(review)).rejects.toThrow("lost response");
    const oldSend = f.calls.find((call) => call.method === "operator.admitRun")!;
    f.reconnect();
    f.generation();
    const restarted = f.make();
    const intent = await restarted.resolve(review);
    expect(intent).toBeDefined();
    await expect(restarted.controller.recover(intent!.intentId, "inspect")).rejects.toThrow();
    expect(f.calls.filter((call) => call.method === "operator.admitRun")).toHaveLength(1);
    expect(await restarted.resolve({ ...review, draftSequence: 9 })).toBeUndefined();
    await restarted.controller.recover(intent!.intentId, "reconcile");
    const sends = f.calls.filter((call) => call.method === "operator.admitRun");
    expect(sends[1]!.params.command).toEqual(oldSend.params.command);
    expect(sends[1]!.params.retry).toEqual(oldSend.params.retry);
    expect(sends[1]!.params.target).not.toEqual(oldSend.params.target);
    f.token("another-principal");
    expect(await restarted.resolve(review)).toBeUndefined();
    await expect(restarted.load(intent!.intentId)).rejects.toThrow();
  });
  it("recovers an acknowledgement-lost Request with its protected original descriptor, overrides and key", async () => {
    const f = fixture();
    const review = await f.review("request", { model: { "agent-1": "model-1" }, templatePack: "pack-1" });
    f.lose();
    await expect(f.adapter.controller.submit(review)).rejects.toThrow("lost response");
    const original = f.calls.find((call) => call.method === "operator.submitRequest")!;
    f.reconnect();
    f.generation();
    const restarted = f.make();
    const retained = await restarted.resolve(review);
    expect((await restarted.load(retained!.intentId)).review).toEqual(review);
    const recovered = await restarted.controller.recover(retained!.intentId, "reconcile");
    expect(recovered).toMatchObject({ receipt: { result: { requestId: "request-1", runId: "run-1" } } });
    const sends = f.calls.filter((call) => call.method === "operator.submitRequest");
    expect(sends).toHaveLength(2);
    expect(sends[1]?.params.command).toEqual(original.params.command);
    expect(sends[1]?.params.retry).toEqual(original.params.retry);
    expect(readFileSync(f.journalPath).toString()).not.toContain("private body needle");
  });
  describe("a launch of a workflow the palette started (#2595)", () => {
    const launchAfterStart = async (answer: "accepted" | "fenced" | "expired" | "in-progress", status: string) => {
      const f = fixture({ runs: true });
      const review = await f.review();
      f.fenceAnswer(answer);
      f.runStatus(status);
      const scope = {
        target: `bundled:${f.dir}`,
        principalId: "alice",
        workspaceId: review.target.workspaceId,
      };
      const start = await f.journal.retain(scope, review.workflowId);
      const outcome = await f.adapter.controller.submit(review).then(
        () => "sent",
        (error: Error) => error.message,
      );
      expect(f.calls.find((call) => call.method === "admissions.fence")?.params).toEqual({
        idempotencyKey: start.idempotencyKey,
        workflowId: review.workflowId,
        expectedScope: { principalId: "alice", workspaceId: review.target.workspaceId },
      });
      expect(await f.journal.list(scope)).toHaveLength(outcome === "sent" ? 0 : 1);
      return outcome;
    };
    it.each([
      ["accepted", "failed"],
      ["expired", "succeeded"],
      ["fenced", "running"],
    ] as const)("sends it when the start's key answers %s and its run is %s", async (answer, status) => {
      expect(await launchAfterStart(answer, status)).toBe("sent");
    });
    it.each([
      ["accepted", "running"],
      ["in-progress", "succeeded"],
    ] as const)("refuses it when the start's key answers %s and its run is %s", async (answer, status) => {
      expect(await launchAfterStart(answer, status)).toContain("is still held because");
    });
  });

  describe("a relaunch after the retained launch's run ended (#1019)", () => {
    /** A new review of the same command, as Launch work makes for a second launch: only its review fields differ. */
    const relaunch = async (f: ReturnType<typeof fixture>, review: LaunchReview): Promise<LaunchReview> => {
      const again = await f.review(review.command.mode);
      expect(again.command).toEqual(review.command);
      return { ...again, draftSequence: review.draftSequence + 1 };
    };
    const scopeOf = (f: ReturnType<typeof fixture>, review: LaunchReview) => ({
      target: `bundled:${f.dir}`,
      principalId: "alice",
      workspaceId: review.target.workspaceId,
    });

    it.each(["succeeded", "completed", "failed", "cancelled"])(
      "releases the retained launch once the daemon reports its run %s, and sends the relaunch as new work",
      async (status) => {
        const f = fixture({ runs: true });
        const review = await f.review();
        const first = await f.adapter.controller.submit(review);
        f.runStatus(status);
        const again = await relaunch(f, review);
        const second = await f.adapter.controller.submit(again);
        expect(second.intent.intentId).not.toBe(first.intent.intentId);
        const sends = f.calls.filter((call) => call.method === "operator.admitRun");
        expect(sends).toHaveLength(2);
        expect(sends[1]!.params.retry).not.toEqual(sends[0]!.params.retry);
        // The daemon was asked about the original launch by its own operation and run, and nothing was reconciled.
        expect(f.calls.find((call) => call.method === "operator.admission")?.params.operationId).toBe(
          first.intent.operationId,
        );
        expect(f.calls.find((call) => call.params.collection === "runs")?.params.runId).toBe("run-1");
        expect(f.calls.some((call) => call.method === "operator.reconcileAdmission")).toBe(false);
        expect((await f.journal.guidedList(scopeOf(f, review))).map((r) => r.intentId)).toEqual([
          second.intent.intentId,
        ]);
      },
    );

    it.skipIf(typeof process.getuid !== "function")(
      "launches the sample again after it succeeded: one new run, and a retry of either review sends nothing new",
      async () => {
        // The #1019 repro: the harmless sample through Launch work, succeeded, then Launch work again.
        const f = fixture({ workflowId: FIRST_RUN_SAMPLE.id, workflowRevision: FIRST_RUN_SAMPLE.revision, runs: true });
        const original = await f.review();
        const first = await f.adapter.controller.submit(original);
        f.runStatus("succeeded");
        // A retry of the original review is the same command: it reuses its intent and key, and nothing is released.
        const retried = await f.adapter.controller.submit(original);
        expect(retried.intent.intentId).toBe(first.intent.intentId);
        expect(f.runs()).toEqual(["run-1"]);
        expect(f.calls.some((call) => call.method === "operator.admission")).toBe(false);
        // A fresh review of the same sample is new work: the finished launch is released and one new run admitted.
        const fresh = await relaunch(f, original);
        const second = await f.adapter.controller.submit(fresh);
        expect(second.intent.intentId).not.toBe(first.intent.intentId);
        expect(second.response).toMatchObject({ receipt: { result: { state: "accepted", runId: "run-2" } } });
        expect(f.runs()).toEqual(["run-1", "run-2"]);
        // Retrying the fresh review, even after its run ended too, replays its own key: still no third run.
        await f.adapter.controller.submit(fresh);
        expect(f.runs()).toEqual(["run-1", "run-2"]);
        // The first review, retried after the second run ended (a stale screen, or after a restart), is refused:
        // its launch was made and settled, so it never becomes new work again.
        await expect(f.adapter.controller.submit(original)).rejects.toThrow("already launched");
        await expect(f.make().controller.submit(original)).rejects.toThrow("already launched");
        expect(f.runs()).toEqual(["run-1", "run-2"]);
        const sends = f.calls.filter((call) => call.method === "operator.admitRun");
        expect(new Set(sends.map((call) => JSON.stringify(call.params.retry))).size).toBe(2);
        expect((await f.journal.guidedList(scopeOf(f, original))).map((r) => r.intentId)).toEqual([
          second.intent.intentId,
        ]);
        // A third fresh review is new work again.
        const third = await f.adapter.controller.submit(await relaunch(f, fresh));
        expect(third.response).toMatchObject({ receipt: { result: { runId: "run-3" } } });
        expect(f.runs()).toEqual(["run-1", "run-2", "run-3"]);
      },
    );

    it.each(["running", "waiting", "stale", "blocked", "missing"])(
      "keeps the retained launch and refuses the relaunch while its run is %s",
      async (status) => {
        const f = fixture({ runs: true });
        const review = await f.review();
        const first = await f.adapter.controller.submit(review);
        f.runStatus(status === "missing" ? undefined : status);
        await expect(f.adapter.controller.submit(await relaunch(f, review))).rejects.toThrow("is still held because");
        expect(f.calls.filter((call) => call.method === "operator.admitRun")).toHaveLength(1);
        expect((await f.journal.guidedList(scopeOf(f, review))).map((r) => r.intentId)).toEqual([
          first.intent.intentId,
        ]);
      },
    );

    it.each(["fails", "is not offered"])("keeps the retained launch when the daemon's run read %s", async (how) => {
      const f = fixture({ runs: how === "fails" });
      f.runStatus("succeeded");
      if (how === "fails") f.runPageFails();
      const review = await f.review();
      await f.adapter.controller.submit(review);
      await expect(f.adapter.controller.submit(await relaunch(f, review))).rejects.toThrow("is still held because");
      expect(f.calls.filter((call) => call.method === "operator.admitRun")).toHaveLength(1);
    });

    it("keeps a launch whose admission did not end in an accepted run", async () => {
      const f = fixture({ runs: true });
      f.runStatus("succeeded");
      f.fail();
      const review = await f.review();
      await f.adapter.controller.submit(review);
      await expect(f.adapter.controller.submit(await relaunch(f, review))).rejects.toThrow("is still held because");
      expect(f.calls.some((call) => call.params.collection === "runs")).toBe(false);
    });

    it("keeps a retained Request: its work is not one run", async () => {
      const f = fixture({ runs: true });
      f.runStatus("succeeded");
      const review = await f.review("request");
      await f.adapter.controller.submit(review);
      await expect(f.adapter.controller.submit(await relaunch(f, review))).rejects.toThrow("is still held because");
      expect(f.calls.some((call) => call.method === "operator.admission")).toBe(false);
    });
  });
  it("refuses a preview made for another verified principal before retaining or sending", async () => {
    const f = fixture();
    const review = await f.review();
    f.token("changed-principal");
    await expect(f.adapter.controller.submit(review)).rejects.toThrow("cannot verify");
    expect(f.calls.some((call) => call.method === "operator.admitRun")).toBe(false);
    expect(
      await f.journal.guidedList({
        target: `bundled:${f.dir}`,
        principalId: "changed-principal",
        workspaceId: review.target.workspaceId,
      }),
    ).toEqual([]);
  });
  it("refuses changed tracked checkout evidence or stale generation before any mutation", async () => {
    const f = fixture();
    const review = await f.review();
    writeFileSync(join(f.dir, "source.txt"), "changed\n");
    await expect(f.adapter.controller.submit(review)).rejects.toThrow("cannot verify");
    expect(f.calls.some((call) => call.method === "operator.admitRun")).toBe(false);
    const current = await f.review();
    f.generation();
    await expect(f.adapter.controller.submit(current)).rejects.toThrow();
  });
  it("preserves recoverable failure and restores exact protected commands even when launch configuration reads are unavailable", async () => {
    const f = fixture();
    const review = await f.review();
    f.fail();
    const submitted = await f.adapter.controller.submit(review);
    expect(submitted.response).toMatchObject({
      receipt: { result: { state: "recoverable-failure", failure: { message: expect.any(String) } } },
    });
    f.unavailable();
    const snapshot = await f.adapter.snapshot();
    expect(snapshot.workflows).toEqual([]);
    expect(snapshot.checkout.state).toBe("unavailable");
    expect((await f.adapter.load(submitted.intent.intentId)).review).toEqual(review);
  });
  it("says which hook refused a launch for good, keeps nothing to recover, and takes the next one (#2682)", async () => {
    const f = fixture();
    f.refuse();
    const refused = await f.adapter.controller.submit(await f.review());
    const failure = {
      code: "HOOK_REFUSED",
      message: expect.stringContaining("run.admit gate daemon/hg failed (untrusted)"),
    };
    expect(refused.response).toMatchObject({ receipt: { result: { state: "recoverable-failure", failure } } });
    expect(await f.adapter.controller.retained()).toEqual([]);
    f.refuse(true);
    const unexplained = await f.adapter.controller.submit(await f.review());
    expect(unexplained.response).toMatchObject({
      receipt: { result: { failure: { message: expect.stringMatching(/run\.admit hook refused/) } } },
    });
    f.admit();
    const next = await f.adapter.controller.submit(await f.review());
    expect(next.response).toMatchObject({ receipt: { result: { state: "accepted" } } });
  });
  it("observes the configured relative root and ignores ambient Git routing without inventing an untracked-file policy", async () => {
    const f = fixture();
    writeFileSync(join(f.dir, "personal-untracked.txt"), "not traversed\n");
    vi.stubEnv("GIT_DIR", "/missing/ambient-git-dir");
    const evidence = await observePreparedCheckout(
      f.config,
      f.target(),
      { ...f.workspace, path: "/different/app/store" },
      "generation-1",
      { endpointId: `bundled:${f.dir}`, principalId: "alice" },
    );
    expect(evidence).toMatchObject({ state: "verified", cwd: f.dir, branch: "prepared" });
    expect(
      await observePreparedCheckout(f.config, { ...f.target(), source: "saved" }, f.workspace, "generation-1", {
        endpointId: `bundled:${f.dir}`,
        principalId: "alice",
      }),
    ).toMatchObject({ state: "unavailable" });
  });
});

describe("a connection to another daemon (#2425, #2396)", () => {
  it("says that nothing launches there, where it goes, and why no workflow is listed", async () => {
    const f = fixture();
    expect(await f.adapter.snapshot()).not.toHaveProperty("elsewhere");
    f.overSsh(40001);
    f.forbidConfig();
    const snapshot = await f.adapter.snapshot();
    expect(snapshot.elsewhere).toBe("lab (orrery@build-host)");
    expect(snapshot.checkout).toMatchObject({
      state: "unavailable",
      reason: expect.stringContaining("only launches on this computer's own Orrery daemon"),
    });
    expect(snapshot.workflows).toEqual([]);
    expect(snapshot.workflowsReason).toContain("This sign-in may not read");
    expect(JSON.stringify(snapshot)).not.toContain("needle");
  });
  it("tells an empty registry and a failed read from a sign-in that may not read", async () => {
    const empty = fixture();
    empty.unregister();
    expect((await empty.adapter.snapshot()).workflowsReason).toBe("This daemon has no workflows registered.");
    const failed = fixture();
    failed.unavailable();
    expect((await failed.adapter.snapshot()).workflowsReason).toContain("could not be verified");
    expect(await fixture().adapter.snapshot()).not.toHaveProperty("workflowsReason");
  });
  it("keeps one scope across tunnel ports, so workflow rename and delete see the palette's intents", async () => {
    const f = fixture();
    f.overSsh(40001);
    const first = await f.adapter.manageConnection();
    const shown = (await f.adapter.snapshot()).endpointId;
    await f.journal.retain(first.scope, "safe-fixture");
    f.overSsh(40517);
    const second = await f.adapter.manageConnection();
    expect(second.scope).toEqual(first.scope);
    expect(await f.journal.list(second.scope)).toHaveLength(1);
    expect((await f.adapter.snapshot()).endpointId).toBe(shown);
  });
});

describe("reserved harmless first-run sample binding", () => {
  it.skipIf(typeof process.getuid !== "function")(
    "refuses changed instruction bytes after review before retaining or sending",
    async () => {
      const f = fixture({ workflowId: FIRST_RUN_SAMPLE.id, workflowRevision: FIRST_RUN_SAMPLE.revision });
      const review = await f.review();
      writeFileSync(join(f.dir, "first-run/instruction.md"), "different instructions");
      await expect(f.adapter.controller.submit(review)).rejects.toThrow();
      expect(f.calls.some((call) => call.method === "operator.admitRun")).toBe(false);
      expect(await f.adapter.controller.retained()).toEqual([]);
    },
  );
  it("omits a same-ID sample with a different digest and refuses preflight", async () => {
    const f = fixture({ workflowId: FIRST_RUN_SAMPLE.id });
    expect((await f.adapter.snapshot()).workflows).toEqual([]);
    await expect(f.review()).rejects.toThrow("cannot verify");
    expect(f.calls.some((call) => call.method === "operator.admitRun")).toBe(false);
  });
  it.skipIf(typeof process.getuid !== "function")(
    "retains only the exact direct sample task and refuses Request or altered inputs",
    async () => {
      const f = fixture({ workflowId: FIRST_RUN_SAMPLE.id, workflowRevision: FIRST_RUN_SAMPLE.revision });
      const review = await f.review();
      if (review.command.mode !== "direct") throw new Error("Expected a direct sample review");
      const changed: LaunchReview = {
        ...review,
        command: { mode: "direct" as const, params: { ...review.command.params, vars: { task: "other task" } } },
      };
      await expect(f.adapter.controller.submit(changed)).rejects.toThrow("cannot verify");
      await expect(f.review("request")).rejects.toThrow("cannot verify");
      expect(
        f.calls.some((call) => call.method === "operator.admitRun" || call.method === "operator.submitRequest"),
      ).toBe(false);
      const result = await f.adapter.controller.submit(review);
      expect(result.response).toMatchObject({
        kind: "retry",
        receipt: { state: "resolved", result: { state: "accepted" } },
      });
      expect(f.calls.find((call) => call.method === "operator.admitRun")!.params.command).toEqual(
        review.command.params,
      );
    },
  );
  it.runIf(process.platform === "win32")(
    "reports unavailable ownership on Windows without starting the sample",
    async () => {
      const f = fixture({ workflowId: FIRST_RUN_SAMPLE.id, workflowRevision: FIRST_RUN_SAMPLE.revision });
      expect((await f.adapter.snapshot()).workflows).toEqual([]);
      await expect(f.review()).rejects.toThrow("verifiable identity");
      expect(await f.adapter.controller.retained()).toEqual([]);
      expect(
        f.calls.some((call) => call.method === "operator.admitRun" || call.method === "operator.submitRequest"),
      ).toBe(false);
    },
  );
});
