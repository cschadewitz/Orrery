/**
 * Mobile attention alerts over a real token daemon (#475, protocol 2.123): `mobile.pushRegister`
 * and `mobile.pushUnregister` write the caller's own push address and nothing else, the outbox
 * the daemon runs alerts from what really waits, `devices.list` reports push health, and no
 * secret planted in a run, its asks or its failure reaches any alert.
 */
import { sign } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  MobilePushFcmDataSchema,
  MobilePushPayloadSchema,
  mobileRenewProofMessage,
  type DevicesListResult,
  type MobileRenewResult,
} from "@orrery/protocol";
import { FakePushProvider, GATE_ALERT_DELAY_MS } from "@orrery/daemon";
import { DeviceRegistry, PRESETS } from "../src/auth/index.js";
import { testPhone } from "./device-fixture.js";
import { harness, type Harness } from "./security-harness.js";

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const TOKEN = "c0ffee".repeat(11) + "00";
const REGISTER = { token: TOKEN, environment: "sandbox", topic: "com.example.orrery" };
/** A synthetic FCM registration token (#1848): an instance id, a colon, a base64url body. */
const FCM_TOKEN = `cAnArYfCm01:APA91b${"Fx_9-".repeat(28)}`;
const FCM_REGISTER = { provider: "fcm", token: FCM_TOKEN, topic: "com.example.orrery_android" };
const UNPARSEABLE = { __fence: ["not", "a", "valid", "param"], runId: 7 };

let dir: string;
let h: Harness;
let registry: DeviceRegistry;
let provider: FakePushProvider;
let now: () => Date = () => new Date();
let enrolled = 0;

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-mobile-push-"));
  registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  provider = new FakePushProvider();
  h = await harness({ revalidateMs: 25 }, undefined, ({ stores }) => ({
    workspaceId: WORKSPACE,
    devicesSource: {
      registry,
      pushFile: join(dir, "device-push.json"),
      push: { provider, tickMs: 3_600_000, now: () => now() },
    },
    operatorSources: { events: stores.events, leases: stores.leases },
  }));
  now = () => new Date(h.clock.now());
});
afterEach(async () => {
  await h.close();
  now = () => new Date();
  await rm(dir, { recursive: true, force: true });
});

async function enroll(
  deviceKey = "synthetic-key",
): Promise<{ token: string; enrollmentId: string; credentialId: string }> {
  const enrollmentId = `enrollment-${String(++enrolled).padStart(4, "0")}`;
  const issued = await h.credentials.issue({
    principal: "owner",
    scope: { workflows: "*", runs: "all" },
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions: ["mobile.read"],
    ttlMs: 600_000,
  });
  await registry.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal: "owner",
      credentialId: issued.credential.id,
      deviceKey,
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope: { workflows: "*", runs: "all" },
      policy: { mode: "read-only" },
      policyRevision: "policy-0001",
      createdAt: new Date().toISOString(),
      expiresAt: new Date(Date.now() + 600_000).toISOString(),
    });
  });
  return { token: issued.token, enrollmentId, credentialId: issued.credential.id };
}

const pushFile = async () => JSON.parse(await readFile(join(dir, "device-push.json"), "utf8")) as unknown;

