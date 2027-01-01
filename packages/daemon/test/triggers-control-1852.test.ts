/**
 * `triggers.setEnabled` and the run summary's `trigger` (#1852, protocol 2.81) through the real
 * transport and guard: pause and resume at the revision the caller read, on the binding store's
 * rules, a suspension never replaced by a pause, `cancel` only where the daemon can cancel, only
 * after the binding is paused and only of the runs it held then, with a resume racing both;
 * `triggers.manage` and nothing less, an audit record naming the binding, and provenance only from
 * a dispatch intent. Synthetic ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  PROTOCOL_VERSION,
  RunsGetResultSchema,
  RunsListResultSchema,
  TriggersSetEnabledResultSchema,
  TriggersSettleEffectResultSchema,
} from "@orrery/protocol";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import {
  ControlModel,
  ReadModel,
  startDaemon,
  type TriggerCancelOutcome,
  type TriggerHeldRun,
  type TriggersControlSource,
} from "@orrery/daemon";
import type { FeedbackBinding } from "@orrery/core";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";
import { batch, binding, dispatch, fakeTriggersSource } from "./triggers-fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; details?: unknown } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

interface ControlOptions {
  held?: (b: FeedbackBinding) => Promise<readonly TriggerHeldRun[]>;
  cancel?: (b: FeedbackBinding, runIds: readonly string[]) => Promise<TriggerCancelOutcome>;
  settle?: NonNullable<TriggersControlSource["settleEffect"]>;
  readOnly?: boolean;
}

async function setup(options: ControlOptions = {}) {
  const f = await fixture();
  const orc = f.orchestrator;
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const audit = new MemoryAuditSink();
  const store = new InMemoryFeedbackBindingStore();
  await store.create(binding({ revision: 1 }));
  await store.create(
    binding({ bindingId: "fb_enrolling", repositoryId: 7003, revision: 1, state: "enrolling", baseline: undefined }),
  );
  await store.create(
    binding({
      bindingId: "fb_profile",
      repositoryId: 7004,
      revision: 1,
      state: "suspended",
      reason: "profile-changed",
    }),
  );
  // The gate run was admitted for a batch; the other runs were not, whatever they look like.
  const sealed = batch(42, 1, "1");
  const reads2 = fakeTriggersSource({
    bindings: [binding()],
    batches: [sealed],
    dispatches: [dispatch(sealed, { operationId: "op-1", admissionId: "adm-1", runId: "run-gate" })],
  });
  const unrestricted = { workflows: "*" as const, runs: "all" as const };
  const managing = await credentials.issue({
    principal: "manager",
    permissions: ["triggers.read", "triggers.manage"],
    scope: unrestricted,
  });
  const tokens = {
    manager: managing.token,
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    viewer: (await credentials.issue({ principal: "viewer", preset: "viewer" })).token,
    reader: (await credentials.issue({ principal: "reader", permissions: ["triggers.read"], scope: unrestricted }))
      .token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    triggersSource: reads2.source,
    triggersControlSource: {
      bindings: store,
      ...(options.held ? { heldRuns: options.held } : {}),
      ...(options.cancel ? { cancelRuns: options.cancel } : {}),
      ...(options.settle ? { settleEffect: options.settle } : {}),
    },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc), audit },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const set = (params: Record<string, unknown>) => call(tokens.owner, "triggers.setEnabled", params);
  return { call, set, tokens, manager: managing.credential.id, credentials, store, audit, sealed };
}

/** A promise a test settles by hand, and one that says it has been reached. */
function gate() {
  let open!: () => void;
  let reached!: () => void;
  const opened = new Promise<void>((resolve) => (open = resolve));
  const at = new Promise<void>((resolve) => (reached = resolve));
  return { open, at, pass: async () => (reached(), opened) };
}

const run = (runId: string, bindingRevision: number, bindingId = "fb_widgets"): TriggerHeldRun => ({
  runId,
  bindingId,
  batchId: `sha256:${"1".repeat(64)}`,
  bindingRevision,
});

