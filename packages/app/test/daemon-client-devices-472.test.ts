/**
 * The desktop's `devices.*` calls on `DaemonClient` (#472, flag `mobile-companion`). At the
 * client's `call` seam: each method names its protocol method, sends exactly the params it was
 * given (checked against the protocol's params schema), and parses the answer against the result
 * schema, so a pairing whose payload names a plain-http address, or a list that is not a list, is
 * refused here rather than handed to the renderer's QR code. Over HTTP to an in-process daemon: a
 * credential without `devices.manage` (no preset grants it implicitly) arrives as a
 * `DaemonClientError` with `AUTH_FORBIDDEN`, which is what the section's "ask the owner" state reads.
 */
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  DEVICES_LIST_METHOD,
  DEVICES_PAIR_BEGIN_METHOD,
  DEVICES_PAIR_CONFIRM_METHOD,
  DEVICES_RENAME_METHOD,
  DEVICES_REVOKE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DevicesListParamsSchema,
  DevicesPairBeginParamsSchema,
  DevicesPairConfirmParamsSchema,
  DevicesRenameParamsSchema,
  DevicesRevokeParamsSchema,
  DevicesSetPolicyParamsSchema,
  HELLO_METHOD,
  type DeviceView,
} from "@orrery/protocol";
import type { z } from "zod";
import { CredentialStore, OwnershipStore, hello, startDaemon, type DaemonHandle } from "@orrery/daemon";
import { DaemonClient, DaemonClientError } from "../src/client/daemon-client.js";

const AS_OF = "2026-12-10T10:00:00.000Z";
const EXPIRES = "2026-12-10T10:10:00.000Z";
const WORKSPACE = "00000000-0000-4000-8000-000000000000";

const device: DeviceView = {
  enrollmentId: "enr_phone_0001",
  principal: "casey",
  credentialId: "cred_0001",
  label: "Casey's phone",
  platform: "ios",
  appVersion: "1.0.0",
  deviceKeyFingerprint: `sha256:${"ab".repeat(32)}`,
  scope: { workflows: "*", runs: "all" },
  policy: { mode: "read-only" },
  policyRevision: "r1",
  state: "active",
  createdAt: "2026-12-01T10:00:00.000Z",
  expiresAt: "2026-12-31T10:00:00.000Z",
};

const pairing = {
  pairingId: "pair_0123456789abcdef",
  enrollmentId: "enr_phone_0002",
  payload: {
    v: 1 as const,
    endpoint: "https://box.tail1234.ts.net",
    workspaceId: WORKSPACE,
    pairingId: "pair_0123456789abcdef",
    pairingToken: "pairing-token",
    expiresAt: EXPIRES,
  },
  expiresAt: EXPIRES,
};