describe("mobile.pushRegister and mobile.pushUnregister", () => {
  it("store and remove the caller's own address, write nothing else, and repeat no token", async () => {
    const device = await enroll();
    const registryBefore = JSON.stringify(registry.read());
    const credentialsBefore = JSON.stringify(h.credentials.list());
    const registered = await h.rpc(device.token, "mobile.pushRegister", REGISTER);
    expect(registered.body).toMatchObject({ ok: true, result: { registered: true } });
    expect(JSON.stringify(registered.body)).not.toContain(TOKEN);
    expect(await pushFile()).toEqual({
      version: 1,
      generation: 1,
      addresses: {
        [device.enrollmentId]: { provider: "apns", ...REGISTER, registeredAt: now().toISOString(), generation: 1 },
      },
    });
    expect(JSON.stringify(registry.read())).toBe(registryBefore);
    expect(JSON.stringify(h.credentials.list())).toBe(credentialsBefore);
    // Audited as a mutation of that enrollment's caller, with no token anywhere in the log.
    const audit = h.audit.records.filter((r) => r.operation === "mobile.pushRegister");
    expect(audit).toMatchObject([{ outcome: "succeeded", actor: { credential: device.credentialId } }]);
    expect(JSON.stringify(h.audit.records)).not.toContain(TOKEN);

    expect((await h.rpc(device.token, "mobile.pushUnregister", {})).body).toMatchObject({
      ok: true,
      result: { unregistered: true },
    });
    expect((await h.rpc(device.token, "mobile.pushUnregister", {})).body).toMatchObject({
      ok: true,
      result: { unregistered: false },
    });
    // The generation high-water mark outlives the address, so a later registration is newer.
    expect(await pushFile()).toEqual({ version: 1, generation: 1, addresses: {} });
  });

  it("refuses bad parameters with the fixed error and never echoes them", async () => {
    const device = await enroll();
    for (const params of [
      UNPARSEABLE,
      {},
      { ...REGISTER, token: "not-hex" },
      { ...REGISTER, environment: "staging" },
      { ...REGISTER, topic: "no dots" },
      { ...REGISTER, enrollmentId: "enrollment-9999" },
    ]) {
      const reply = await h.rpc(device.token, "mobile.pushRegister", params);
      expect(reply.body.error).toEqual({
        code: "PROTOCOL_MESSAGE",
        message: expect.any(String) as string,
        details: { retryable: false },
      });
      expect(JSON.stringify(reply.body)).not.toContain("not-hex");
    }
    expect((await h.rpc(device.token, "mobile.pushUnregister", UNPARSEABLE)).body.error).toMatchObject({
      code: "PROTOCOL_MESSAGE",
    });
  });

  it("store an FCM address the same way, and rotate it without touching any authority (#1848)", async () => {
    const device = await enroll();
    const registryBefore = JSON.stringify(registry.read());
    const credentialsBefore = JSON.stringify(h.credentials.list());
    const registered = await h.rpc(device.token, "mobile.pushRegister", FCM_REGISTER);
    expect(registered.body).toMatchObject({ ok: true, result: { registered: true } });
    expect(JSON.stringify(registered.body)).not.toContain(FCM_TOKEN);
    expect(await pushFile()).toEqual({
      version: 1,
      generation: 1,
      addresses: { [device.enrollmentId]: { ...FCM_REGISTER, registeredAt: now().toISOString(), generation: 1 } },
    });
    // Rotation: a new token replaces the old one, for this enrollment only, and nothing else moves.
    const rotated = `${FCM_TOKEN.slice(0, -4)}ZZZZ`;
    expect((await h.rpc(device.token, "mobile.pushRegister", { ...FCM_REGISTER, token: rotated })).body.ok).toBe(true);
    // Switching to APNs replaces it as well: one address per enrollment, of either kind.
    expect((await h.rpc(device.token, "mobile.pushRegister", REGISTER)).body.ok).toBe(true);
    expect((await h.rpc(device.token, "mobile.pushRegister", { ...FCM_REGISTER, token: rotated })).body.ok).toBe(true);
    expect(await pushFile()).toEqual({
      version: 1,
      generation: 4,
      addresses: {
        [device.enrollmentId]: { ...FCM_REGISTER, token: rotated, registeredAt: now().toISOString(), generation: 4 },
      },
    });
    expect(JSON.stringify(registry.read())).toBe(registryBefore);
    expect(JSON.stringify(h.credentials.list())).toBe(credentialsBefore);
    expect(JSON.stringify(h.audit.records)).not.toContain(FCM_TOKEN);
    expect(JSON.stringify(h.audit.records)).not.toContain(rotated);

    // Revoked: the address goes, and no token, old or new, registers it again.
    const admin = (
      await h.credentials.issue({
        principal: "owner",
        permissions: [...PRESETS.owner.permissions, "devices.manage"],
        scope: PRESETS.owner.scope,
      })
    ).token;
    expect((await h.rpc(admin, "devices.revoke", { enrollmentId: device.enrollmentId })).body.ok).toBe(true);
    expect(await pushFile()).toEqual({ version: 1, generation: 4, addresses: {} });
    for (const token of [FCM_TOKEN, rotated])
      expect((await h.rpc(device.token, "mobile.pushRegister", { ...FCM_REGISTER, token })).body.ok).toBe(false);
    expect(await pushFile()).toEqual({ version: 1, generation: 4, addresses: {} });
    expect(registry.read().devices.find((d) => d.enrollmentId === device.enrollmentId)?.revokedAt).toBeDefined();
  });

  it("refuse an FCM address that is not exactly one (#1848)", async () => {
    const device = await enroll();
    for (const params of [
      { ...FCM_REGISTER, token: "short:APA91b" },
      { ...FCM_REGISTER, token: `${FCM_TOKEN}/../x` },
      { ...FCM_REGISTER, token: `${FCM_TOKEN} ` },
      { ...FCM_REGISTER, token: `${FCM_TOKEN}"` },
      { ...FCM_REGISTER, token: "a".repeat(1025) },
      { ...FCM_REGISTER, environment: "production" },
      { ...FCM_REGISTER, topic: "com.example-orrery.app" },
      { ...FCM_REGISTER, topic: "single" },
      { ...FCM_REGISTER, provider: "unifiedpush" },
      { provider: "fcm", token: FCM_TOKEN },
      { ...REGISTER, provider: "fcm" },
      { ...FCM_REGISTER, provider: "apns" },
    ]) {
      const reply = await h.rpc(device.token, "mobile.pushRegister", params);
      expect(reply.body.error).toEqual({
        code: "PROTOCOL_MESSAGE",
        message: expect.any(String) as string,
        details: { retryable: false },
      });
      expect(JSON.stringify(reply.body)).not.toContain(FCM_TOKEN);
    }
    await expect(readFile(join(dir, "device-push.json"), "utf8")).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("refuses a revoked device, and a credential that is not a device's", async () => {
    const device = await enroll();
    await h.credentials.revoke(device.credentialId);
    expect((await h.rpc(device.token, "mobile.pushRegister", REGISTER)).body.error).toMatchObject({
      code: "AUTH_INVALID",
    });
    const unenrolled = await enroll();
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === unenrolled.enrollmentId)!.revokedAt = new Date().toISOString();
    });
    expect((await h.rpc(unenrolled.token, "mobile.pushRegister", REGISTER)).body.error).toMatchObject({
      code: "AUTH_FORBIDDEN",
    });
    expect((await h.rpc(h.tokens.owner, "mobile.pushRegister", REGISTER)).body.error).toMatchObject({
      code: "AUTH_FORBIDDEN",
    });
    await expect(readFile(join(dir, "device-push.json"), "utf8")).rejects.toMatchObject({ code: "ENOENT" });
  });
  it("keeps the address across mobile.renew, which only the renewed credential can then change", async () => {
    // The address belongs to the enrollment, not the credential (#475 with #472's renewal).
    const phone = testPhone();
    const device = await enroll(phone.deviceKey);
    expect((await h.rpc(device.token, "mobile.pushRegister", REGISTER)).body).toMatchObject({ ok: true });
    const stored = await pushFile();

    const challenge = (await h.rpc(device.token, "mobile.renew", {})).body;
    const { nonce } = (challenge.result as Extract<MobileRenewResult, { state: "challenge" }>).challenge;
    const message = mobileRenewProofMessage({
      enrollmentId: device.enrollmentId,
      workspaceId: WORKSPACE,
      credentialId: device.credentialId,
      nonce,
    });
    const proof = sign("sha256", Buffer.from(message, "utf8"), phone.privateKey).toString("base64");
    const renewed = (await h.rpc(device.token, "mobile.renew", { proof })).body;
    expect(renewed).toMatchObject({ ok: true, result: { state: "renewed" } });
    const { credential } = renewed.result as Extract<MobileRenewResult, { state: "renewed" }>;

    expect(await pushFile()).toEqual(stored);
    expect((await h.rpc(device.token, "mobile.pushUnregister", {})).body.error).toMatchObject({
      code: "AUTH_INVALID",
    });
    expect(await pushFile()).toEqual(stored);
    expect((await h.rpc(credential.token, "mobile.pushUnregister", {})).body).toMatchObject({
      ok: true,
      result: { unregistered: true },
    });
  });
});