describe("triggers.settleEffect", () => {
  const request = { bindingId: "fb_widgets", effectId: "push-1", reason: "effect-uncertain" };

  it("asks the source for the binding's effect, answers its outcome and audits the binding", async () => {
    const asked: unknown[] = [];
    const { call, tokens, audit } = await setup({
      settle: async (binding, params) => {
        const { authorize, ...shown } = params;
        authorize();
        asked.push([binding.bindingId, shown]);
        return {
          by: "person",
          outcome: {
            v: 1,
            kind: "push",
            effectId: params.effectId,
            outcome: "failed",
            reason: "settled-by-person",
            at: "2026-12-10T12:00:00.000Z",
          },
        };
      },
    });
    const answer = await call(tokens.owner, "triggers.settleEffect", request);
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    expect(TriggersSettleEffectResultSchema.parse(answer.result)).toEqual({
      bindingId: "fb_widgets",
      effectId: "push-1",
      settledBy: "person",
      kind: "push",
      outcome: "failed",
      reason: "settled-by-person",
    });
    expect(asked).toEqual([["fb_widgets", { effectId: "push-1", reason: "effect-uncertain" }]]);
    expect(audit.records.filter((r) => r.operation === "triggers.settleEffect")).toEqual(
      expect.arrayContaining([expect.objectContaining({ target: { bindingId: "fb_widgets" } })]),
    );
    expect((await call(tokens.owner, "triggers.settleEffect", { ...request, bindingId: "fb_none" })).error?.code).toBe(
      "TRIGGER_NOT_FOUND",
    );
    // `triggers.read` is not enough, and the reason shown is required.
    expect((await call(tokens.reader, "triggers.settleEffect", request)).ok).toBe(false);
    expect((await call(tokens.owner, "triggers.settleEffect", { ...request, reason: undefined })).ok).toBe(false);
    expect(asked).toHaveLength(1);
  });

  it("asks for triggers.manage again when the source does, on the credential as it stands then", async () => {
    for (const revoke of ["revoked", "narrowed"]) {
      const turn = gate();
      const written: string[] = [];
      const { call, tokens, manager, credentials, audit } = await setup({
        settle: async (_binding, { effectId, authorize }) => {
          authorize();
          // Behind a cycle in progress: the caller's credential changes while it waits.
          await turn.pass();
          authorize();
          written.push(effectId);
          throw new Error("unreachable");
        },
      });
      const answer = call(tokens.manager, "triggers.settleEffect", request);
      await turn.at;
      if (revoke === "revoked") await credentials.revoke(manager);
      else {
        const now = credentials.current(manager);
        if (!now.ok) throw new Error("no manager");
        vi.spyOn(credentials, "current").mockReturnValue({
          ok: true,
          principal: { ...now.principal, permissions: new Set(["triggers.read"]) },
        });
      }
      turn.open();
      expect((await answer).error?.code).toBe("AUTH_FORBIDDEN");
      expect(written).toEqual([]);
      expect(audit.records.filter((r) => r.operation === "triggers.settleEffect")).not.toEqual([]);
    }
  });

  it("is not offered by a source that cannot settle", async () => {
    const { call, tokens } = await setup();
    expect((await call(tokens.owner, "triggers.settleEffect", request)).ok).toBe(false);
  });
});

