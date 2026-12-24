/**
 * `orrery devices`: the mobile device inventory and revocation (#472), from the command line.
 * Incubating: `list` and `policy` are behind the `mobile-companion` flag. `revoke` is not: taking a
 * device's access away must work whatever the flag says, also after the flag was turned off again
 * with devices still enrolled.
 *
 * It works on the workspace's auth directory itself, like `orrery auth`, not through the
 * daemon: a lost phone can be revoked while the daemon is stopped, and a running daemon notices
 * the change on its next request and closes that device's sockets within its revalidation
 * interval. Pairing is not here. It needs a screen to show the code on, so it is the desktop
 * app's.
 *
 * `policy` (#476) is the one subcommand that goes through the running daemon (`devices.setPolicy`
 * over the CLI's RPC path), because only the daemon knows whether it serves mobile commands, and a
 * `commands` policy is never stored where nothing would honour it. With no daemon answering,
 * `read-only` is still applied to the auth directory, as `revoke` is: taking commands away must
 * work with the daemon stopped. `commands` then refuses.
 */
import { resolve } from "node:path";
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { featureEnabled, OrreryError } from "@orrery/core";
import {
  DEVICES_LIST_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DeviceResultSchema,
  DevicesListResultSchema,
  type DevicePolicy,
} from "@orrery/protocol";
import {
  DEVICES_FILE,
  DEVICE_PUSH_FILE,
  DeviceRegistry,
  DevicesModel,
  LOCAL_OWNER,
  openAuthDirectory,
} from "@orrery/daemon";
import { loadConfig } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import type { CommandContext } from "./index.js";

export const DEVICES_HELP =
  "devices [list | policy <enrollmentId> commands|read-only | revoke <enrollmentId>]  Mobile devices paired with this workspace (incubating, flag mobile-companion): list them, allow one commands or make it read-only, or revoke one. revoke works with the flag off.";

export const DEVICES_USAGE = `Incubating: list and policy need ORRERY_INCUBATING=mobile-companion here and on the daemon.
revoke needs no flag: it always works.

  devices list [--json]
  devices policy <enrollmentId> commands|read-only [--json]
  devices revoke <enrollmentId> [--json]

policy commands lets the phone answer waiting decisions and cancel runs in its scope. Each
command needs Face ID on the phone, so a phone that registered no confirmation key when it
paired is refused: pair it again with the latest app. It goes through the running daemon
(--host/--port or ORRERY_DAEMON_URL; default 127.0.0.1:6722), which refuses it if it serves no
mobile commands. policy read-only takes commands away again; with no daemon running it is applied
here directly. Either keeps whatever else the device was granted.

revoke ends a device's access: its credential is revoked, its open connections close, and its
push address is deleted. The id of a pairing that has not finished cancels that pairing. Works
with the daemon stopped. Pair a device from the desktop app.
`;

const ENROLLMENT_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$/;
const MODES: readonly DevicePolicy["mode"][] = ["commands", "read-only"];

/** The whole policy for a new mode: `devices.setPolicy` replaces it, so artifact bodies are named again. */
function withMode(policy: DevicePolicy, mode: DevicePolicy["mode"]): DevicePolicy {
  return { mode, artifactBodies: policy.artifactBodies ?? "none" };
}

/**
 * `url` is the daemon `policy` goes through (the command table passes the CLI's usual address);
 * `call` is the RPC seam tests replace.
 */
