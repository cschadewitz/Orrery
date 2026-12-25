/**
 * #1943: the daemon's side of hook calls.
 *
 * - An `orrery` hook's call goes through the guarded method table as the principal that trusted the
 *   hook: its audit line names that principal as the actor and carries `via: { hook, delivery }`,
 *   and the method sees the same `via` on its bound actor (the events it writes carry it).
 * - The executor refuses, audited and with nothing called: a tool that is not a read, `cancel_run`
 *   or `pause`; another run; a principal with no current credential; and a trust that changed by
 *   the time of the call.
 * - The binding check is the guard's own last step (`RequestMeta.beforeHandle`): a hook whose trust
 *   was revoked or re-trusted, or whose principal's credential was revoked or replaced, during the
 *   guard's resource and ownership awaits never reaches the inner handler.
 * - An `mcp` hook is trusted only by a principal granted its server.
 */
import { describe, expect, it, vi, afterEach, beforeEach } from "vitest";
import { z } from "zod";
import { HookDefinitionSchema, hookRef, type DeclaredHook, type MutationActor } from "@orrery/core";
import type { HookOrreryCall } from "@orrery/engine";
import type { HookTrustStore } from "@orrery/store";
import {
  Authorizer,
  bindPrincipal,
  hookOperatorExecute,
  MemoryAuditSink,
  OwnershipStore,
  principalOf,
  trustHookAs,
  UNRESTRICTED,
  type MethodContext,
  type MethodTable,
  type Permission,
  type Principal,
  type ResourceResolver,
} from "../src/index.js";

const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const OTHER = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0X";
const DELIVERY = "hd_0123456789ABCDEFGHJKMNPQRS";
const TARGET = {
  workspaceId: "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
  instanceId: "1c7f4d2f-5b2e-4d8f-8a63-3e7f1f9f0b22",
};
// Synthetic: a canary the handler returns, which nothing here may keep.
const CANARY = "SYNTHETIC-CANARY-HOOK1943-d4Kx9Lq2";

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

function principal(permissions: readonly Permission[], extra: Partial<Principal> = {}): Principal {
  return {
    id: "alice",
    kind: "credential",
    credentialId: "cred_alice_1",
    permissions: new Set(["hooks.trust", ...permissions]),
    scope: UNRESTRICTED,
    ...extra,
  };
}

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => true,
};

function setup(current: Principal | Principal[] | null = principal(["runs.control", "runs.read"])) {
  const audit = new MemoryAuditSink();
  const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit });
  const handled: { params: unknown; actor: MutationActor | undefined }[] = [];
  const table: MethodTable = {
    "operator.cancel": {
      params: z.strictObject({ target: z.unknown(), runId: z.string(), reason: z.string().optional() }),
      handle: async (params, ctx: MethodContext) => {
        handled.push({ params, actor: ctx.mutationActor });
        return { text: CANARY };
      },
    },
  };
  const execute = hookOperatorExecute({
    methods: authorizer.guard(table),
    ctx: {} as MethodContext,
    principals: () => (current === null ? [] : Array.isArray(current) ? current : [current]),
    authorizer,
  });
  return { audit, execute, handled };
}

function call(overrides: Partial<HookOrreryCall> = {}): HookOrreryCall {
  return {
    principalId: "alice",
    tool: "cancel_run",
    kind: "run",
    arguments: { runId: RUN },
    target: TARGET,
    runId: RUN,
    via: { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY },
    confirm: () => true,
    signal: new AbortController().signal,
    ...overrides,
  };
}

