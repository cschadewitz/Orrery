/**
 * `orrery remote enroll <id>` (#883): the one deliberate step that lets this daemon delegate
 * steps to a configured remote. It connects once (the only connect that may pin the remote's
 * host keys on first use), checks the credential there, and records what it proved; every
 * later delegation trusts only that record.
 *
 * With no saved credential, or with `--issue`, the remote's Orrery CLI issues one over the same
 * verified ssh (#883 part 4): a client credential for this workspace's own principal, scoped
 * to the workflows this config's agents delegate to that remote.
 *
 * With the experimental `tailnet-hosts` flag, `--tailnet` (#1229) takes the server's host keys from
 * what this computer's tailnet advertises for the remote's host (it must run Tailscale SSH), in
 * place of `--host-key` fingerprints read off its console. Enrollment still checks the key the
 * server presents against them, and refuses on a mismatch.
 *
 * `--dashboard` (#2011, incubating `daemon-dashboard` flag) enrolls the remote for another
 * purpose: as a member this daemon, the hub, reads for its dashboard. The hops are verified the
 * same way against the same pins, and the remote then issues a separate credential from its
 * `dashboard` preset: read-only, expiring, in its own generation file and record. The delegation
 * enrollment is neither read nor changed.
 */
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { hostname } from "node:os";
import { dirname, resolve as resolvePath } from "node:path";
import { featureEnabled, OrreryError, workflowsDelegatedTo } from "@orrery/core";
import {
  assertPurposeEnabled,
  enrolledCredentialFile,
  enrollRemote,
  issuingPrincipal,
  purposeEnrollmentFile,
  PURPOSES,
  readRemoteCredential,
  remoteFiles,
  remoteProfile,
  type NamedPurpose,
} from "@orrery/daemon";
import { workspaceIdentity } from "@orrery/store";
import { advertisedEnrollmentKeys, readTailnet, TAILNET_TURN_ON, tailnetEnabled } from "@orrery/protocol/tailnet";
import { loadConfig } from "../bootstrap.js";
import type { CommandContext } from "./index.js";

export async function remoteEnrollCommand(ctx: CommandContext): Promise<number> {
  const [, id, ...extra] = ctx.positionals;
  if (!id || extra.length) throw new OrreryError("CONFIG_INVALID", "remote enroll needs one remote id from remotes:");
  return enrollConfiguredRemote(ctx, id);
}

/**
 * Enroll the configured remote `id`. `confirmedKeys`: the host-key fingerprints the person
 * already confirmed for it in the same run (the zero-touch setup, #1233), in place of
 * `--host-key` or `--tailnet`.
 */
