/**
 * #1943: the decision whether an `mcp` hook may use a catalog server (`hookServerUseAuthority`): one
 * current credential of the trusting principal, holding `hooks.trust`, covers the server as it is
 * defined and every secret its `env` names; audited; and `still` is held to that credential.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  hookServerUseAuthority,
  MemoryAuditSink,
  UNRESTRICTED,
  type HookServerUse,
  type Permission,
  type Principal,
} from "../src/index.js";

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks"));
afterEach(() => vi.unstubAllEnvs());

const BINDING = `h1:${"a".repeat(32)}`;
const DEFINITION = `m1:${"b".repeat(32)}`;
const pager = { kind: "mcpServer" as const, id: "pager", host: "local", binding: BINDING, definition: DEFINITION };
const token = { secret: "token", provider: "env" as const, host: "local", binding: BINDING };

const credential = (credentialId: string, over: Partial<Principal> = {}): Principal => ({
  id: "alice",
  kind: "credential",
  credentialId,
  permissions: new Set<Permission>(["hooks.trust", "capabilities.use", "secrets.use"]),
  scope: UNRESTRICTED,
  capabilities: [pager],
  secrets: [token],
  ...over,
});
const use = (over: Partial<HookServerUse> = {}): HookServerUse => ({
  principalId: "alice",
  hookRef: "daemon/page",
  deliveryId: "hd_0123456789ABCDEFGHJKMNPQRS",
  server: "pager",
  hostId: "local",
  hostBinding: BINDING,
  definition: DEFINITION,
  trustedExecutable: true,
  secrets: [{ secret: "token", provider: "env" }],
  ...over,
});
function authority(...held: Principal[]) {
  const audit = new MemoryAuditSink();
  return { audit, held, decide: hookServerUseAuthority({ principals: () => held, audit }) };
}

describe("hookServerUseAuthority (#1943)", () => {
  it("grants on one covering credential and audits the server and its secrets by id", () => {
    const a = authority(credential("c1"));
    expect(a.decide(use({ runId: "run_1" }))).toMatchObject({ granted: true });
    const target = { hook: "daemon/page", delivery: "hd_0123456789ABCDEFGHJKMNPQRS", runId: "run_1" };
    expect(a.audit.records).toMatchObject([
      {
        event: "capability.use",
        outcome: "succeeded",
        actor: { principal: "alice" },
        target: { ...target, mcpServers: "pager" },
      },
      { event: "secret.use", outcome: "succeeded", target: { ...target, secrets: "token" } },
    ]);
  });

  it.each([
    ["without hooks.trust", { permissions: new Set<Permission>(["capabilities.use", "secrets.use"]) }],
    ["with a narrowed scope", { scope: { workflows: ["flow"], runs: "all" as const } }],
    ["of another principal", { id: "bob" }],
    ["without the server", { capabilities: [] }],
    ["without the secret", { secrets: [] }],
  ])("refuses a credential %s", (_name, over) => {
    const a = authority(credential("c1", over));
    expect(a.decide(use())).toEqual({ granted: false });
    expect(a.audit.records).toMatchObject([{ event: "capability.use", outcome: "denied", code: "AUTH_FORBIDDEN" }]);
  });

  it("refuses another definition, and a program others could change, under a grant naming the server", () => {
    const a = authority(credential("c1"));
    expect(a.decide(use({ definition: `m1:${"c".repeat(32)}` }))).toEqual({ granted: false });
    expect(a.decide(use({ trustedExecutable: false }))).toEqual({ granted: false });
  });

  it("never adds two credentials' grants together", () => {
    const a = authority(credential("server", { secrets: [] }), credential("secret", { capabilities: [] }));
    expect(a.decide(use())).toEqual({ granted: false });
    expect(a.audit.records[0]).toMatchObject({ reason: "no single credential grants the server and its secrets" });
  });

  it("holds the call to the credential chosen: another that would do is not swapped in", () => {
    const a = authority(credential("c1"), credential("c2"));
    const decision = a.decide(use());
    if (!decision.granted) throw new Error("not granted");
    expect(decision.still()).toBe(true);
    a.held.shift();
    expect(decision.still()).toBe(false);
  });
});