describe("an orrery hook's call is made and audited as the trusting principal (#1943)", () => {
  it("cancels the triggering run with the trusting principal as actor and via.hook on the audit line", async () => {
    const { audit, execute, handled } = setup();
    const answer = await execute(call({ arguments: { runId: RUN, reason: "policy" } }));
    expect(answer).toEqual({ ok: true, result: { text: CANARY } });
    expect(handled).toEqual([
      {
        params: { target: TARGET, runId: RUN, reason: "policy" },
        actor: {
          principalId: "alice",
          credentialId: "cred_alice_1",
          via: { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY },
        },
      },
    ]);
    expect(audit.records).toContainEqual(
      expect.objectContaining({
        event: "operation",
        operation: "operator.cancel",
        transport: "hook",
        actor: expect.objectContaining({ principal: "alice" }),
        outcome: "succeeded",
        via: { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY },
      }),
    );
    // The handler's answer goes back to the engine, which measures and drops it; the audit keeps ids.
    expect(JSON.stringify(audit.records)).not.toContain(CANARY);
  });

  it("refuses another run, audited, with nothing called", async () => {
    const { audit, execute, handled } = setup();
    expect(await execute(call({ arguments: { runId: OTHER } }))).toEqual({
      ok: false,
      code: "run-not-allowed",
      sent: "no",
    });
    expect(await execute(call({ runId: undefined, arguments: {} }))).toMatchObject({ code: "run-not-allowed" });
    expect(handled).toEqual([]);
    expect(audit.records).toContainEqual(
      expect.objectContaining({
        event: "authz.denied",
        transport: "hook",
        reason: "hook-other-run",
        actor: expect.objectContaining({ principal: "alice" }),
        via: { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY },
      }),
    );
  });

  it("refuses a tool that is not a read, cancel_run or pause, whatever kind the caller says", async () => {
    const { execute, handled } = setup();
    for (const [tool, kind] of [
      ["start_workflow", "run"],
      ["respond_to_approval", "run"],
      ["respond_to_approval", "read"],
      ["cancel_run", "read"],
      ["list_runs", "run"],
    ] as const)
      expect(await execute(call({ tool, kind }))).toMatchObject({ ok: false, code: "tool-not-allowed", sent: "no" });
    expect(handled).toEqual([]);
  });

  it("refuses a principal with no current credential, and one the guard refuses", async () => {
    expect(await setup(null).execute(call())).toMatchObject({ ok: false, code: "forbidden", sent: "no" });
    const weak = setup(principal(["runs.read"]));
    expect(await weak.execute(call())).toMatchObject({ ok: false, code: "forbidden", sent: "no" });
    expect(weak.handled).toEqual([]);
    expect(weak.audit.records).toContainEqual(
      expect.objectContaining({
        event: "authz.denied",
        reason: "hook-no-covering-credential",
        via: { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY },
      }),
    );
  });

  it("calls nothing once the hook's trust changed: the binding is asked last", async () => {
    const { audit, execute, handled } = setup();
    expect(await execute(call({ confirm: () => false }))).toEqual({ ok: false, code: "untrusted", sent: "no" });
    expect(
      await execute(
        call({
          confirm: () => {
            throw new Error("store gone");
          },
        }),
      ),
    ).toMatchObject({ code: "untrusted" });
    expect(handled).toEqual([]);
    expect(audit.records).toContainEqual(expect.objectContaining({ reason: "hook-trust-changed", transport: "hook" }));
  });
});

describe("the one credential a call uses (#1943)", () => {
  const viewer = principal(["runs.read"], { credentialId: "cred_viewer" });
  const trusting = principal([], { credentialId: "cred_trust_only" });
  const owner = principal(["runs.control", "runs.read"], { credentialId: "cred_owner" });
  const used = (handled: { actor: MutationActor | undefined }[]) => handled.map((h) => h.actor?.credentialId);

  it("is the first that holds hooks.trust and covers the call alone", async () => {
    const { execute, handled } = setup([viewer, trusting, owner, { ...owner, credentialId: "cred_owner_2" }]);
    expect(await execute(call())).toMatchObject({ ok: true });
    expect(used(handled)).toEqual(["cred_owner"]);
  });

  it("never adds two credentials' grants, nor uses one without hooks.trust, a scoped one or a device's", async () => {
    const control: Principal = { ...owner, permissions: new Set<Permission>(["runs.control", "runs.read"]) };
    const scoped: Principal = { ...owner, scope: { workflows: ["flow"], runs: "all" } };
    const device = { ...owner, device: {} } as unknown as Principal;
    const { audit, execute, handled } = setup([trusting, control, scoped, device]);
    expect(await execute(call())).toEqual({ ok: false, code: "forbidden", sent: "no" });
    expect(handled).toEqual([]);
    expect(audit.records).toContainEqual(expect.objectContaining({ reason: "hook-no-covering-credential" }));
  });

  it("is never another principal's", async () => {
    const { execute, handled } = setup([{ ...owner, id: "bob" }]);
    expect(await execute(call())).toMatchObject({ code: "forbidden", sent: "no" });
    expect(handled).toEqual([]);
  });
});

