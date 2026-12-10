// The trigger principal (#449; incubating `feedback-triggers`, #1852): four permissions, one
// workflow, owned runs, and admission fails closed the moment its credential is not the exact
// grant enrollment issued.
import { describe, expect, it } from "vitest";
import {
  CredentialStore,
  holds,
  issueTriggerPrincipal,
  resolveTriggerPrincipal,
  revokeTriggerPrincipal,
  TRIGGER_PRINCIPAL_PERMISSIONS,
  triggerPrincipalName,
} from "../src/index.js";

const binding = { bindingId: "fb-0000000000000001", workflowId: "address-feedback", repositoryName: "acme/widgets" };

async function enrolled(store = new CredentialStore()) {
  const principal = await issueTriggerPrincipal(store, binding);
  return { store, principal, bound: { ...binding, principal } };
}

describe("issueTriggerPrincipal", () => {
  it("issues exactly four permissions on one workflow and owned runs", async () => {
    const { store, principal } = await enrolled();
    expect(principal.id).toBe("feedback-trigger.fb-0000000000000001");
    const [record] = store.list();
    expect(record).toMatchObject({
      principal: principal.id,
      scope: { workflows: ["address-feedback"], runs: "owned" },
      label: "feedback trigger for acme/widgets",
    });
    expect([...record!.permissions].sort()).toEqual([...TRIGGER_PRINCIPAL_PERMISSIONS].sort());
    expect(record!.secrets).toBeUndefined();
    expect(record!.capabilities).toBeUndefined();
  });

  it("can never answer an input, grant a permission, write config or touch a plan", async () => {
    const { store, bound } = await enrolled();
    const check = resolveTriggerPrincipal(store, bound);
    expect(check.ok).toBe(true);
    if (!check.ok) return;
    for (const permission of [
      "inputs.answer",
      "permissions.grant",
      "config.write",
      "config.read",
      "plan.write",
    ] as const)
      expect(holds(check.principal, permission)).toBe(false);
    expect(holds(check.principal, "runs.start")).toBe(true);
  });

  it("names the principal without a colon, which credential names refuse", () => {
    expect(triggerPrincipalName("fb-1")).toBe("feedback-trigger.fb-1");
  });
});

describe("resolveTriggerPrincipal", () => {
  it("refuses once the credential is revoked or rotated", async () => {
    const revoked = await enrolled();
    expect(await revokeTriggerPrincipal(revoked.store, revoked.principal)).toBe(true);
    expect(resolveTriggerPrincipal(revoked.store, revoked.bound)).toEqual({ ok: false, reason: "principal-revoked" });
    // Revoking again is not an error.
    expect(await revokeTriggerPrincipal(revoked.store, revoked.principal)).toBe(false);

    const rotated = await enrolled();
    await rotated.store.rotate(rotated.principal.credentialId);
    expect(resolveTriggerPrincipal(rotated.store, rotated.bound)).toMatchObject({ ok: false });
  });

  it("refuses an expired, unknown or unreadable credential", async () => {
    let now = Date.parse("2026-12-10T12:00:00Z");
    const store = new CredentialStore({ now: () => new Date(now) });
    const { credential } = await store.issue({
      principal: triggerPrincipalName(binding.bindingId),
      permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
      scope: { workflows: [binding.workflowId], runs: "owned" },
      ttlMs: 1000,
    });
    const bound = {
      ...binding,
      principal: { id: triggerPrincipalName(binding.bindingId), credentialId: credential.id },
    };
    expect(resolveTriggerPrincipal(store, bound).ok).toBe(true);
    now += 2000;
    expect(resolveTriggerPrincipal(store, bound)).toMatchObject({ ok: false, reason: "principal-revoked" });
    expect(
      resolveTriggerPrincipal(store, { ...bound, principal: { ...bound.principal, credentialId: "unknown00000" } }),
    ).toMatchObject({ ok: false });
    const broken = { current: () => ({ ok: false as const, reason: "unavailable" as const }) };
    expect(resolveTriggerPrincipal(broken, bound)).toMatchObject({ ok: false });
  });

  it("refuses a binding with no principal, or one named for another binding", async () => {
    const { store, bound } = await enrolled();
    const { principal: _principal, ...none } = bound;
    expect(resolveTriggerPrincipal(store, none)).toMatchObject({ ok: false });
    expect(resolveTriggerPrincipal(store, { ...bound, bindingId: "fb-other" })).toMatchObject({ ok: false });
  });

  it("refuses any credential that is wider or other than the issued grant", async () => {
    const store = new CredentialStore();
    const id = triggerPrincipalName(binding.bindingId);
    const widen = async (options: Parameters<CredentialStore["issue"]>[0]) => {
      const { credential } = await store.issue(options);
      return resolveTriggerPrincipal(store, { ...binding, principal: { id, credentialId: credential.id } });
    };
    const scope = { workflows: [binding.workflowId], runs: "owned" as const };
    expect(await widen({ principal: id, preset: "client" })).toMatchObject({ ok: false });
    expect(
      await widen({ principal: id, permissions: [...TRIGGER_PRINCIPAL_PERMISSIONS, "inputs.answer"], scope }),
    ).toMatchObject({ ok: false });
    expect(await widen({ principal: id, permissions: TRIGGER_PRINCIPAL_PERMISSIONS.slice(1), scope })).toMatchObject({
      ok: false,
    });
    expect(
      await widen({ principal: id, permissions: TRIGGER_PRINCIPAL_PERMISSIONS, scope: { ...scope, runs: "all" } }),
    ).toMatchObject({ ok: false });
    expect(
      await widen({
        principal: id,
        permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
        scope: { workflows: "*", runs: "owned" },
      }),
    ).toMatchObject({ ok: false });
    expect(
      await widen({
        principal: id,
        permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
        scope: { workflows: ["other-workflow"], runs: "owned" },
      }),
    ).toMatchObject({ ok: false });
    expect(
      await widen({ principal: id, permissions: TRIGGER_PRINCIPAL_PERMISSIONS, scope, secrets: "*" }),
    ).toMatchObject({
      ok: false,
    });
    expect(await widen({ principal: "someone-else", permissions: TRIGGER_PRINCIPAL_PERMISSIONS, scope })).toMatchObject(
      {
        ok: false,
      },
    );
    expect(await widen({ principal: id, permissions: TRIGGER_PRINCIPAL_PERMISSIONS, scope })).toMatchObject({
      ok: true,
    });
  });
});
