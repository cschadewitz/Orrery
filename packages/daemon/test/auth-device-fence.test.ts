/**
 * The audience fence (#472): a device credential may call the methods in `MOBILE_OPERATIONS`
 * and nothing else. Walked over every entry of the operation inventory, on `/rpc`, on `/socket`
 * and on the tailnet ingress listener, with parameters that would fail validation, so each
 * denial is seen to come before the parameters are read. Then pairing end to end over `/rpc`,
 * and revocation closing a device's open socket.
 */
import { request } from "node:http";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import WebSocket from "ws";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  DEVICE_METHODS,
  DEVICE_PAIRING_METHODS,
  MOBILE_FILE_METHODS,
  MOBILE_METHODS,
  MOBILE_PUSH_METHODS,
  type DevicesListResult,
  type DevicesPairStatusResult,
  type PairingPayload,
} from "@orrery/protocol";
import {
  DeviceRegistry,
  MOBILE_OPERATIONS,
  MOBILE_PERMISSIONS,
  OPERATIONS,
  PRESETS,
  type MobilePermission,
} from "../src/auth/index.js";
import { testPhone } from "./device-fixture.js";
import { harness, type Harness } from "./security-harness.js";

const linux = process.platform === "linux";
const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const ENDPOINT = "https://daemon.example.test";
/** Parameters no method's schema accepts: a denial that mentions them was decided too late. */
const UNPARSEABLE = { __fence: ["not", "a", "valid", "param"], runId: 7 };

interface Reply {
  ok: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: unknown };
}

let dir: string;
let h: Harness;
let registry: DeviceRegistry;
let admin: string;
/** An owner without device administration, whatever the flags: the preset as it stood before #472. */
let plainOwner: string;
const sockets: WebSocket[] = [];

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-device-fence-"));
  registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  h = await harness({ revalidateMs: 25 }, undefined, {
    workspaceId: WORKSPACE,
    devicesSource: { registry, pushFile: join(dir, "device-push.json") },
    ...(linux ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
  });
  // An owner as `orrery serve` issues it with the flag on: the preset plus device administration.
  admin = (
    await h.credentials.issue({
      principal: "owner",
      permissions: [...PRESETS.owner.permissions, "devices.manage"],
      scope: PRESETS.owner.scope,
    })
  ).token;
  // Not `h.tokens.owner`: with `mobile-companion` on (ORRERY_EXPERIMENTAL or the owner's opt-in) the owner preset
  // itself carries `devices.manage`, so the plain owner is issued from the bare preset list.
  plainOwner = (
    await h.credentials.issue({
      principal: "owner",
      permissions: [...PRESETS.owner.permissions],
      scope: PRESETS.owner.scope,
    })
  ).token;
});
afterEach(async () => {
  for (const ws of sockets.splice(0)) ws.close();
  await h.close();
  await rm(dir, { recursive: true, force: true });
});

const device = (mobilePermissions: readonly MobilePermission[], enrollmentId = "sweep-enrollment") =>
  h.credentials.issue({
    principal: "owner",
    scope: { workflows: "*", runs: "all" },
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions,
    ttlMs: 600_000,
  });

const overRpc = async (token: string, method: string, params: unknown): Promise<Reply> =>
  (await h.rpc(token, method, params)).body;

function overIngress(token: string, method: string, params: unknown): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const req = request(
      {
        socketPath: h.daemon.ingressSocket!,
        path: "/rpc",
        method: "POST",
        headers: { authorization: `Bearer ${token}`, "x-forwarded-proto": "https" },
      },
      (res) => {
        let text = "";
        res.setEncoding("utf8");
        res.on("data", (chunk: string) => (text += chunk));
        res.on("end", () => resolve(JSON.parse(text) as Reply));
      },
    );
    req.on("error", reject);
    req.end(JSON.stringify({ kind: "request", id: 1, method, params }));
  });
}