export async function enrollConfiguredRemote(
  ctx: CommandContext,
  id: string,
  confirmedKeys?: readonly string[],
): Promise<number> {
  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  // `--dashboard` names the purpose. Refused by name without its flag, before the remote is looked up.
  const purpose: NamedPurpose | undefined = ctx.flags.dashboard === true ? "dashboard" : undefined;
  if (purpose !== undefined) {
    assertPurposeEnabled(purpose, (flag) => featureEnabled(flag));
    if (confirmedKeys) throw new OrreryError("INTERNAL", "the zero-touch setup enrolls a remote for delegation only");
  }
  try {
    assertNoUnownedFirstRunMutation(resolve(configDir));
  } catch (error) {
    // A workspace the desktop app set up in first-run is written only by the daemon the app
    // launched. That daemon enrolls through `remotes.enroll` (#1206): the app's Config surface,
    // Remote daemons.
    throw new OrreryError(
      "CONFIG_INVALID",
      `${(error as Error).message}. This workspace was set up by the desktop app, so only its own daemon may enroll a remote for it: open the app's Config surface and use Remote daemons.`,
    );
  }
  const remote = config.remotes.find((r) => r.id === id);
  if (!remote) throw new OrreryError("CONFIG_INVALID", `no remotes[] entry has id ${id}`);
  const profile = remoteProfile(remote);
  const hostKeys = confirmedKeys
    ? [...confirmedKeys]
    : await enrollmentHostKeys(ctx, profile.destination, profile.tailnet?.node);
  const files = remoteFiles(configDir, remote);
  if (purpose !== undefined) {
    // Another purpose (#2011): the remote issues that purpose's credential, into its own record.
    const file = purposeEnrollmentFile(configDir, id, purpose);
    const expires = ctx.flags["expires-at"] as string | undefined;
    const expiresAt = expires === undefined ? undefined : new Date(expires);
    if (expiresAt !== undefined && !(expiresAt.getTime() > Date.now()))
      throw new OrreryError("CONFIG_INVALID", "--expires-at must be a future ISO date/time");
    const record = await enrollRemote({
      remote,
      profile,
      purpose,
      knownHostsFile: files.knownHostsFile,
      file,
      workflows: [],
      receiptsDir: resolve(configDir, config.storeDir, "delegations"),
      issue: {
        principal: issuingPrincipal(purpose, {
          workspaceId: await workspaceIdentity(resolve(configDir, config.storeDir)),
          machineName: hostname(),
        }),
        rotate: ctx.flags.issue === true,
        ...(expiresAt !== undefined ? { expiresAt } : {}),
      },
      hostKeys,
      jumpHostKeys: (ctx.flags["jump-host-key"] as string[] | undefined) ?? [],
      warn: (message) => ctx.err(message),
    });
    if (ctx.flags.json) ctx.out(JSON.stringify(record, null, 2));
    else {
      ctx.out(
        `enrolled remote ${id} for ${PURPOSES[purpose].noun}: workspace ${record.workspaceId}, principal ${record.principalId}`,
      );
      ctx.out(
        `read-only credential ${record.credentialId} issued there${record.expiresAt ? `, expires ${record.expiresAt}` : ""}, saved to ${resolvePath(dirname(file), record.tokenFile!)}`,
      );
      ctx.out(`host keys pinned in ${files.knownHostsFile}`);
    }
    return 0;
  }
  if (ctx.flags["expires-at"] !== undefined)
    throw new OrreryError(
      "CONFIG_INVALID",
      "--expires-at goes with --dashboard: a delegation credential does not expire",
    );
  // A saved credential is used as given. Without one the remote issues it: the credential an
  // earlier enrollment issued is reused while it is still bound to this route and host, and
  // `--issue` always replaces it.
  const rotate = ctx.flags.issue === true;
  const issue = rotate || !existsSync(files.credentialFile);
  // Agents that name the remote, and those whose pool lists it (#1237).
  const workflows = workflowsDelegatedTo(config, id);
  const record = await enrollRemote({
    remote,
    profile,
    knownHostsFile: files.knownHostsFile,
    file: files.enrollmentFile,
    workflows,
    receiptsDir: resolve(configDir, config.storeDir, "delegations"),
    ...(issue
      ? {
          issue: {
            principal: `delegate-${await workspaceIdentity(resolve(configDir, config.storeDir))}`,
            rotate,
          },
        }
      : { token: readRemoteCredential(remote, files.credentialFile) }),
    hostKeys,
    jumpHostKeys: (ctx.flags["jump-host-key"] as string[] | undefined) ?? [],
    warn: (message) => ctx.err(message),
  });
  if (ctx.flags.json) ctx.out(JSON.stringify(record, null, 2));
  else {
    ctx.out(`enrolled remote ${id}: workspace ${record.workspaceId}, principal ${record.principalId}`);
    if (record.tokenFile)
      ctx.out(
        `credential ${record.credentialId} issued there (workflows ${workflows.join(", ")}), saved to ${enrolledCredentialFile(files, record)}`,
      );
    ctx.out(`host keys pinned in ${files.knownHostsFile}`);
  }
  return 0;
}

/** `--host-key` as given, or with `--tailnet`, the fingerprints the tailnet advertises (#1229). */
async function enrollmentHostKeys(ctx: CommandContext, destination: string, node?: string): Promise<string[]> {
  const given = (ctx.flags["host-key"] as string[] | undefined) ?? [];
  if (!ctx.flags.tailnet) return given;
  if (!tailnetEnabled())
    throw new OrreryError("CONFIG_INVALID", `--tailnet needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`);
  if (given.length) throw new OrreryError("CONFIG_INVALID", "Pass either --tailnet or --host-key, not both.");
  const read = await readTailnet();
  if (read.state !== "running")
    throw new OrreryError("CONFIG_INVALID", "Tailscale is not installed, running and signed in on this computer.");
  const found = advertisedEnrollmentKeys(read.snapshot, destination, node);
  if (!found.ok) throw new OrreryError("CONFIG_INVALID", found.message);
  ctx.err(
    `Using the host keys your tailnet's coordination server advertises for ${found.peer.dnsName}: ${found.fingerprints.join(", ")}`,
  );
  return found.fingerprints;
}