describe("#472 the devices methods on DaemonClient", () => {
  const paramsSchemas: Record<string, z.ZodType> = {
    [DEVICES_LIST_METHOD]: DevicesListParamsSchema,
    [DEVICES_PAIR_BEGIN_METHOD]: DevicesPairBeginParamsSchema,
    [DEVICES_PAIR_CONFIRM_METHOD]: DevicesPairConfirmParamsSchema,
    [DEVICES_RENAME_METHOD]: DevicesRenameParamsSchema,
    [DEVICES_REVOKE_METHOD]: DevicesRevokeParamsSchema,
    [DEVICES_SET_POLICY_METHOD]: DevicesSetPolicyParamsSchema,
  };
  const answers: Record<string, (params: Record<string, unknown>) => unknown> = {
    [DEVICES_LIST_METHOD]: () => ({
      devices: [device],
      pairings: [
        {
          pairingId: pairing.pairingId,
          enrollmentId: pairing.enrollmentId,
          label: "Work phone",
          state: "open",
          createdAt: AS_OF,
          expiresAt: EXPIRES,
        },
      ],
      asOf: AS_OF,
    }),
    [DEVICES_PAIR_BEGIN_METHOD]: () => pairing,
    [DEVICES_PAIR_CONFIRM_METHOD]: () => ({
      pairingId: pairing.pairingId,
      enrollmentId: pairing.enrollmentId,
      state: "confirmed",
    }),
    [DEVICES_RENAME_METHOD]: (params) => ({ device: { ...device, label: params.label } }),
    [DEVICES_REVOKE_METHOD]: (params) => ({
      enrollmentId: params.enrollmentId,
      kind: params.enrollmentId === device.enrollmentId ? "device" : "pairing",
      revoked: true,
    }),
    [DEVICES_SET_POLICY_METHOD]: (params) => ({ device: { ...device, policy: params.policy, policyRevision: "r2" } }),
  };

  const seam = () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const seen: { method: string; params: unknown }[] = [];
    vi.spyOn(client, "call").mockImplementation(
      (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => {
          // The daemon would refuse params its schema does not take; prove the client never sends any.
          paramsSchemas[method]!.parse(params);
          const answer = answers[method]!(params as Record<string, unknown>);
          return schema ? schema.parse(answer) : answer;
        });
      },
    );
    return { client, seen };
  };

  it("pairs, lists, confirms, renames, revokes and sets a policy, sending each call's params as given", async () => {
    const { client, seen } = seam();
    const begun = await client.devicesPairBegin({ label: "Work phone", endpoint: "https://box.tail1234.ts.net" });
    expect(begun.payload.pairingToken).toBe("pairing-token");
    expect(begun.enrollmentId).toBe("enr_phone_0002");

    const listed = await client.devicesList();
    expect(listed.devices.map((entry) => entry.label)).toEqual(["Casey's phone"]);
    expect(listed.pairings.map((entry) => entry.state)).toEqual(["open"]);

    expect(await client.devicesPairConfirm({ pairingId: pairing.pairingId, code: "042917" })).toEqual({
      pairingId: pairing.pairingId,
      enrollmentId: pairing.enrollmentId,
      state: "confirmed",
    });
    expect((await client.devicesRename({ enrollmentId: device.enrollmentId, label: "Old phone" })).device.label).toBe(
      "Old phone",
    );
    // One method revokes an enrolled device and cancels a pairing that has not finished.
    expect(await client.devicesRevoke({ enrollmentId: device.enrollmentId })).toEqual({
      enrollmentId: device.enrollmentId,
      kind: "device",
      revoked: true,
    });
    expect((await client.devicesRevoke({ enrollmentId: pairing.enrollmentId })).kind).toBe("pairing");
    // #476: the owner allows commands; the answer is the device as the daemon now holds it.
    const allowed = await client.devicesSetPolicy({
      enrollmentId: device.enrollmentId,
      policy: { mode: "commands", artifactBodies: "none" },
    });
    expect(allowed.device.policy.mode).toBe("commands");
    expect(allowed.device.policyRevision).toBe("r2");

    expect(seen).toEqual([
      {
        method: DEVICES_PAIR_BEGIN_METHOD,
        params: { label: "Work phone", endpoint: "https://box.tail1234.ts.net" },
      },
      { method: DEVICES_LIST_METHOD, params: {} },
      { method: DEVICES_PAIR_CONFIRM_METHOD, params: { pairingId: pairing.pairingId, code: "042917" } },
      { method: DEVICES_RENAME_METHOD, params: { enrollmentId: device.enrollmentId, label: "Old phone" } },
      { method: DEVICES_REVOKE_METHOD, params: { enrollmentId: device.enrollmentId } },
      { method: DEVICES_REVOKE_METHOD, params: { enrollmentId: pairing.enrollmentId } },
      {
        method: DEVICES_SET_POLICY_METHOD,
        params: { enrollmentId: device.enrollmentId, policy: { mode: "commands", artifactBodies: "none" } },
      },
    ]);
  });

  it("refuses a pairing whose payload the phone could not safely scan, and a malformed list", async () => {
    const { client } = seam();
    // A plain-http, non-loopback endpoint would carry the bearer token in the clear.
    answers[DEVICES_PAIR_BEGIN_METHOD] = () => ({
      ...pairing,
      payload: { ...pairing.payload, endpoint: "http://box.tail1234.ts.net" },
    });
    await expect(
      client.devicesPairBegin({ label: "Work phone", endpoint: "https://box.tail1234.ts.net" }),
    ).rejects.toThrow();
    // So would a payload that lost its token.
    answers[DEVICES_PAIR_BEGIN_METHOD] = () => ({ ...pairing, payload: { ...pairing.payload, pairingToken: "" } });
    await expect(
      client.devicesPairBegin({ label: "Work phone", endpoint: "https://box.tail1234.ts.net" }),
    ).rejects.toThrow();
    answers[DEVICES_LIST_METHOD] = () => ({ devices: "none", pairings: [], asOf: AS_OF });
    await expect(client.devicesList()).rejects.toThrow();
    // A revoke that does not say what it revoked is not taken as done.
    answers[DEVICES_REVOKE_METHOD] = () => ({ enrollmentId: device.enrollmentId, revoked: true });
    await expect(client.devicesRevoke({ enrollmentId: device.enrollmentId })).rejects.toThrow();
    // Nor a policy change that does not answer with the device.
    answers[DEVICES_SET_POLICY_METHOD] = () => ({ policy: { mode: "commands" } });
    await expect(
      client.devicesSetPolicy({ enrollmentId: device.enrollmentId, policy: { mode: "commands" } }),
    ).rejects.toThrow();
  });
});

describe("#472 the devices methods against a daemon whose credential lacks devices.manage", () => {
  let d: DaemonHandle;
  let reached = 0;
  let token = "";
  beforeAll(async () => {
    // A real token credential without `devices.manage`. Not the loopback mode: its principal is
    // the owner preset, which carries `devices.manage` whenever `mobile-companion` is on.
    const credentials = new CredentialStore();
    token = (await credentials.issue({ principal: "operator", preset: "operator" })).token;
    d = await startDaemon({
      orreryVersion: "0.1.0-test",
      capabilities: ["runs.read"],
      auth: {
        mode: "token",
        credentials,
        ownership: new OwnershipStore(),
        resolver: {
          run: async () => undefined,
          inputRun: async () => undefined,
          artifactRun: async () => undefined,
          claimRun: async () => undefined,
          workflowExists: () => false,
        },
      },
      methods: {
        [HELLO_METHOD]: hello,
        [DEVICES_LIST_METHOD]: {
          params: DevicesListParamsSchema,
          handle: () => (reached++, { devices: [], pairings: [], asOf: AS_OF }),
        },
        [DEVICES_PAIR_BEGIN_METHOD]: { params: DevicesPairBeginParamsSchema, handle: () => (reached++, pairing) },
      },
    });
  });
  afterAll(async () => {
    await d.close();
  });

  it("surfaces the refusal as a DaemonClientError with AUTH_FORBIDDEN, before any handler runs", async () => {
    const client = new DaemonClient(d.url, fetch, {
      requireAuthentication: true,
      auth: { read: () => token, refresh: () => false },
    });
    for (const call of [
      () => client.devicesList(),
      () => client.devicesPairBegin({ label: "Work phone", endpoint: "https://box.tail1234.ts.net" }),
    ]) {
      const refused: unknown = await call().catch((e: unknown) => e);
      expect(refused).toBeInstanceOf(DaemonClientError);
      expect((refused as DaemonClientError).error.code).toBe("AUTH_FORBIDDEN");
    }
    expect(reached).toBe(0);
  });
});
