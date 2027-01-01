/**
 * `orrery devices`: the mobile device inventory and revocation (#472), from the command line.
 * Experimental: `list` and `policy` are behind the `mobile-companion` flag. `revoke` is not: taking a
 * device's access away must work whatever the flag says, also after the flag was turned off again
 * with devices still enrolled.
 *
 * It works on the workspace's auth directory itself, like `orrery auth`, not through the
 * daemon: a lost phone can be revoked while the daemon is stopped, and a running daemon notices
 * the change on its next request and closes that device's sockets within its revalidation
 * interval. Pairing is not here. It needs a screen to show the code on, so it is the desktop
 * app's.
 *
 * `policy` (#476) is the one subcommand that goes through the running daemon (`devices.setMode`
 * over the CLI's RPC path, protocol 2.171), because only the daemon knows whether it serves mobile
 * commands, and a `commands` policy is never stored where nothing would honour it. `setMode` sets
 * the mode alone and keeps the artifact-body grant the daemon holds then, so nothing this command
 * read earlier can restore a grant the owner withdrew elsewhere. A daemon that does not list
 * `devices.setMode` in `hello.methods` is refused: its `devices.setPolicy` replaces the whole
 * policy, and reading the grant to send it back is exactly the stale write this avoids. With no
 * daemon answering at the default address, `read-only` is still applied to this workspace's auth
 * directory, as `revoke` is, in one registry transaction that keeps the stored grant: taking
 * commands away must work with the daemon stopped. `commands` then refuses. A daemon named
 * explicitly (`--host`, `--port`, `ORRERY_DAEMON_URL`) is the only target, as for `orrery hooks`:
 * when it does not answer, both modes are refused and the local auth directory is never opened,
 * because it need not be that daemon's (a copied workspace can hold the same enrollment).
 */