async function openSocket(token: string): Promise<{
  ws: WebSocket;
  frames: { kind: string; id?: unknown }[];
  closed: Promise<number>;
  call(method: string, params: unknown): Promise<Reply>;
}> {
  const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
  sockets.push(ws);
  const frames: { kind: string; id?: unknown }[] = [];
  const waiters: (() => void)[] = [];
  ws.on("message", (data: Buffer) => {
    frames.push(JSON.parse(data.toString("utf8")) as { kind: string; id?: unknown });
    for (const wake of waiters.splice(0)) wake();
  });
  const closed = new Promise<number>((resolve) => ws.on("close", (code) => resolve(code)));
  await new Promise<void>((resolve, reject) => {
    ws.on("open", () => resolve());
    ws.on("error", reject);
  });
  let next = 1;
  return {
    ws,
    frames,
    closed,
    call: async (method, params) => {
      const id = next++;
      ws.send(JSON.stringify({ kind: "request", id, method, params }));
      for (;;) {
        const found = frames.find((f) => f.kind === "response" && f.id === id);
        if (found) return found as unknown as Reply;
        await new Promise<void>((resolve) => waiters.push(resolve));
      }
    },
  };
}

/** Everything a denied call could have moved: runs, credentials, the registry, ownership. */
async function journals(): Promise<string> {
  const runs = await h.rpc(h.tokens.owner, "runs.list", {});
  const events = await Promise.all(Object.values(h.runs).map((runId) => h.stores.events.read(runId)));
  return JSON.stringify({
    runs: (runs.body.result as { runs: unknown[] }).runs,
    events: events.map((log) => log.length),
    credentials: h.credentials.list(),
    registry: registry.read(),
  });
}

const forbidden = { ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } };

describe("the mobile operations table", () => {
  it("names only inventoried device-audience methods, and the inventory agrees with it", () => {
    expect(Object.keys(MOBILE_OPERATIONS).sort()).toEqual(
      [...DEVICE_PAIRING_METHODS, ...MOBILE_METHODS, ...MOBILE_FILE_METHODS, ...MOBILE_PUSH_METHODS].sort(),
    );
    for (const method of DEVICE_PAIRING_METHODS) expect(MOBILE_OPERATIONS[method]).toBe("mobile.pair");
    for (const method of [...MOBILE_METHODS, ...MOBILE_FILE_METHODS, ...MOBILE_PUSH_METHODS])
      expect(MOBILE_OPERATIONS[method]).toBe("mobile.read");
    for (const [method, grant] of Object.entries(MOBILE_OPERATIONS)) {
      expect(MOBILE_PERMISSIONS).toContain(grant);
      expect(OPERATIONS[method]).toMatchObject({ permission: null, mobile: grant });
    }
    for (const [method, spec] of Object.entries(OPERATIONS))
      if (spec.mobile !== undefined) expect(MOBILE_OPERATIONS[method]).toBe(spec.mobile);
    for (const method of DEVICE_METHODS) expect(OPERATIONS[method]).toBeDefined();
  });
});

