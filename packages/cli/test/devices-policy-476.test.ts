/**
 * `orrery devices policy <enrollmentId> commands|read-only` (#476): through the running daemon's
 * `devices.setMode` (protocol 2.171), which keeps the artifact-body grant it holds then; refused,
 * with nothing sent, by a daemon that has only `devices.setPolicy`; with no daemon answering,
 * `read-only` is applied to the auth directory in one transaction and `commands` refuses. Behind
 * `mobile-companion`.
 */
import { mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { generateKeyPairSync, sign } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { OrreryError, setProcessOptIns } from "@orrery/core";
import { DEVICES_FILE, DeviceRegistry, DevicesModel, openAuthDirectory, pairingCode } from "@orrery/daemon";
import {
  DEVICE_OWNER_METHODS,
  DEVICES_LIST_METHOD,
  DEVICES_SET_MODE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DevicesSetModeParamsSchema,
  DevicesSetPolicyParamsSchema,
  HELLO_METHOD,
  pairingDeliveryProofMessage,
  pairingProofMessage,
} from "@orrery/protocol";
import { DAEMON_NEEDS_UPDATE, devicesCommand } from "../src/commands/devices.js";
import { commands, daemonNamed, type CommandContext } from "../src/commands/index.js";
import type { daemonCall } from "../src/daemon-client.js";

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const URL = "http://127.0.0.1:6722";
const saved = process.env.ORRERY_EXPERIMENTAL;
let dir: string;

beforeEach(async () => {
  process.env.ORRERY_EXPERIMENTAL = "mobile-companion";
  dir = await mkdtemp(join(tmpdir(), "orrery-devices-policy-"));
  await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
});
afterEach(async () => {
  setProcessOptIns({});
  if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
  else process.env.ORRERY_EXPERIMENTAL = saved;
  await rm(dir, { recursive: true, force: true });
});

const owner = { principalId: "local-owner", recheck: () => undefined };

/** The daemon's model on the test's auth directory; `commands` is whether it serves them. */
function daemonModel(served: boolean) {
  const auth = openAuthDirectory(join(dir, "auth"));
  return new DevicesModel({
    registry: new DeviceRegistry({ file: join(auth.dir, DEVICES_FILE) }),
    credentials: auth.credentials,
    workspaceId: WORKSPACE,
    commands: served,
  });
}

/** Pair a phone the way the daemon would, with a confirmation key unless told otherwise. */
async function pair(label: string, withConfirmKey = true) {
  const auth = openAuthDirectory(join(dir, "auth"));
  const model = daemonModel(true);
  const { payload } = await model.pairBegin({ label, endpoint: "https://daemon.example.test" }, owner);
  const pairing = auth.credentials.authenticate(payload.pairingToken);
  if (!pairing.ok) throw new Error("expected the pairing token to authenticate");
  const phone = { credentialId: pairing.principal.credentialId!, recheck: () => undefined };
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const der = publicKey.export({ format: "der", type: "spki" });
  const confirmKey = withConfirmKey
    ? generateKeyPairSync("ec", { namedCurve: "prime256v1" })
        .publicKey.export({ format: "der", type: "spki" })
        .toString("base64")
    : undefined;
  const signed = pairingProofMessage({ ...payload, ...(confirmKey ? { confirmKey } : {}) });
  await model.pairClaim(
    {
      pairingId: payload.pairingId,
      workspaceId: WORKSPACE,
      deviceKey: der.toString("base64"),
      deviceName: label,
      platform: "ios",
      appVersion: "1.2.0",
      proof: sign("sha256", Buffer.from(signed), privateKey).toString("base64"),
      ...(confirmKey ? { confirmKey } : {}),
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
  return status.credential;
}

/**
 * A running daemon at the CLI's RPC seam, refusing the way `daemonCall` reports a refusal.
 * `legacy` is a daemon from before 2.171: it lists and answers `devices.setPolicy` with its
 * full-replacement contract, and has no `devices.setMode`.
 */
function daemon(served: boolean, opts: { legacy?: boolean } = {}) {
  const model = daemonModel(served);
  const seen: { method: string; params: unknown }[] = [];
  const methods = opts.legacy
    ? DEVICE_OWNER_METHODS.filter((m) => m !== DEVICES_SET_MODE_METHOD)
    : DEVICE_OWNER_METHODS;
  const call = (async (_ctx, url, method, params) => {
    expect(url).toBe(URL);
    seen.push({ method, params });
    try {
      if (method === HELLO_METHOD) return { methods: [HELLO_METHOD, ...methods] };
      if (method === DEVICES_LIST_METHOD) return await model.list(owner);
      if (method === DEVICES_SET_POLICY_METHOD)
        return await model.setPolicy(DevicesSetPolicyParamsSchema.parse(params), owner);
      if (method === DEVICES_SET_MODE_METHOD && !opts.legacy)
        return await model.setMode(DevicesSetModeParamsSchema.parse(params), owner);
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      throw new OrreryError("NOT_SUPPORTED", `daemon refused '${method}': ${message}`);
    }
    throw new Error(`unexpected ${method}`);
  }) as typeof daemonCall;
  /** The calls past `hello`. */
  const sent = () => seen.filter((s) => s.method !== HELLO_METHOD);
  return { call, seen, sent, model };
}
/** No daemon answers. */
const offline = (async () => undefined) as typeof daemonCall;

async function run(
  positionals: string[],
  call: typeof daemonCall,
  flags: CommandContext["flags"] = {},
  target: { url?: string; explicit?: boolean } = {},
) {
  const out: string[] = [];
  const code = await devicesCommand(
    { cwd: dir, flags, positionals, out: (line) => out.push(line), err: () => {} },
    target.url ?? URL,
    call,
    { explicit: target.explicit ?? false },
  );
  return { code, out };
}

/** Every file in the auth directory with its bytes and mtime, to show nothing was written. */
async function authSnapshot() {
  const authDir = join(dir, "auth");
  const files: Record<string, { bytes: string; mtimeMs: number }> = {};
  for (const name of (await readdir(authDir, { recursive: true })).sort()) {
    const path = join(authDir, name);
    const info = await stat(path);
    if (info.isFile()) files[name] = { bytes: (await readFile(path)).toString("base64"), mtimeMs: info.mtimeMs };
  }
  return files;
}

describe("orrery devices policy", () => {
  it("is in the help, and behind the flag", async () => {
    expect(commands.devices?.help).toContain("policy <enrollmentId> commands|read-only");
    expect(commands.devices?.usage).toContain("Face ID or passcode");
    delete process.env.ORRERY_EXPERIMENTAL;
    await expect(run(["policy", "enr_phone_0001", "commands"], offline)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });

  it("allows commands through the daemon's devices.setMode, keeping artifact bodies, then makes it read-only", async () => {
    const phone = await pair("Casey's iPhone");
    const { call, seen, model } = daemon(true);
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      owner,
    );
    seen.length = 0;
    const allowed = await run(["policy", phone.enrollmentId, "commands"], call);
    expect(allowed.code).toBe(0);
    expect(allowed.out).toEqual([
      `${phone.enrollmentId} may send commands: it can cancel runs and answer continue-or-stop gates, each confirmed on the iPhone with Face ID or passcode. Other gates stay on the desktop`,
    ]);
    expect(seen.map((s) => s.method)).toEqual([HELLO_METHOD, DEVICES_SET_MODE_METHOD]);
    expect(seen[1]!.params).toEqual({ enrollmentId: phone.enrollmentId, mode: "commands" });
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "commands", artifactBodies: "allowlisted" });

    const json = await run(["policy", phone.enrollmentId, "read-only"], call, { json: true });
    const parsed = JSON.parse(json.out[0]!) as { device: { policy: unknown } };
    expect(parsed.device.policy).toEqual({ mode: "read-only", artifactBodies: "allowlisted" });
    expect(json.out.join("\n")).not.toContain("orca1.");
  });

  it("passes on the daemon's refusals: no confirmation key, or no commands served", async () => {
    const old = await pair("Old phone", false);
    await expect(run(["policy", old.enrollmentId, "commands"], daemon(true).call)).rejects.toThrow(
      /registered no confirmation key; pair it again/,
    );
    const phone = await pair("New phone");
    await expect(run(["policy", phone.enrollmentId, "commands"], daemon(false).call)).rejects.toThrow(
      /serves no mobile commands/,
    );
    // A device the daemon does not know is the daemon's refusal, never worked around here.
    const { call, sent } = daemon(true);
    await expect(run(["policy", "enr_no_such_phone", "read-only"], call)).rejects.toThrow(/no device/);
    expect(sent().map((s) => s.method)).toEqual([DEVICES_SET_MODE_METHOD]);
  });

  it("through the daemon: cannot restore artifact bodies withdrawn after the device was listed", async () => {
    const phone = await pair("Casey's iPhone");
    const { call, model } = daemon(true);
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "allowlisted" } },
      owner,
    );
    // The owner lists the phone with the grant, then another client withdraws it.
    const listed = await run(["list"], offline, { json: true });
    expect((JSON.parse(listed.out.join("\n")) as { devices: { policy: unknown }[] }).devices[0]!.policy).toMatchObject({
      artifactBodies: "allowlisted",
    });
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "none" } },
      owner,
    );
    await run(["policy", phone.enrollmentId, "read-only"], call);
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
    // And when the grant is withdrawn while the command is under way, before its change lands.
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      owner,
    );
    const racing = (async (ctx, url, method, params) => {
      if (method === DEVICES_SET_MODE_METHOD)
        await model.setPolicy(
          { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "none" } },
          owner,
        );
      return call(ctx, url, method, params);
    }) as typeof daemonCall;
    await run(["policy", phone.enrollmentId, "commands"], racing);
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "commands", artifactBodies: "none" });
  });

  it("against a daemon from before 2.171: refuses in plain words and sends no devices.setPolicy", async () => {
    const phone = await pair("Casey's iPhone");
    for (const mode of ["commands", "read-only"]) {
      const { call, seen, model } = daemon(true, { legacy: true });
      await model.setPolicy(
        { enrollmentId: phone.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
        owner,
      );
      const before = (await model.list(owner)).devices[0]!;
      await expect(run(["policy", phone.enrollmentId, mode], call)).rejects.toThrow(DAEMON_NEEDS_UPDATE);
      // It asked what the daemon offers, and nothing else: no read of the policy, no write back.
      expect(seen.map((s) => s.method)).toEqual([HELLO_METHOD]);
      expect((await model.list(owner)).devices[0]!).toMatchObject({
        policy: before.policy,
        policyRevision: before.policyRevision,
      });
    }
  });

  it("against a daemon that lists no device administration for this credential: refuses, sending nothing", async () => {
    const phone = await pair("Casey's iPhone");
    const seen: string[] = [];
    const bare = (async (_ctx, _url, method) => {
      seen.push(method);
      return method === HELLO_METHOD ? { methods: [HELLO_METHOD] } : undefined;
    }) as typeof daemonCall;
    await expect(run(["policy", phone.enrollmentId, "read-only"], bare)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    expect(seen).toEqual([HELLO_METHOD]);
  });

  it("with no daemon: applies read-only to the auth directory, with an audit record, and refuses commands", async () => {
    const phone = await pair("Casey's iPhone");
    const model = daemonModel(true);
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "allowlisted" } },
      owner,
    );
    await expect(run(["policy", phone.enrollmentId, "commands"], offline)).rejects.toThrow(
      /no daemon answers at http:\/\/127\.0\.0\.1:6722: allowing commands needs the running daemon/,
    );
    expect((await run(["policy", phone.enrollmentId, "read-only"], offline)).out).toEqual([
      `${phone.enrollmentId} is read-only`,
    ]);
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "read-only", artifactBodies: "allowlisted" });
    const audit = (await readFile(join(dir, "auth", "audit.jsonl"), "utf8"))
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    expect(audit).toContainEqual(
      expect.objectContaining({ operation: "devices.setMode", target: { enrollmentId: phone.enrollmentId } }),
    );
    await expect(run(["policy", "enr_no_such_phone", "read-only"], offline)).rejects.toMatchObject({
      code: "DEVICE_NOT_FOUND",
    });
  });

  it("a named daemon that does not answer: refuses both modes and never touches the local auth directory", async () => {
    // The local store holds the same enrollment, with commands allowed: a copied workspace.
    const phone = await pair("Casey's iPhone");
    const model = daemonModel(true);
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "allowlisted" } },
      owner,
    );
    const before = await authSnapshot();
    const remote = "https://orrery.example.test:6722";
    const asked: string[] = [];
    const down = (async (_ctx, url, method) => {
      asked.push(`${url} ${method}`);
      return undefined;
    }) as typeof daemonCall;
    for (const mode of ["read-only", "commands"]) {
      const out: string[] = [];
      await expect(
        devicesCommand(
          {
            cwd: dir,
            flags: {},
            positionals: ["policy", phone.enrollmentId, mode],
            out: (l) => out.push(l),
            err: () => {},
          },
          remote,
          down,
          { explicit: true },
        ),
      ).rejects.toThrow(`The daemon at ${remote} did not answer; nothing was changed.`);
      expect(out).toEqual([]);
    }
    expect(asked).toEqual([`${remote} ${HELLO_METHOD}`, `${remote} ${HELLO_METHOD}`]);
    expect(await authSnapshot()).toEqual(before);
    // A named loopback address is just as much the only target.
    await expect(run(["policy", phone.enrollmentId, "read-only"], offline, {}, { explicit: true })).rejects.toThrow(
      `The daemon at ${URL} did not answer; nothing was changed.`,
    );
    expect(await authSnapshot()).toEqual(before);
    // The local copy still allows commands: nothing claimed a change that did not happen.
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "commands", artifactBodies: "allowlisted" });
  });

  it("names the daemon when --host, --port or ORRERY_DAEMON_URL is given, and only then", () => {
    const saved = process.env.ORRERY_DAEMON_URL;
    delete process.env.ORRERY_DAEMON_URL;
    try {
      const ctx = (flags: CommandContext["flags"]): CommandContext => ({
        cwd: dir,
        flags,
        positionals: [],
        out: () => {},
        err: () => {},
      });
      expect(daemonNamed(ctx({}))).toBe(false);
      expect(daemonNamed(ctx({ host: "orrery.example.test" }))).toBe(true);
      expect(daemonNamed(ctx({ port: "6723" }))).toBe(true);
      process.env.ORRERY_DAEMON_URL = "https://orrery.example.test:6722";
      expect(daemonNamed(ctx({}))).toBe(true);
    } finally {
      if (saved === undefined) delete process.env.ORRERY_DAEMON_URL;
      else process.env.ORRERY_DAEMON_URL = saved;
    }
  });

  it("with no daemon: read-only keeps the grant held now, never one read before it changed", async () => {
    const phone = await pair("Casey's iPhone");
    const model = daemonModel(true);
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "allowlisted" } },
      owner,
    );
    const listed = await run(["list"], offline, { json: true });
    expect((JSON.parse(listed.out.join("\n")) as { devices: { policy: unknown }[] }).devices[0]!.policy).toMatchObject({
      artifactBodies: "allowlisted",
    });
    // Withdrawn after the list, as another client would.
    await model.setPolicy(
      { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "none" } },
      owner,
    );
    await run(["policy", phone.enrollmentId, "read-only"], offline);
    expect((await model.list(owner)).devices[0]!.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
  });

  it("with no daemon: read-only is one transaction, so a grant withdrawn at the same moment stays withdrawn", async () => {
    const phone = await pair("Casey's iPhone");
    for (let round = 0; round < 5; round++) {
      const model = daemonModel(true);
      await model.setPolicy(
        { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "allowlisted" } },
        owner,
      );
      // Another process withdraws the grant while the stopped-daemon downgrade runs.
      const other = daemonModel(true);
      await Promise.all([
        run(["policy", phone.enrollmentId, "read-only"], offline),
        other.setPolicy(
          { enrollmentId: phone.enrollmentId, policy: { mode: "commands", artifactBodies: "none" } },
          owner,
        ),
      ]);
      // Whichever came last, the withdrawn grant was not written back from an earlier read.
      expect((await model.list(owner)).devices[0]!.policy.artifactBodies).toBe("none");
    }
  });

  it("refuses arguments it cannot place", async () => {
    await expect(run(["policy"], offline)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["policy", "bad id"], offline)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["policy", "enr_phone_0001"], offline)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["policy", "enr_phone_0001", "launch"], offline)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    await expect(run(["policy", "enr_phone_0001", "commands", "extra"], offline)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    await expect(run(["revoke", "enr_phone_0001", "extra"], offline)).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
  });
});