export async function devicesCommand(
  ctx: CommandContext,
  url = "http://127.0.0.1:6722",
  call: typeof daemonCall = daemonCall,
): Promise<number> {
  const [sub = "list", value, ...extra] = ctx.positionals;
  // Revocation is never behind the flag: a device enrolled while it was on must stay revocable.
  if (sub !== "revoke" && !featureEnabled("mobile-companion"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "mobile devices are off: the feature is incubating; set ORRERY_INCUBATING=mobile-companion to try it (devices revoke <enrollmentId> works without it)",
    );
  if (!["list", "policy", "revoke"].includes(sub))
    throw new OrreryError("CONFIG_INVALID", "devices expects list, policy or revoke");
  const [mode, ...rest] = extra;
  if ((sub === "policy" ? rest.length : extra.length) || (sub === "list" && value !== undefined))
    throw new OrreryError("CONFIG_INVALID", `unexpected arguments for devices ${sub}`);
  if (sub === "policy") {
    if (!value || !ENROLLMENT_ID.test(value))
      throw new OrreryError("CONFIG_INVALID", "devices policy needs an enrollment id from devices list");
    if (!MODES.includes(mode as DevicePolicy["mode"]))
      throw new OrreryError("CONFIG_INVALID", "devices policy expects commands or read-only after the enrollment id");
  }
  const { configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  if (sub === "policy") {
    const done = await policyViaDaemon(ctx, url, call, value!, mode as DevicePolicy["mode"]);
    if (done) return 0;
    if (mode === "commands")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `no daemon answers at ${url}: allowing commands needs the running daemon, which says whether it serves them; start one with 'orrery serve'`,
        { url },
      );
  }
  if (sub !== "list") assertNoUnownedFirstRunMutation(resolve(configDir));
  const auth = openAuthDirectory(resolve(configDir, "auth"));
  const model = new DevicesModel({
    registry: new DeviceRegistry({ file: resolve(auth.dir, DEVICES_FILE) }),
    credentials: auth.credentials,
    pushFile: resolve(auth.dir, DEVICE_PUSH_FILE),
    audit: auth.audit,
  });
  // Whoever can write the auth directory is the owner here, as for `orrery auth`.
  const actor = { principalId: LOCAL_OWNER, recheck: () => undefined };
  const json = ctx.flags.json === true;
  if (sub === "list") {
    const { devices, pairings } = await model.list(actor);
    if (json) ctx.out(JSON.stringify({ devices, pairings }, null, 2));
    else if (!devices.length && !pairings.length) ctx.out("no devices paired");
    else {
      for (const d of devices)
        ctx.out(
          `${d.enrollmentId} ${d.state} ${d.platform} ${d.appVersion} principal=${d.principal} runs=${d.scope.runs} workflows=${d.scope.workflows === "*" ? "*" : d.scope.workflows.join(",")} policy=${d.policy.mode} expires=${d.expiresAt} label=${d.label}`,
        );
      for (const p of pairings) ctx.out(`${p.enrollmentId} pairing:${p.state} expires=${p.expiresAt} label=${p.label}`);
    }
    return 0;
  }
  if (sub === "policy") {
    // No daemon answers: taking commands away is applied to the auth directory, like a revoke.
    const current = (await model.list(actor)).devices.find((d) => d.enrollmentId === value && d.state !== "revoked");
    if (!current) throw new OrreryError("DEVICE_NOT_FOUND", `no device ${value}`, { enrollmentId: value });
    const { device } = await model.setPolicy(
      { enrollmentId: value!, policy: withMode(current.policy, "read-only") },
      actor,
    );
    auth.audit.record({
      at: new Date().toISOString(),
      event: "operation",
      transport: "engine",
      actor: { principal: LOCAL_OWNER, kind: "local" },
      operation: "devices.setPolicy",
      target: { enrollmentId: value! },
      outcome: "succeeded",
      reason: "cli:read-only",
    });
    await auth.audit.flush();
    printPolicy(ctx, json, device.enrollmentId, device.policy.mode, { device });
    return 0;
  }
  if (!value || !ENROLLMENT_ID.test(value))
    throw new OrreryError("CONFIG_INVALID", "devices revoke needs an enrollment id from devices list");
  const result = await model.revoke({ enrollmentId: value }, actor);
  // No transport saw this, so the command writes the record the guard would have.
  auth.audit.record({
    at: new Date().toISOString(),
    event: "operation",
    transport: "engine",
    actor: { principal: LOCAL_OWNER, kind: "local" },
    operation: "devices.revoke",
    target: { enrollmentId: value },
    outcome: "succeeded",
    reason: `cli:${result.kind}${result.revoked ? "" : ":already-revoked"}`,
  });
  await auth.audit.flush();
  if (json) ctx.out(JSON.stringify(result));
  else if (result.kind === "pairing") ctx.out(`cancelled pairing ${value}`);
  else ctx.out(result.revoked ? `revoked ${value}` : `${value} was already revoked`);
  return 0;
}

function printPolicy(
  ctx: CommandContext,
  json: boolean,
  enrollmentId: string,
  mode: DevicePolicy["mode"],
  result: unknown,
): void {
  if (json) ctx.out(JSON.stringify(result));
  else
    ctx.out(
      mode === "commands"
        ? `${enrollmentId} may send commands: it can answer waiting decisions and cancel runs, each confirmed with Face ID on the phone`
        : `${enrollmentId} is read-only`,
    );
}

/**
 * `devices.setPolicy` on the running daemon, keeping what else the device was granted. False when
 * no daemon answers; a daemon that answers and refuses throws, and is never worked around here.
 */
async function policyViaDaemon(
  ctx: CommandContext,
  url: string,
  call: typeof daemonCall,
  enrollmentId: string,
  mode: DevicePolicy["mode"],
): Promise<boolean> {
  const listed = await call(ctx, url, DEVICES_LIST_METHOD, {});
  if (listed === undefined) return false;
  const current = DevicesListResultSchema.parse(listed).devices.find(
    (d) => d.enrollmentId === enrollmentId && d.state !== "revoked",
  );
  if (!current) throw new OrreryError("DEVICE_NOT_FOUND", `no device ${enrollmentId}`, { enrollmentId });
  const answer = await call(ctx, url, DEVICES_SET_POLICY_METHOD, {
    enrollmentId,
    policy: withMode(current.policy, mode),
  });
  if (answer === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
  const { device } = DeviceResultSchema.parse(answer);
  printPolicy(ctx, ctx.flags.json === true, device.enrollmentId, device.policy.mode, { device });
  return true;
}