describe("a device credential over every operation", () => {
  const inventory = Object.keys(OPERATIONS).sort();
  const transports: [string, (token: string, method: string, params: unknown) => Promise<Reply>][] = [
    ["/rpc", overRpc],
    ...(linux ? ([["the ingress listener", overIngress]] as typeof transports) : []),
  ];

  it("has an inventory worth walking", () => {
    expect(inventory.length).toBeGreaterThan(100);
    for (const method of ["hello", "subscribe", "agents.ping", "operator.discover", "operator.page", "config.get"])
      expect(inventory).toContain(method);
  });

  for (const [name, call] of transports) {
    it(`is refused every method but the mobile ones on ${name}, before parameters, with nothing changed`, async () => {
      // `mobile.command`, which no method needs yet. What `mobile.read` reaches, and that it
      // changes nothing either, is walked in mobile-facade.test.ts.
      const enrolled = await device(["mobile.command"]);
      const before = await journals();
      const denialsBefore = h.audit.records.filter((r) => r.event === "authz.denied").length;
      for (const method of inventory) {
        expect(await call(enrolled.token, method, UNPARSEABLE), method).toMatchObject(forbidden);
        expect(await call(enrolled.token, method, {}), method).toMatchObject(forbidden);
      }
      // A method nothing answers is refused the same way: no difference to learn from.
      expect(await call(enrolled.token, "no.such.method", {})).toMatchObject(forbidden);
      expect(await journals()).toBe(before);
      const denials = h.audit.records.filter((r) => r.event === "authz.denied").slice(denialsBefore);
      expect(denials).toHaveLength(inventory.length * 2 + 1);
      for (const record of denials) {
        expect(record).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN", actor: { principal: "owner" } });
        expect(record.target).toBeUndefined();
      }
      expect(new Set(denials.map((r) => r.operation))).toEqual(new Set([...inventory, "no.such.method"]));
    });

    it(`lets a pairing credential reach only the pairing methods on ${name}`, async () => {
      const pairing = await device(["mobile.pair"]);
      for (const method of inventory) {
        const reply = await call(pairing.token, method, UNPARSEABLE);
        if (MOBILE_OPERATIONS[method] === "mobile.pair")
          // Past the fence: the refusal is now about the parameters.
          expect(reply, method).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
        else expect(reply, method).toMatchObject(forbidden);
      }
    });
  }

  it("is refused every method on /socket too, including subscribe, and is sent nothing", async () => {
    const enrolled = await device(["mobile.command"]);
    const before = await journals();
    const socket = await openSocket(enrolled.token);
    for (const method of [...inventory, "no.such.method"]) {
      expect(await socket.call(method, UNPARSEABLE), method).toMatchObject(forbidden);
      expect(await socket.call(method, {}), method).toMatchObject(forbidden);
    }
    // Something every subscriber with `runs.read` would be told about.
    await h.append({
      type: "step.scheduled",
      runId: h.runs.alice,
      payload: { stepRunId: "sr-fence", nodeId: "n", nodeType: "agent", attempt: 1 },
    });
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(socket.frames.filter((f) => f.kind !== "response")).toEqual([]);
    expect(JSON.parse(before)).toMatchObject({ credentials: JSON.parse(await journals()).credentials });
  });

  it("refuses the mobile methods to a credential that is not a device's, whatever it holds", async () => {
    for (const token of [admin, plainOwner, h.tokens.viewer, h.tokens.alice])
      for (const method of [
        ...DEVICE_PAIRING_METHODS,
        ...MOBILE_METHODS,
        ...MOBILE_FILE_METHODS,
        ...MOBILE_PUSH_METHODS,
      ]) {
        expect(await overRpc(token, method, {})).toMatchObject(forbidden);
        expect(await overRpc(token, method, UNPARSEABLE)).toMatchObject(forbidden);
      }
    // And device administration to everyone but its holder.
    for (const token of [plainOwner, h.tokens.viewer, h.tokens.alice])
      for (const method of ["devices.list", "devices.pairBegin", "devices.revoke"])
        expect(await overRpc(token, method, {})).toMatchObject(forbidden);
  });

  it("tells hello callers about the device methods only when they may call them", async () => {
    const methodsOf = async (token: string) =>
      (
        (await overRpc(token, "hello", { client: "t", protocol: { major: 2, minor: 0 } })).result as {
          methods: string[];
        }
      ).methods;
    const forAdmin = await methodsOf(admin);
    for (const method of DEVICE_METHODS)
      expect(forAdmin.includes(method)).toBe(!Object.hasOwn(MOBILE_OPERATIONS, method));
    for (const token of [plainOwner, h.tokens.viewer])
      expect((await methodsOf(token)).filter((m) => m.startsWith("devices."))).toEqual([]);
  });
});