describe("triggers.setEnabled", () => {
  it("pauses and resumes a binding at the revision the caller read, and a repeat changes nothing", async () => {
    const { set, store, audit } = await setup();
    const paused = await set({ bindingId: "fb_widgets", revision: 1, enabled: false });
    expect(paused.ok, JSON.stringify(paused.error)).toBe(true);
    expect(TriggersSetEnabledResultSchema.parse(paused.result)).toEqual({
      bindingId: "fb_widgets",
      revision: 2,
      state: "disabled",
      cancelled: [],
      notCancelled: [],
    });
    expect((await store.get("fb_widgets"))!.state).toBe("disabled");
    expect((await set({ bindingId: "fb_widgets", revision: 2, enabled: false })).result).toMatchObject({
      revision: 2,
    });
    expect((await set({ bindingId: "fb_widgets", revision: 2, enabled: true })).result).toMatchObject({
      revision: 3,
      state: "enabled",
    });
    expect(audit.records.filter((r) => r.operation === "triggers.setEnabled")).toEqual(
      expect.arrayContaining([expect.objectContaining({ target: { bindingId: "fb_widgets" } })]),
    );
  });

  it("refuses a revision the binding has moved past, writing nothing", async () => {
    const { set, store } = await setup();
    await set({ bindingId: "fb_widgets", revision: 1, enabled: false });
    // A retry of the same old request after a resume must not pause again.
    await set({ bindingId: "fb_widgets", revision: 2, enabled: true });
    expect(await set({ bindingId: "fb_widgets", revision: 1, enabled: false })).toMatchObject({
      ok: false,
      error: { code: "REVISION_STALE", details: { revision: 3, state: "enabled" } },
    });
    expect((await store.get("fb_widgets"))!).toMatchObject({ state: "enabled", revision: 3 });
    expect(await set({ bindingId: "fb_widgets", enabled: false })).toMatchObject({ ok: false });
  });

  it("keeps the store's rules: an enrolling binding, an unknown id", async () => {
    const { set } = await setup();
    expect(await set({ bindingId: "fb_enrolling", revision: 1, enabled: true })).toMatchObject({
      ok: false,
      error: { code: "CONFIG_INVALID" },
    });
    expect(await set({ bindingId: "fb_nope", revision: 1, enabled: false })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND" },
    });
  });

  it("never lets a pause replace a suspension, so a resume cannot skip its re-verification (#1994)", async () => {
    const cancels: string[][] = [];
    const { set, store } = await setup({
      held: async () => [run("run-s", 1, "fb_profile")],
      cancel: async (_b, ids) => (cancels.push([...ids]), { cancelled: [...ids], notCancelled: [] }),
    });
    for (const params of [{ enabled: true }, { enabled: false }, { enabled: false, cancel: true }])
      expect(await set({ bindingId: "fb_profile", revision: 1, ...params })).toMatchObject({
        ok: false,
        error: { code: "CONFIG_INVALID", details: { state: "suspended" } },
      });
    expect((await store.get("fb_profile"))!).toMatchObject({
      state: "suspended",
      reason: "profile-changed",
      revision: 1,
    });
    expect(cancels).toEqual([]);
  });

  it("refuses cancel where the daemon cannot cancel, before anything is written", async () => {
    const { set, store } = await setup();
    expect(await set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true })).toMatchObject({
      ok: false,
      error: { code: "NOT_SUPPORTED" },
    });
    expect((await store.get("fb_widgets"))!).toMatchObject({ state: "enabled", revision: 1 });
    expect(await set({ bindingId: "fb_widgets", revision: 1, enabled: true, cancel: true })).toMatchObject({
      ok: false,
    });
  });

  it("cancels exactly the paused binding's own runs, after the pause, and reports what it could not stop", async () => {
    const seen: { state: string; ids: readonly string[] }[] = [];
    const { set } = await setup({
      // Another binding's run, and a run of a batch sealed after the revision read, are not this pause's.
      held: async () => [
        run("run-2", 1),
        run("run-3", 1),
        run("run-2", 1),
        run("run-x", 1, "fb_other"),
        run("run-late", 5),
      ],
      cancel: async (b, ids) => {
        seen.push({ state: b.state, ids });
        return {
          cancelled: ["run-2", "run-elsewhere"],
          notCancelled: [{ runId: "run-3", reason: "RUN_LEASED_ELSEWHERE" }],
        };
      },
    });
    const answer = await set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true });
    expect(answer.result).toMatchObject({
      state: "disabled",
      revision: 2,
      cancelled: ["run-2"],
      notCancelled: [{ runId: "run-3", reason: "RUN_LEASED_ELSEWHERE" }],
    });
    expect(seen).toEqual([{ state: "disabled", ids: ["run-2", "run-3"] }]);
  });

  it("says a run the canceller did not answer for is not cancelled", async () => {
    const { set } = await setup({
      held: async () => [run("run-2", 1)],
      cancel: async () => ({ cancelled: [], notCancelled: [] }),
    });
    expect((await set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true })).result).toMatchObject({
      cancelled: [],
      notCancelled: [{ runId: "run-2", reason: "not-answered" }],
    });
  });

  describe("pause and resume at once", () => {
    it("cancels nothing when a resume lands while the paused binding's runs are read", async () => {
      const reading = gate();
      const cancels: string[][] = [];
      let runs = [run("run-old", 1)];
      const { set, store } = await setup({
        held: async () => {
          const snapshot = runs;
          await reading.pass();
          return snapshot;
        },
        cancel: async (_b, ids) => (cancels.push([...ids]), { cancelled: [...ids], notCancelled: [] }),
      });
      const pausing = set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true });
      await reading.at;
      expect(await set({ bindingId: "fb_widgets", revision: 2, enabled: true })).toMatchObject({ ok: true });
      runs = [run("run-old", 1), run("run-new", 3)];
      reading.open();
      expect(await pausing).toMatchObject({
        ok: false,
        error: { code: "REVISION_STALE", details: { revision: 3, state: "enabled" } },
      });
      expect(cancels).toEqual([]);
      expect((await store.get("fb_widgets"))!).toMatchObject({ state: "enabled", revision: 3 });
    });

    it("cancels only the snapshot when a resume lands while the cancel is in flight", async () => {
      const cancelling = gate();
      const cancels: string[][] = [];
      let runs = [run("run-old", 1)];
      const { set } = await setup({
        held: async () => runs,
        cancel: async (_b, ids) => {
          cancels.push([...ids]);
          await cancelling.pass();
          return { cancelled: [...ids], notCancelled: [] };
        },
      });
      const pausing = set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true });
      await cancelling.at;
      expect(await set({ bindingId: "fb_widgets", revision: 2, enabled: true })).toMatchObject({ ok: true });
      runs = [run("run-old", 1), run("run-new", 3)];
      cancelling.open();
      expect((await pausing).result).toMatchObject({ revision: 2, cancelled: ["run-old"], notCancelled: [] });
      expect(cancels).toEqual([["run-old"]]);
      // Retrying the same old request now cancels nothing new: the binding has moved on.
      expect(await set({ bindingId: "fb_widgets", revision: 1, enabled: false, cancel: true })).toMatchObject({
        ok: false,
        error: { code: "REVISION_STALE" },
      });
      expect(cancels).toEqual([["run-old"]]);
    });

    it("lets only one of two pauses from the same revision write", async () => {
      const { set, store } = await setup();
      const [a, b] = await Promise.all([
        set({ bindingId: "fb_widgets", revision: 1, enabled: false }),
        set({ bindingId: "fb_widgets", revision: 1, enabled: true }),
      ]);
      expect([a.ok, b.ok]).toContain(true);
      expect((await store.get("fb_widgets"))!.revision).toBeLessThanOrEqual(2);
    });
  });

  it("needs triggers.manage, and is absent on a read-only daemon", async () => {
    const { call, tokens } = await setup();
    for (const token of [tokens.reader, tokens.viewer])
      expect(
        await call(token, "triggers.setEnabled", { bindingId: "fb_widgets", revision: 1, enabled: false }),
      ).toMatchObject({
        ok: false,
        error: { code: "AUTH_FORBIDDEN" },
      });
    const ro = await setup({ readOnly: true });
    const hello = await ro.call(ro.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toContain("triggers.setEnabled");
    expect(hello.result!.methods).toContain("triggers.get");
  });
});

describe("a run's trigger provenance", () => {
  it("is on the run a dispatch intent admitted, and on no other", async () => {
    const { call, tokens, sealed } = await setup();
    const expected = { bindingId: "fb_widgets", repositoryId: 7001, prNumber: 42, batchId: sealed.batchId };
    const got = RunsGetResultSchema.parse((await call(tokens.viewer, "runs.get", { runId: "run-gate" })).result);
    expect(got.run.trigger).toEqual(expected);
    const list = RunsListResultSchema.parse((await call(tokens.viewer, "runs.list", {})).result);
    expect(list.runs.filter((r) => r.trigger).map((r) => [r.id, r.trigger])).toEqual([["run-gate", expected]]);
  });

  it("is not sent with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { call, tokens } = await setup();
    const got = RunsGetResultSchema.parse((await call(tokens.viewer, "runs.get", { runId: "run-gate" })).result);
    expect(got.run.trigger).toBeUndefined();
  });
});