describe("the binding is the guard's last step, after its awaits (#1943, review of #2208)", () => {
  const GRANT = `sha256:${"a".repeat(64)}`;
  const VIA = { hook: "workflow/flow/stop-on-fail", delivery: DELIVERY };
  type BoundaryState = { trust: string | undefined; credential: Principal | undefined };

  /**
   * The production shape: `operator.cancel` (resource `none`) dispatches to the guarded
   * `runs.cancel` with the same binding, as `invokeLegacy` does, after awaits of its own. `during`
   * runs inside those: the seam the binding check must sit behind.
   */
  function boundary(during: (state: BoundaryState) => void) {
    const state: BoundaryState = {
      trust: GRANT,
      credential: principal(["runs.control", "runs.read", "artifacts.read"]),
    };
    const audit = new MemoryAuditSink();
    let lookups = 0;
    const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit });
    const cancelled = new Set<string>();
    const cancel = vi.fn(async (params: unknown) => {
      cancelled.add((params as { runId: string }).runId);
      return { runId: (params as { runId: string }).runId };
    });
    const artifact = vi.fn(async () => ({ text: CANARY }));
    const table: MethodTable = {
      "runs.cancel": {
        params: z.strictObject({ runId: z.string(), reason: z.string().optional() }),
        handle: cancel,
      },
      "operator.cancel": {
        params: z.strictObject({ target: z.unknown(), runId: z.string(), reason: z.string().optional() }),
        handle: async (params, invocation: MethodContext) => {
          const { runId } = params as { runId: string };
          lookups++;
          await Promise.resolve();
          during(state);
          await Promise.resolve();
          const binding = principalOf(invocation)!;
          await guarded["runs.cancel"]!.handle(
            { runId },
            bindPrincipal({ ...invocation }, binding.principal, binding.meta),
          );
          return { runId };
        },
      },
      "operator.artifact": {
        params: z.strictObject({
          target: z.unknown(),
          runId: z.string(),
          artifactId: z.string(),
          maxBytes: z.number(),
        }),
        handle: artifact,
      },
    };
    const guarded = authorizer.guard(table);
    const execute = hookOperatorExecute({
      methods: guarded,
      ctx: {} as MethodContext,
      principals: () => (state.credential ? [state.credential] : []),
      authorizer,
    });
    // The engine's binding: the trust record read again synchronously, held to the grant it saw.
    const confirm = () => state.trust === GRANT;
    return { audit, execute, cancel, cancelled, artifact, confirm, lookups: () => lookups };
  }

  it.each([
    [
      "trust revoked",
      (s: BoundaryState): void => {
        s.trust = undefined;
      },
    ],
    [
      "re-trusted to another digest",
      (s: BoundaryState): void => {
        s.trust = `sha256:${"c".repeat(64)}`;
      },
    ],
    [
      "the principal's credential revoked",
      (s: BoundaryState): void => {
        s.credential = undefined;
      },
    ],
    [
      "the principal's credential replaced",
      (s: BoundaryState): void => {
        s.credential = principal(["runs.control", "runs.read"], {
          credentialId: "cred_alice_2",
        });
      },
    ],
  ] as const)("%s during the guard's awaits: the inner cancel is never called", async (_name, during) => {
    const { audit, execute, cancel, cancelled, confirm, lookups } = boundary(during);
    const answer = await execute(call({ confirm }));
    expect(lookups()).toBeGreaterThan(0);
    expect(answer).toEqual({ ok: false, code: "untrusted", sent: "no" });
    expect(cancel).not.toHaveBeenCalled();
    expect(cancelled.size).toBe(0);
    expect(audit.records).toContainEqual(
      expect.objectContaining({
        event: "authz.denied",
        transport: "hook",
        operation: "runs.cancel",
        code: "HOOK_UNTRUSTED",
        reason: "hook-trust-changed",
        actor: expect.objectContaining({ principal: "alice" }),
        via: VIA,
      }),
    );
    expect(audit.records).not.toContainEqual(expect.objectContaining({ event: "operation", outcome: "succeeded" }));
  });

  it("calls the inner cancel exactly once while the grant and credential stay current", async () => {
    const { audit, execute, cancel, cancelled, confirm, lookups } = boundary(() => {});
    const answer = await execute(call({ confirm }));
    expect(lookups()).toBeGreaterThan(0);
    expect(answer).toMatchObject({ ok: true, result: { runId: RUN } });
    expect(cancel).toHaveBeenCalledTimes(1);
    expect([...cancelled]).toEqual([RUN]);
    expect(audit.records).not.toContainEqual(expect.objectContaining({ event: "authz.denied" }));
  });

  it("gives a read tool the same in-guard check, and drops its answer if the binding goes", async () => {
    const revoked = boundary(() => {});
    // Trusted when the executor asks first, gone when the guard asks last.
    let asked = 0;
    const read = call({ tool: "get_artifact", kind: "read", arguments: { runId: RUN, artifactId: "art_1" } });
    expect(await revoked.execute({ ...read, confirm: () => ++asked === 1 })).toEqual({
      ok: false,
      code: "untrusted",
      sent: "no",
    });
    expect(revoked.artifact).not.toHaveBeenCalled();
    expect(revoked.audit.records).toContainEqual(
      expect.objectContaining({
        event: "authz.denied",
        operation: "operator.artifact",
        code: "HOOK_UNTRUSTED",
        via: VIA,
      }),
    );
    expect(JSON.stringify(revoked.audit.records)).not.toContain(CANARY);

    const current = boundary(() => {});
    expect(await current.execute({ ...read, confirm: current.confirm })).toEqual({
      ok: true,
      result: { text: CANARY },
    });
    expect(current.artifact).toHaveBeenCalledTimes(1);
  });

  it("leaves a caller without the seam exactly as before", async () => {
    const audit = new MemoryAuditSink();
    const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore(), audit });
    const cancel = vi.fn(async () => ({ ok: true }));
    const guarded = authorizer.guard({
      "runs.cancel": { params: z.strictObject({ runId: z.string() }), handle: cancel },
    });
    const meta = { transport: "socket" } as const;
    const ctx = bindPrincipal({} as MethodContext, principal(["runs.control"]), meta);
    expect(await guarded["runs.cancel"]!.handle({ runId: RUN }, ctx)).toEqual({ ok: true });
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(audit.records).not.toContainEqual(expect.objectContaining({ event: "authz.denied" }));
  });
});