describe("the outbox in the daemon", () => {
  for (const [name, register, token, health] of [
    ["APNs", REGISTER, TOKEN, { provider: "apns", environment: "sandbox", acceptedBy: "apns" }],
    ["FCM", FCM_REGISTER, FCM_TOKEN, { provider: "fcm", acceptedBy: "fcm" }],
  ] as const)
    it(`alerts an ${name} address from what really waits, reports health, and sends no planted secret`, async () => {
      const CANARY = {
        variable: "CANARY-VAR-91bc",
        prompt: "CANARY-PROMPT-7f3a",
        option: "CANARY-OPTION-d9e0",
        path: "/home/CANARY-PATH-c4d2/project",
        host: "CANARY-HOST-88e1.internal.invalid",
        error: "CANARY-ERROR-6b7c",
      };
      const device = await enroll();
      expect((await h.rpc(device.token, "mobile.pushRegister", register)).body.ok).toBe(true);
      h.clock.advance(1_000);
      const started = await h.orchestrator.startAndRun({
        workflowId: "secret",
        vars: { apiKey: CANARY.variable, prompt: CANARY.prompt },
      });
      const aliceGate = (await h.orchestrator.pendingInputs(h.runs.alice))[0]!;
      await h.append({
        type: "human.requested",
        runId: h.runs.alice,
        payload: {
          stepRunId: aliceGate.stepRunId,
          requestId: "ask-canary-open",
          kind: "decision",
          question: CANARY.prompt,
          options: [{ id: CANARY.option, label: CANARY.option }],
          context: { path: CANARY.path, host: CANARY.host },
        },
      });
      const failed = (await h.orchestrator.startAndRun({ workflowId: "other", vars: { secret: CANARY.variable } })).run
        .id;
      await h.append({
        type: "run.failed",
        runId: failed,
        payload: { error: { code: "INTERNAL", message: CANARY.error } },
      });
      const logs = JSON.stringify([
        await h.stores.events.read(started.run.id),
        await h.stores.events.read(h.runs.alice),
      ]);
      expect(logs).toContain(CANARY.prompt);

      const outbox = h.daemon.mobileOutbox!;
      expect(outbox).toBeDefined();
      // The failure is alerted at once; the gates only after a minute.
      await outbox.reconcile();
      expect(provider.sent).toHaveLength(1);
      expect(outbox.journal().entries.map((e) => [e.tier, e.state])).toEqual([["failure", "sent"]]);
      h.clock.advance(GATE_ALERT_DELAY_MS);
      await outbox.reconcile();
      await outbox.reconcile();
      expect(provider.sent).toHaveLength(2);
      const waiting = ((await h.rpc(device.token, "mobile.attention", {})).body.result as { data: { waiting: number } })
        .data.waiting;
      expect(waiting).toBeGreaterThan(0);
      expect(provider.sent[1]!.request.badge).toBe(waiting);
      for (const sent of provider.sent) {
        expect(MobilePushPayloadSchema.parse(sent.payload)).toEqual(sent.payload);
        expect(sent.request.address.provider).toBe(register === FCM_REGISTER ? "fcm" : "apns");
        if (register === FCM_REGISTER) expect(MobilePushFcmDataSchema.parse(sent.fcmData)).toEqual(sent.fcmData);
        const wire = JSON.stringify(sent);
        for (const secret of Object.values(CANARY)) expect(wire).not.toContain(secret);
        for (const id of [started.run.id, failed, h.runs.alice, "ask-canary-open", "secret", "gated", "other"])
          expect(wire).not.toContain(id);
      }

      const admin = (
        await h.credentials.issue({
          principal: "owner",
          permissions: [...PRESETS.owner.permissions, "devices.manage"],
          scope: PRESETS.owner.scope,
        })
      ).token;
      const listed = (await h.rpc(admin, "devices.list", {})).body.result as DevicesListResult;
      expect(listed.devices.find((d) => d.enrollmentId === device.enrollmentId)?.push).toEqual({
        registered: true,
        ...health,
        lastAcceptedAt: now().toISOString(),
      });
      expect(JSON.stringify(listed)).not.toContain(token);

      // Revoked: the address goes with it, and nothing more is sent.
      expect((await h.rpc(admin, "devices.revoke", { enrollmentId: device.enrollmentId })).body.ok).toBe(true);
      expect(await pushFile()).toEqual({ version: 1, generation: 1, addresses: {} });
      await h.append({
        type: "run.failed",
        runId: (await h.orchestrator.startAndRun({ workflowId: "other" })).run.id,
        payload: { error: { code: "INTERNAL", message: "x" } },
      });
      await outbox.reconcile();
      expect(provider.sent).toHaveLength(2);
      const after = (await h.rpc(admin, "devices.list", {})).body.result as DevicesListResult;
      expect(after.devices.find((d) => d.enrollmentId === device.enrollmentId)?.push).toMatchObject({
        registered: false,
      });
    });
});