describe("pairing over /rpc", () => {
  async function pair() {
    const phone = testPhone();
    const begun = await overRpc(admin, "devices.pairBegin", { label: "Casey's iPhone", endpoint: ENDPOINT });
    expect(begun.ok).toBe(true);
    const payload = (begun.result as { payload: PairingPayload }).payload;
    expect(payload.workspaceId).toBe(WORKSPACE);
    expect((await overRpc(payload.pairingToken, "devices.pairClaim", phone.claim(payload))).ok).toBe(true);
    const listed = (await overRpc(admin, "devices.list", {})).result as DevicesListResult;
    const code = listed.pairings[0]!.device!.code;
    expect((await overRpc(admin, "devices.pairConfirm", { pairingId: payload.pairingId, code })).ok).toBe(true);
    // The pairing token and id alone get a challenge, never a credential.
    const challenged = await overRpc(payload.pairingToken, "devices.pairStatus", { pairingId: payload.pairingId });
    expect(challenged.result).toMatchObject({ state: "confirmed" });
    expect(JSON.stringify(challenged.result)).not.toContain("orca1.");
    const status = await overRpc(payload.pairingToken, "devices.pairStatus", {
      pairingId: payload.pairingId,
      proof: phone.answer(challenged.result as DevicesPairStatusResult, WORKSPACE),
    });
    const credential = (status.result as { credential: { token: string; enrollmentId: string } }).credential;
    return { payload, credential };
  }

  it("pairs a phone, refuses the spent pairing token, and audits without a token", async () => {
    const { payload, credential } = await pair();
    expect(credential.token).toMatch(/^orca1\./);
    // The pairing token is spent: the transport refuses it outright.
    const again = await h.rpc(payload.pairingToken, "devices.pairStatus", { pairingId: payload.pairingId });
    expect(again.status).toBe(401);
    expect(again.body.error).toMatchObject({ code: "AUTH_INVALID" });
    // The new device credential authenticates, and is still fenced from everything that is not
    // a mobile read (this daemon has no read sources, so it answers none of those either).
    expect(await overRpc(credential.token, "hello", {})).toMatchObject(forbidden);
    expect(await overRpc(credential.token, "devices.pairStatus", { pairingId: payload.pairingId })).toMatchObject(
      forbidden,
    );
    expect(await overRpc(credential.token, "devices.list", {})).toMatchObject(forbidden);
    const log = JSON.stringify(h.audit.records);
    expect(log).not.toContain(payload.pairingToken);
    expect(log).not.toContain(credential.token);
    expect(h.audit.records.filter((r) => r.operation === "devices.pairConfirm")).toMatchObject([
      { outcome: "succeeded", target: { pairingId: payload.pairingId } },
    ]);
    expect(h.audit.records.some((r) => r.operation === "devices.pairBegin" && r.outcome === "succeeded")).toBe(true);
  });

  it("delivers no credential over the wire to a caller without the confirmed key", async () => {
    const phone = testPhone();
    const thief = testPhone();
    const begun = await overRpc(admin, "devices.pairBegin", { label: "phone", endpoint: ENDPOINT });
    const payload = (begun.result as { payload: PairingPayload }).payload;
    await overRpc(payload.pairingToken, "devices.pairClaim", phone.claim(payload));
    const code = ((await overRpc(admin, "devices.list", {})).result as DevicesListResult).pairings[0]!.device!.code;
    await overRpc(admin, "devices.pairConfirm", { pairingId: payload.pairingId, code });
    const status = async (proof?: string) =>
      overRpc(payload.pairingToken, "devices.pairStatus", {
        pairingId: payload.pairingId,
        ...(proof ? { proof } : {}),
      });
    const refusal = { ok: false, error: { code: "DEVICE_PAIRING", details: { reason: "refused" } } };
    for (let i = 0; i < 2; i++) {
      const challenged = await status();
      expect(challenged.result).toMatchObject({ state: "confirmed" });
      expect(await status(thief.answer(challenged.result as DevicesPairStatusResult, WORKSPACE))).toMatchObject(
        refusal,
      );
    }
    const listed = (await overRpc(admin, "devices.list", {})).result as DevicesListResult;
    expect(listed.devices).toEqual([]);
    expect(h.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read"))).toEqual([]);
    expect(JSON.stringify(h.audit.records)).not.toContain("credential-delivered");
  });

  it("refuses a reused claim over the wire and voids the pairing", async () => {
    const begun = await overRpc(admin, "devices.pairBegin", { label: "phone", endpoint: ENDPOINT });
    const payload = (begun.result as { payload: PairingPayload }).payload;
    expect((await overRpc(payload.pairingToken, "devices.pairClaim", testPhone().claim(payload))).ok).toBe(true);
    expect(await overRpc(payload.pairingToken, "devices.pairClaim", testPhone().claim(payload))).toMatchObject({
      ok: false,
      error: { code: "DEVICE_PAIRING", details: { reason: "refused" } },
    });
    expect((await h.rpc(payload.pairingToken, "devices.pairStatus", { pairingId: payload.pairingId })).status).toBe(
      401,
    );
    expect(((await overRpc(admin, "devices.list", {})).result as DevicesListResult).pairings).toEqual([]);
  });

  it("stops serving an owner whose credential was revoked", async () => {
    const issued = await h.credentials.issue({
      principal: "owner",
      permissions: [...PRESETS.owner.permissions, "devices.manage"],
      scope: PRESETS.owner.scope,
    });
    expect((await overRpc(issued.token, "devices.list", {})).ok).toBe(true);
    await h.credentials.revoke(issued.credential.id);
    expect((await h.rpc(issued.token, "devices.list", {})).status).toBe(401);
  });

  it("closes a revoked device's open socket, and refuses its token afterwards", async () => {
    const { credential } = await pair();
    const socket = await openSocket(credential.token);
    const other = await pair();
    const kept = await openSocket(other.credential.token);
    expect(await overRpc(admin, "devices.revoke", { enrollmentId: credential.enrollmentId })).toMatchObject({
      ok: true,
      result: { kind: "device", revoked: true },
    });
    expect(await socket.closed).toBe(4401);
    expect(h.audit.records.find((r) => r.event === "connection.closed")).toMatchObject({ reason: "revoked" });
    expect((await h.rpc(credential.token, "hello", {})).status).toBe(401);
    await expect(openSocket(credential.token)).rejects.toThrow();
    // The other device is untouched.
    expect(kept.ws.readyState).toBe(WebSocket.OPEN);
    const { devices } = (await overRpc(admin, "devices.list", {})).result as DevicesListResult;
    expect(devices.map((d) => d.state).sort()).toEqual(["active", "revoked"]);
  });
});

describe("a daemon without a devices source", () => {
  it("answers the device methods as it answers any method it does not have", async () => {
    const plain = await harness();
    try {
      const owner = await plain.credentials.issue({
        principal: "owner",
        permissions: [...PRESETS.owner.permissions, "devices.manage"],
        scope: PRESETS.owner.scope,
      });
      const hello = await plain.rpc(owner.token, "hello", { client: "t", protocol: { major: 2, minor: 0 } });
      expect((hello.body.result as { methods: string[] }).methods.filter((m) => m.startsWith("devices."))).toEqual([]);
      expect((await plain.rpc(owner.token, "devices.list", {})).body.error).toMatchObject({ code: "PROTOCOL_METHOD" });
      // The fence does not depend on the methods being there.
      const stray = await plain.credentials.issue({
        principal: "owner",
        scope: { workflows: "*", runs: "all" },
        device: { enrollmentId: "stray-enrollment", audience: "mobile" },
        mobilePermissions: ["mobile.read"],
        ttlMs: 60_000,
      });
      for (const method of ["hello", "runs.list", "devices.pairClaim", "devices.list"])
        expect((await plain.rpc(stray.token, method, {})).body).toMatchObject(forbidden);
      // A mobile read it holds the grant for is past the fence, and nothing answers it here.
      expect((await plain.rpc(stray.token, "mobile.session", {})).body.error).toMatchObject({
        code: "PROTOCOL_METHOD",
      });
    } finally {
      await plain.close();
    }
  });
});
