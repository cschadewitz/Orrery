/** `orrery devices list|revoke` (#472): the inventory and revocation on the auth directory itself. */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { generateKeyPairSync, sign } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setProcessOptIns } from "@orrery/core";
import {
  DEVICES_FILE,
  DEVICE_PUSH_FILE,
  DeviceRegistry,
  DevicesModel,
  openAuthDirectory,
  pairingCode,
} from "@orrery/daemon";
import { pairingDeliveryProofMessage, pairingProofMessage } from "@orrery/protocol";
import { devicesCommand } from "../src/commands/devices.js";
import { commands, type CommandContext } from "../src/commands/index.js";

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const saved = process.env.ORRERY_EXPERIMENTAL;
let dir: string;

beforeEach(async () => {
  process.env.ORRERY_EXPERIMENTAL = "mobile-companion";
  dir = await mkdtemp(join(tmpdir(), "orrery-devices-cli-"));
  await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
});
afterEach(async () => {
  setProcessOptIns({});
  if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
  else process.env.ORRERY_EXPERIMENTAL = saved;
  await rm(dir, { recursive: true, force: true });
});

async function run(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const code = await devicesCommand({ cwd: dir, flags, positionals, out: (line) => out.push(line), err: () => {} });
  return { code, out };
}

/** Pair a phone the way the daemon would, on the same auth directory. */
async function pair(label: string) {
  const auth = openAuthDirectory(join(dir, "auth"));
  const model = new DevicesModel({
    registry: new DeviceRegistry({ file: join(auth.dir, DEVICES_FILE) }),
    credentials: auth.credentials,
    workspaceId: WORKSPACE,
  });
  const owner = { principalId: "local-owner", recheck: () => undefined };
  const { payload } = await model.pairBegin({ label, endpoint: "https://daemon.example.test" }, owner);
  const pairing = auth.credentials.authenticate(payload.pairingToken);
  if (!pairing.ok) throw new Error("expected the pairing token to authenticate");
  const phone = { credentialId: pairing.principal.credentialId!, recheck: () => undefined };
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const der = publicKey.export({ format: "der", type: "spki" });
  await model.pairClaim(
    {
      pairingId: payload.pairingId,
      workspaceId: WORKSPACE,
      deviceKey: der.toString("base64"),
      deviceName: label,
      platform: "ios",
      appVersion: "1.0.0",
      proof: sign("sha256", Buffer.from(pairingProofMessage(payload)), privateKey).toString("base64"),
    },
    phone,
  );
  await model.pairConfirm({ pairingId: payload.pairingId, code: pairingCode(der, payload.pairingId) }, owner);
  const challenged = await model.pairStatus({ pairingId: payload.pairingId }, phone);
  if (challenged.state !== "confirmed") throw new Error("expected a delivery challenge");
  const delivery = pairingDeliveryProofMessage({
    pairingId: payload.pairingId,
    enrollmentId: challenged.enrollmentId,
    workspaceId: WORKSPACE,
    nonce: challenged.challenge.nonce,
  });
  const status = await model.pairStatus(
    { pairingId: payload.pairingId, proof: sign("sha256", Buffer.from(delivery), privateKey).toString("base64") },
    phone,
  );
  if (status.state !== "paired") throw new Error("expected the credential");
  return { ...status.credential, model, owner };
}