import { resolve } from "node:path";
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { featureEnabled, featureTurnOn, OrreryError, setProcessOptIns } from "@orrery/core";
import {
  DEVICES_SET_MODE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DeviceResultSchema,
  HELLO_METHOD,
  helloOffer,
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
import { loadConfig, workspaceOptIns } from "../bootstrap.js";
import { daemonCall } from "../daemon-client.js";
import { readOrreryVersion } from "../version.js";
import type { CommandContext } from "./index.js";

export const DEVICES_HELP =
  "devices [list | policy <enrollmentId> commands|read-only | revoke <enrollmentId>]  Mobile devices paired with this workspace (experimental, flag mobile-companion): list them, allow one commands or make it read-only, or revoke one. revoke works with the flag off.";

export const DEVICES_USAGE = `Experimental: list and policy need experimental: { mobile-companion: true } in
orrery.config.yaml (or ORRERY_EXPERIMENTAL=mobile-companion), here and on the daemon.
revoke needs no flag: it always works.

  devices list [--json]
  devices policy <enrollmentId> commands|read-only [--json]
  devices revoke <enrollmentId> [--json]

policy commands lets the phone cancel runs in its scope and answer gates marked
phone: continue-or-stop; other gates stay on the desktop. Each command is confirmed on the iPhone with Face ID or passcode, so a phone that registered no
confirmation key when it paired is refused: pair it again with the latest app. It goes through
the running daemon (--host/--port or ORRERY_DAEMON_URL; default 127.0.0.1:6722), which refuses
it if it serves no mobile commands. policy read-only takes commands away again; with no daemon
running at the default address it is applied here directly; a daemon named with --host, --port
or ORRERY_DAEMON_URL that does not answer is refused, with nothing changed here. Either changes the mode only: whether the phone may be sent
artifact text stays as it is at that moment. A daemon from before protocol 2.171 cannot change the
mode alone, so policy refuses there until the daemon is updated.

revoke ends a device's access: its credential is revoked, its open connections close, and its
push address is deleted. The id of a pairing that has not finished cancels that pairing. Works
with the daemon stopped. Pair a device from the desktop app.
`;

const ENROLLMENT_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$/;
const MODES: readonly DevicePolicy["mode"][] = ["commands", "read-only"];

/**
 * `url` is the daemon `policy` goes through (the command table passes the CLI's usual address);
 * `call` is the RPC seam tests replace. `explicit` says the address was named (`--host`, `--port`,
 * `ORRERY_DAEMON_URL`): then only that daemon may apply `policy`, never this workspace's auth
 * directory in its place.
 */
export async function devicesCommand(
  ctx: CommandContext,
  url = "http://127.0.0.1:6722",
  call: typeof daemonCall = daemonCall,
  { explicit = false }: { explicit?: boolean } = {},
): Promise<number> {
  const [sub = "list", value, ...extra] = ctx.positionals;
  // On where this workspace's configuration opts in, or the environment names the flag.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  // Revocation is never behind the flag: a device enrolled while it was on must stay revocable.
  if (sub !== "revoke" && !featureEnabled("mobile-companion"))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `mobile devices are off: turn on ${featureTurnOn("mobile-companion")} (devices revoke <enrollmentId> works without it)`,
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
    // A named daemon that does not answer is not this workspace's auth directory: that one may
    // be a copy holding the same enrollment, and writing it would report a change the phone's
    // real daemon never made (#476 review).
    if (explicit)
      throw new OrreryError("NOT_SUPPORTED", `The daemon at ${url} did not answer; nothing was changed.`, { url });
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
    // The mode alone, in one registry transaction under its lock, so the stored artifact-body
    // grant is the one kept; it refuses a device that is gone or revoked.
    const { device } = await model.setMode({ enrollmentId: value!, mode: "read-only" }, actor);
    auth.audit.record({
      at: new Date().toISOString(),
      event: "operation",
      transport: "engine",
      actor: { principal: LOCAL_OWNER, kind: "local" },
      operation: DEVICES_SET_MODE_METHOD,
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
        ? `${enrollmentId} may send commands: it can cancel runs and answer continue-or-stop gates, each confirmed on the iPhone with Face ID or passcode. Other gates stay on the desktop`
        : `${enrollmentId} is read-only`,
    );
}

/** What `policy` says to a daemon that has `devices.setPolicy` but not `devices.setMode`. */
export const DAEMON_NEEDS_UPDATE = "This daemon needs an update before you can change this phone's mode.";

/**
 * `devices.setMode` on the running daemon: the daemon keeps the device's current artifact-body
 * grant in the same transaction. False when no daemon answers. A daemon that answers without
 * offering `devices.setMode` is refused, never worked around with a read of the policy and a
 * `devices.setPolicy` that writes it back; a daemon that answers and refuses (an unknown or
 * revoked device among them) throws.
 */
async function policyViaDaemon(
  ctx: CommandContext,
  url: string,
  call: typeof daemonCall,
  enrollmentId: string,
  mode: DevicePolicy["mode"],
): Promise<boolean> {
  const hello = (await call(ctx, url, HELLO_METHOD, { client: `orrery/${readOrreryVersion()}`, ...helloOffer() })) as
    { methods?: string[] } | undefined;
  if (hello === undefined) return false;
  const methods = hello.methods ?? [];
  if (!methods.includes(DEVICES_SET_MODE_METHOD))
    throw new OrreryError(
      "NOT_SUPPORTED",
      methods.includes(DEVICES_SET_POLICY_METHOD)
        ? `${DAEMON_NEEDS_UPDATE} The daemon at ${url} predates protocol 2.171; update it and run this again.`
        : `the daemon at ${url} does not let this credential change a phone's mode: it needs ${featureTurnOn("mobile-companion")}; the owner credential (devices.manage) and a release with protocol 2.171`,
      { url },
    );
  const answer = await call(ctx, url, DEVICES_SET_MODE_METHOD, { enrollmentId, mode });
  if (answer === undefined) throw new OrreryError("NOT_SUPPORTED", `the daemon at ${url} stopped answering`, { url });
  const { device } = DeviceResultSchema.parse(answer);
  printPolicy(ctx, ctx.flags.json === true, device.enrollmentId, device.policy.mode, { device });
  return true;
}