describe("an mcp hook is trusted only by a principal granted its server (#1943)", () => {
  const origin = { scope: "daemon" } as const;
  const page: DeclaredHook = {
    origin,
    sourceId: "daemon",
    ref: hookRef(origin, "page"),
    definition: HookDefinitionSchema.parse({
      id: "page",
      event: "run.finished",
      mcp: { server: "pager", tool: "page" },
    }),
  };
  const trusted = {
    ref: page.ref,
    trustHash: `sha256:${"a".repeat(64)}`,
    trustedAt: "2026-12-12T00:00:00.000Z",
    by: "alice",
  };
  const store = { trust: vi.fn(async () => trusted) } as unknown as HookTrustStore;
  const request = {
    hook: page,
    variables: { ORRERY_HOOKS_DIR: "/h", ORRERY_CONFIG_DIR: "/c" },
    roots: [],
    reviewed: { ref: page.ref, definitionDigest: `sha256:${"b".repeat(64)}` },
  } as unknown as Parameters<typeof trustHookAs>[1];

  it.each([
    ["without capabilities.use", principal(["hooks.trust"], { capabilities: "*" })],
    ["with a grant of another server", principal(["hooks.trust", "capabilities.use"], { capabilities: [] })],
  ])("refuses %s, audited", async (_name, who) => {
    const audit = new MemoryAuditSink();
    await expect(trustHookAs(who, request, { store, audit, transport: "socket" })).rejects.toMatchObject({
      code: "AUTH_FORBIDDEN",
    });
    expect(audit.records).toEqual([
      expect.objectContaining({
        event: "authz.denied",
        operation: "hooks.trust",
        target: { ref: page.ref, mcpServers: "pager" },
      }),
    ]);
  });

  it("trusts for a principal whose grant names the server", async () => {
    const audit = new MemoryAuditSink();
    const who = principal(["hooks.trust", "capabilities.use"], { capabilities: [{ kind: "mcpServer", any: true }] });
    await expect(trustHookAs(who, request, { store, audit, transport: "socket" })).resolves.toEqual(trusted);
  });
});