describe("orrery devices", () => {
  it("is registered, and refuses to list with the flag off", async () => {
    expect(commands.devices?.help).toContain("mobile-companion");
    delete process.env.ORRERY_EXPERIMENTAL;
    await expect(run(["list"])).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: /experimental: \{ mobile-companion: true \}/,
    });
    // The incubating switch no longer reaches it.
    process.env.ORRERY_INCUBATING = "all";
    try {
      await expect(run(["list"])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    } finally {
      delete process.env.ORRERY_INCUBATING;
    }
    await expect(run([])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(run(["pair"])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  it("is on where the workspace's configuration opts in, with no environment switch", async () => {
    delete process.env.ORRERY_EXPERIMENTAL;
    const file = join(dir, "orrery.config.yaml");
    await writeFile(file, `${await readFile(file, "utf8")}experimental: { mobile-companion: true }\n`, "utf8");
    expect((await run(["list"])).out).toEqual(["no devices paired"]);
  });

  it("revokes a device and cancels a pairing with the flag off", async () => {
    const device = await pair("Lost phone");
    const begun = await device.model.pairBegin(
      { label: "Tablet", endpoint: "https://daemon.example.test" },
      device.owner,
    );
    const auth = openAuthDirectory(join(dir, "auth"));
    delete process.env.ORRERY_EXPERIMENTAL;
    expect((await run(["revoke", device.enrollmentId])).out).toEqual([`revoked ${device.enrollmentId}`]);
    expect(auth.credentials.authenticate(device.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect((await run(["revoke", begun.enrollmentId])).out).toEqual([`cancelled pairing ${begun.enrollmentId}`]);
    expect(auth.credentials.authenticate(begun.payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    await expect(run(["revoke", "no-such-enrollment"])).rejects.toMatchObject({ code: "DEVICE_NOT_FOUND" });
  });

  it("lists nothing, then a paired device and a pairing in progress", async () => {
    expect((await run([])).out).toEqual(["no devices paired"]);
    const device = await pair("Casey's iPhone");
    const begun = await device.model.pairBegin(
      { label: "Tablet", endpoint: "https://daemon.example.test" },
      device.owner,
    );
    const listed = await run(["list"]);
    expect(listed.code).toBe(0);
    expect(listed.out).toHaveLength(2);
    expect(listed.out[0]).toContain(`${device.enrollmentId} active ios 1.0.0 principal=local-owner`);
    expect(listed.out[0]).toContain("label=Casey's iPhone");
    expect(listed.out[1]).toContain(`${begun.enrollmentId} pairing:open`);
    const json = JSON.parse((await run(["list"], { json: true })).out.join("\n")) as {
      devices: { enrollmentId: string }[];
      pairings: unknown[];
    };
    expect(json.devices.map((d) => d.enrollmentId)).toEqual([device.enrollmentId]);
    expect(json.pairings).toHaveLength(1);
    // Never a token, in either form.
    expect(listed.out.join("\n")).not.toContain("orca1.");
    expect(JSON.stringify(json)).not.toContain("orca1.");
  });

  it("revokes a device with no daemon running: credential, registry, push address and audit", async () => {
    const device = await pair("Lost phone");
    const auth = openAuthDirectory(join(dir, "auth"));
    await writeFile(
      join(auth.dir, DEVICE_PUSH_FILE),
      JSON.stringify({ version: 1, addresses: { [device.enrollmentId]: { token: "apns" } } }),
    );
    expect(auth.credentials.authenticate(device.token)).toMatchObject({ ok: true });
    expect((await run(["revoke", device.enrollmentId])).out).toEqual([`revoked ${device.enrollmentId}`]);
    expect(auth.credentials.authenticate(device.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(JSON.parse(await readFile(join(auth.dir, DEVICE_PUSH_FILE), "utf8"))).toEqual({ version: 1, addresses: {} });
    expect((await run(["list"])).out[0]).toContain(`${device.enrollmentId} revoked`);
    const audit = (await readFile(join(auth.dir, "audit.jsonl"), "utf8"))
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l));
    expect(audit).toContainEqual(
      expect.objectContaining({ operation: "devices.revoke", target: { enrollmentId: device.enrollmentId } }),
    );
    expect(JSON.stringify(audit)).not.toContain(device.token);
    expect((await run(["revoke", device.enrollmentId])).out).toEqual([`${device.enrollmentId} was already revoked`]);
  });

  it("cancels a pairing in progress, and refuses ids it cannot place", async () => {
    const device = await pair("phone");
    const begun = await device.model.pairBegin(
      { label: "Tablet", endpoint: "https://daemon.example.test" },
      device.owner,
    );
    const result = await run(["revoke", begun.enrollmentId], { json: true });
    expect(JSON.parse(result.out[0]!)).toEqual({ enrollmentId: begun.enrollmentId, kind: "pairing", revoked: true });
    await expect(run(["revoke", "no-such-enrollment"])).rejects.toMatchObject({ code: "DEVICE_NOT_FOUND" });
    await expect(run(["revoke"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["pair"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["list", "extra"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
