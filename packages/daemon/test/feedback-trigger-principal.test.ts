// The trigger principal (#449; experimental `feedback-triggers`, #1852): four permissions, one
// workflow, owned runs, and admission fails closed the moment its credential is not the exact
// grant enrollment issued.
import { describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBinding } from "@orrery/core";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import {
  CredentialStore,
  holds,
  issueTriggerPrincipal,
  reconcileTriggerPrincipals,
  resolveCurrentTriggerPrincipal,
  resolveTriggerPrincipal,
  revokeTriggerPrincipal,
  revokeTriggerPrincipalsFor,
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

describe("the trigger principal's token grant (#2152)", () => {
  const secrets = { ...binding, sourceSecret: "gh-read", publishSecret: "gh-write" };
  const use = (secret: string, purpose: "feedback-source" | "feedback-publisher") => ({
    secret,
    provider: "env" as const,
    host: "local",
    binding: `h1:${"1".repeat(32)}`,
    purpose,
    destination: "https://api.github.com",
    source: `s1:${"2".repeat(32)}`,
  });
  const grant = [use("gh-read", "feedback-source"), use("gh-write", "feedback-publisher")];

  it("is issued on the credential, and the credential still resolves", async () => {
    const store = new CredentialStore();
    const principal = await issueTriggerPrincipal(store, secrets, grant);
    expect(store.list()[0]!.feedbackSecrets).toEqual(grant);
    expect(resolveTriggerPrincipal(store, { ...secrets, principal })).toMatchObject({ ok: true });
  });

  it("names only the binding's own two uses, at issue and at every check", async () => {
    const store = new CredentialStore();
    const wider = [
      [...grant, use("other", "feedback-source")],
      [use("gh-read", "feedback-publisher")],
      [use("gh-write", "feedback-source")],
      [...grant, use("gh-read", "feedback-source")],
    ];
    for (const tokens of wider) {
      await expect(issueTriggerPrincipal(store, secrets, tokens)).rejects.toThrow(/names only its binding's/);
      // A credential written with it some other way (a hand-edited file) is not this grant.
      const { credential } = await store.issue({
        principal: triggerPrincipalName(binding.bindingId),
        permissions: TRIGGER_PRINCIPAL_PERMISSIONS,
        scope: { workflows: [binding.workflowId], runs: "owned" },
        feedbackSecrets: tokens,
      });
      const principal = { id: triggerPrincipalName(binding.bindingId), credentialId: credential.id };
      expect(resolveTriggerPrincipal(store, { ...secrets, principal })).toEqual({
        ok: false,
        reason: "principal-revoked",
      });
    }
    // The grant against a binding that names other secrets is not within it either.
    const principal = await issueTriggerPrincipal(store, secrets, grant);
    expect(resolveTriggerPrincipal(store, { ...secrets, publishSecret: "gh-other", principal }).ok).toBe(false);
    expect(resolveTriggerPrincipal(store, { ...binding, principal }).ok).toBe(false);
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

/** A whole binding, as the bindings store holds it, naming `principal` or none. */
function stored(principal?: { id: string; credentialId: string }): FeedbackBinding {
  return FeedbackBindingSchema.parse({
    v: 1,
    bindingId: binding.bindingId,
    revision: 1,
    provider: "github",
    repositoryId: 7001,
    repositoryName: binding.repositoryName,
    workspaceId: "ws_1",
    state: "enabled",
    reviewers: [{ id: 5001, login: "reviewer-a" }],
    tokenAccountId: 6001,
    sourceSecret: "gh-read",
    publishSecret: "gh-write",
    workflowId: binding.workflowId,
    agentId: "codex",
    verify: [["pnpm", "test"]],
    profileDigest: `sha256:${"d".repeat(64)}`,
    baseline: { maxPrNumber: 40, completedAt: "2026-12-10T12:00:00Z" },
    ...(principal ? { principal } : {}),
  });
}

/** Both stores, with the binding stored at revision 2 naming its issued principal. */
async function bothStores() {
  const credentials = new CredentialStore();
  const bindings = new InMemoryFeedbackBindingStore();
  await bindings.create(stored());
  const principal = await issueTriggerPrincipal(credentials, binding);
  const current = await bindings.update(binding.bindingId, 1, (b) => ({ ...b, principal }));
  return { credentials, bindings, principal, current };
}

const live = (credentials: CredentialStore) => credentials.list().filter((r) => !r.revokedAt);

describe("resolveCurrentTriggerPrincipal", () => {
  it("admits as the principal only while the binding still exists, is enabled and is at the sealed revision", async () => {
    const { credentials, bindings, current } = await bothStores();
    const expected = { bindingId: current.bindingId, revision: current.revision };
    expect(await resolveCurrentTriggerPrincipal(credentials, bindings, expected)).toMatchObject({
      ok: true,
      binding: { revision: 2 },
    });
    // A batch sealed under an earlier revision is not admitted under a later one.
    expect(await resolveCurrentTriggerPrincipal(credentials, bindings, { ...expected, revision: 1 })).toEqual({
      ok: false,
      reason: "binding-not-current",
    });
    // Disabled since: not current, though the credential is live.
    const disabled = await bindings.update(current.bindingId, 2, (b) => ({ ...b, state: "disabled" }));
    expect(await resolveCurrentTriggerPrincipal(credentials, bindings, { ...expected, revision: 3 })).toEqual({
      ok: false,
      reason: "binding-not-current",
    });
    // Unenrolled: the binding a caller loaded earlier carries no authority.
    await bindings.remove(current.bindingId, disabled.revision);
    expect(resolveTriggerPrincipal(credentials, current).ok).toBe(true);
    expect(await resolveCurrentTriggerPrincipal(credentials, bindings, expected)).toEqual({
      ok: false,
      reason: "binding-not-current",
    });
  });

  it("refuses a current binding whose credential was revoked", async () => {
    const { credentials, bindings, principal, current } = await bothStores();
    await revokeTriggerPrincipal(credentials, principal);
    expect(
      await resolveCurrentTriggerPrincipal(credentials, bindings, { bindingId: current.bindingId, revision: 2 }),
    ).toEqual({ ok: false, reason: "principal-revoked" });
  });

  it("refuses when the bindings store cannot be read", async () => {
    const { credentials } = await bothStores();
    const broken = { get: () => Promise.reject(new Error("CONFIG_INVALID")) };
    await expect(
      resolveCurrentTriggerPrincipal(credentials, broken, { bindingId: binding.bindingId, revision: 2 }),
    ).rejects.toThrow("CONFIG_INVALID");
  });
});

describe("partial states across the two stores", () => {
  it("a credential issued for a binding that was never stored is never admitted and is reconciled away", async () => {
    // An older order, or a hand edit: the credential exists, no binding names it.
    const credentials = new CredentialStore();
    const bindings = new InMemoryFeedbackBindingStore();
    const principal = await issueTriggerPrincipal(credentials, binding);
    expect(
      await resolveCurrentTriggerPrincipal(credentials, bindings, { bindingId: binding.bindingId, revision: 1 }),
    ).toMatchObject({ ok: false, reason: "binding-not-current" });
    expect(await reconcileTriggerPrincipals(credentials, bindings)).toEqual([principal.credentialId]);
    expect(live(credentials)).toEqual([]);
  });

  it("an enrollment stopped after issuing, before recording: admits nothing, kept by reconcile, revoked on unenroll", async () => {
    const credentials = new CredentialStore();
    const bindings = new InMemoryFeedbackBindingStore();
    await bindings.create(stored()); // pending: names no principal
    await issueTriggerPrincipal(credentials, binding); // then the process exits
    expect(
      await resolveCurrentTriggerPrincipal(credentials, bindings, { bindingId: binding.bindingId, revision: 1 }),
    ).toMatchObject({ ok: false, reason: "principal-revoked" });
    // An enrollment in progress looks the same, so reconcile leaves it alone.
    expect(await reconcileTriggerPrincipals(credentials, bindings)).toEqual([]);
    // Unenrolling revokes by the binding's principal name, not by an id it never recorded.
    expect(await revokeTriggerPrincipalsFor(credentials, (await bindings.get(binding.bindingId))!)).toHaveLength(1);
    expect(live(credentials)).toEqual([]);
  });

  it("a binding removed before its credential was revoked: never admitted, reconciled away", async () => {
    const { credentials, bindings, principal, current } = await bothStores();
    await bindings.update(current.bindingId, 2, (b) => ({ ...b, state: "disabled" }));
    await bindings.remove(current.bindingId, 3); // then the process exits
    expect(
      await resolveCurrentTriggerPrincipal(credentials, bindings, { bindingId: current.bindingId, revision: 2 }),
    ).toMatchObject({ ok: false, reason: "binding-not-current" });
    expect(await reconcileTriggerPrincipals(credentials, bindings)).toEqual([principal.credentialId]);
    expect(live(credentials)).toEqual([]);
  });

  it("revokes a rotated credential the binding does not name, and keeps the one it does", async () => {
    const { credentials, bindings, principal } = await bothStores();
    const other = await issueTriggerPrincipal(credentials, binding);
    expect(await reconcileTriggerPrincipals(credentials, bindings)).toEqual([other.credentialId]);
    expect(live(credentials).map((r) => r.id)).toEqual([principal.credentialId]);
  });

  it("revokes by the named id first, so an unreadable credentials file refuses instead of revoking nothing", async () => {
    const { principal, current } = await bothStores();
    const unreadable = {
      list: () => [],
      revoke: () => Promise.reject(new Error("the credentials file cannot be read")),
    };
    await expect(revokeTriggerPrincipalsFor(unreadable, current)).rejects.toThrow("cannot be read");
    expect(principal.credentialId).toBeDefined();
  });

  it("leaves credentials of other principals alone", async () => {
    const credentials = new CredentialStore();
    await credentials.issue({ principal: "ci-bot", preset: "client" });
    expect(await reconcileTriggerPrincipals(credentials, new InMemoryFeedbackBindingStore())).toEqual([]);
    expect(live(credentials)).toHaveLength(1);
  });
});
