/**
 * #1943: the daemon's side of hook calls.
 *
 * - An `orrery` hook's call goes through the guarded method table as the principal that trusted the
 *   hook: its audit line names that principal as the actor and carries `via: { hook, delivery }`,
 *   and the method sees the same `via` on its bound actor (the events it writes carry it).
 * - The executor refuses, audited and with nothing called: a tool that is not a read, `cancel_run`
 *   or `pause`; another run; a principal with no current credential; and a trust that changed by
 *   the time of the call.
 * - An `mcp` hook is trusted only by a principal granted its server.
 */
import { describe, expect, it, vi, afterEach, beforeEach } from "vitest";
import { z } from "zod";
import { HookDefinitionSchema, hookRef, type DeclaredHook, type MutationActor } from "@orrery/core";
import type { HookOrreryCall } from "@orrery/engine";
import type { HookTrustStore } from "@orrery/store";
import {
  Authorizer,
  hookOperatorExecute,
  MemoryAuditSink,
  OwnershipStore,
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
  vi.stubEnv("ORRERY_INCUBATING", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

function principal(permissions: readonly Permission[], extra: Partial<Principal> = {}): Principal {
  return {
    id: "alice",
    kind: "credential",
    credentialId: "cred_alice_1",
    permissions: new Set(permissions),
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

function setup(current: Principal | null = principal(["runs.control", "runs.read"])) {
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
    principalNow: (id) => (current && current.id === id ? current : undefined),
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
        reason: "missing-permission:runs.control",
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
