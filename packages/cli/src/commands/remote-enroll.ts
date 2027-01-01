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
 * `--dashboard` (#2011, experimental `daemon-dashboard` flag) enrolls the remote for another
 * purpose: as a member this daemon, the hub, reads for its dashboard. The hops are verified the
 * same way against the same pins, and the remote then issues a separate credential from its
 * `dashboard` preset: read-only, expiring, in its own generation file and record. The delegation
 * enrollment is neither read nor changed.
 *
 * With the incubating `coordinator` flag, `--coordinator` (#1897) enrolls the same remote for this
 * workspace's coordinator instead: the remote's CLI issues a `coordinator` preset credential for
 * `coordinator-<this workspace id>` over the same pinned ssh, proven to be exactly that preset, kept
 * in its own record and generation files beside the delegation ones. `orrery remote unenroll <id>
 * --coordinator` takes it back, and leaves delegation as it was.
 */
import { assertNoUnownedFirstRunMutation } from "@orrery/protocol/first-run-fence";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { hostname } from "node:os";
import { dirname, resolve as resolvePath } from "node:path";
import {
  featureEnabled,
  featureTurnOn,
  OrreryError,
  reduceRunSummary,
  RUN_SUMMARY_EVENT_TYPES,
  setProcessOptIns,
  workflowsDelegatedTo,
} from "@orrery/core";
import {
  assertPurposeEnabled,
  enrolledCredentialFile,
  enrollmentFile,
  enrollRemote,
  issuingPrincipal,
  LOCAL_OWNER,
  purposeEnrollmentFile,
  PURPOSES,
  readRemoteCredential,
  remoteFiles,
  remoteProfile,
  unenrollRemote,
  type NamedPurpose,
} from "@orrery/daemon";
import { enterStoreFormat, fileStores, recordedStoreBackend, sqliteStores, workspaceIdentity } from "@orrery/store";
import { advertisedEnrollmentKeys, readTailnet, TAILNET_TURN_ON, tailnetEnabled } from "@orrery/protocol/tailnet";
import { loadConfig, workspaceOptIns } from "../bootstrap.js";
import { readOrreryVersion } from "../version.js";
import type { CommandContext } from "./index.js";

export async function remoteEnrollCommand(ctx: CommandContext): Promise<number> {
  const [, id, ...extra] = ctx.positionals;
  if (!id || extra.length) throw new OrreryError("CONFIG_INVALID", "remote enroll needs one remote id from remotes:");
  if (ctx.flags.coordinator === true && ctx.flags.dashboard === true)
    throw new OrreryError("CONFIG_INVALID", "--coordinator and --dashboard enroll different purposes: pass one");
  if (ctx.flags.coordinator === true) return enrollCoordinator(ctx, id);
  return enrollConfiguredRemote(ctx, id);
}

/**
 * Enrolling writes into the store (the workspace identity the credential's principal names, the
 * delegation receipts), so it passes the store format gate first, as `serve` does. A new
 * workspace's store is stamped with the current format here; without the stamp, the identity
 * alone made the first `serve` read it as a store from before 0.7 (CARRYOVER_REQUIRED). A store
 * that needs carrying forward, or that this build cannot open, is refused before anything is
 * sent to the remote.
 */
async function enterEnrollmentStore(storeDir: string): Promise<void> {
  let version: string;
  try {
    version = readOrreryVersion();
  } catch {
    version = "unknown";
  }
  await enterStoreFormat(storeDir, { appVersion: version, mode: "write" });
}

/**
 * Whether a run of this store is still going on, read from the store alone: beside a running
 * daemon, or without one. A run the store does not have is not.
 */
function storedParentActive(storeDir: string): (runId: string) => Promise<boolean> {
  return async (runId) => {
    const stores =
      recordedStoreBackend(storeDir) === "sqlite" ? sqliteStores(storeDir, { readOnly: true }) : fileStores(storeDir);
    try {
      const events = await stores.events.readTypes(runId, RUN_SUMMARY_EVENT_TYPES);
      return events.length > 0 && !["completed", "failed", "cancelled"].includes(reduceRunSummary(events).status);
    } finally {
      stores.close?.();
    }
  };
}

/** The configured remote `id` with its profile and files, refused in a workspace the desktop app set up. */
async function configuredRemote(ctx: CommandContext, id: string) {
  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath);
  try {
    assertNoUnownedFirstRunMutation(resolve(configDir));
  } catch (error) {
    throw new OrreryError(
      "CONFIG_INVALID",
      `${(error as Error).message}. This workspace was set up by the desktop app, so only its own daemon may enroll a remote for it: open the app's Config surface and use Remote daemons.`,
    );
  }
  const remote = config.remotes.find((r) => r.id === id);
  if (!remote) throw new OrreryError("CONFIG_INVALID", `no remotes[] entry has id ${id}`);
  return { config, configDir, remote, profile: remoteProfile(remote), files: remoteFiles(configDir, remote) };
}

/**
 * `orrery remote enroll <id> --coordinator` (#1897): the remote issues this workspace's coordinator
 * its own credential, with the `coordinator` preset, over the pinned ssh. Always issued there:
 * the credential an earlier coordinator enrollment issued is reused while it is still bound to
 * this route and host and still exactly the preset, and `--issue` always replaces it.
 */
async function enrollCoordinator(ctx: CommandContext, id: string): Promise<number> {
  // The experimental `coordinator` flag is on where this workspace turns it on (#1908); linking a
  // daemon is its remote use, which stays behind the incubating `coordinator-remote` flag until
  // #1902 passes. Each is refused by name before the remote is looked up or anything is sent.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  for (const flag of ["coordinator", "coordinator-remote"])
    if (!featureEnabled(flag)) throw new OrreryError("CONFIG_INVALID", `--coordinator needs ${featureTurnOn(flag)}`);
  const { config, configDir, remote, profile, files } = await configuredRemote(ctx, id);
  // Only the issuing path passes the store gate: taking the enrollment back (`remote unenroll`)
  // works from the auth record alone, whatever state the store is in.
  await enterEnrollmentStore(resolve(configDir, config.storeDir));
  const file = enrollmentFile(configDir, id, "coordinator");
  const record = await enrollRemote({
    remote,
    profile,
    knownHostsFile: files.knownHostsFile,
    file,
    purpose: "coordinator",
    workflows: [],
    receiptsDir: resolve(configDir, config.storeDir, "delegations"),
    issue: {
      principal: `coordinator-${await workspaceIdentity(resolve(configDir, config.storeDir))}`,
      // The link's owner (#1899): the CLI runs as the workspace's own user, the same proof the
      // local bootstrap credential (`local-owner`) carries, so it enrolls for that principal.
      enrolledBy: LOCAL_OWNER,
      rotate: ctx.flags.issue === true,
    },
    hostKeys: await enrollmentHostKeys(ctx, profile.destination, profile.tailnet?.node),
    jumpHostKeys: (ctx.flags["jump-host-key"] as string[] | undefined) ?? [],
    warn: (message) => ctx.err(message),
  });
  if (ctx.flags.json) ctx.out(JSON.stringify(record, null, 2));
  else {
    ctx.out(
      `enrolled remote ${id} for the coordinator: workspace ${record.workspaceId}, principal ${record.principalId}`,
    );
    ctx.out(
      `credential ${record.credentialId} issued there (coordinator preset), saved beside ${file}; delegation's enrollment is unchanged`,
    );
    if (record.expiresAt) ctx.out(`it expires ${record.expiresAt}; enroll again before then to replace it`);
    ctx.out(`list it under coordinator.linkedDaemons for the coordinator to reach it as a linked daemon`);
  }
  return 0;
}

/**
 * `orrery remote unenroll <id> --coordinator` (#1897): stop this workspace's coordinator reaching
 * the remote. The record goes at once; the remote then revokes the credential, or it is listed
 * as pending until it can. Delegation's enrollment and credential are not touched. Works with
 * the flag off: taking authority back is never gated.
 */
export async function remoteUnenrollCommand(ctx: CommandContext): Promise<number> {
  const [, id, ...extra] = ctx.positionals;
  if (!id || extra.length) throw new OrreryError("CONFIG_INVALID", "remote unenroll needs one remote id from remotes:");
  if (ctx.flags.coordinator !== true)
    throw new OrreryError(
      "CONFIG_INVALID",
      "remote unenroll takes back the coordinator's enrollment only: pass --coordinator",
    );
  const { configDir, remote, profile, files } = await configuredRemote(ctx, id);
  const result = await unenrollRemote({
    remote,
    profile,
    knownHostsFile: files.knownHostsFile,
    file: enrollmentFile(configDir, id, "coordinator"),
    purpose: "coordinator",
    warn: (message) => ctx.err(message),
  });
  if (ctx.flags.json)
    ctx.out(
      JSON.stringify(
        {
          removed: result.removed?.credentialId ?? null,
          pending: result.pending.map((p) => ({
            credentialId: p.credentialId ?? null,
            label: p.label,
            unresolved: p.unresolved ?? null,
          })),
        },
        null,
        2,
      ),
    );
  else {
    ctx.out(
      result.removed
        ? `remote ${id} is no longer enrolled for the coordinator (credential ${result.removed.credentialId})`
        : `remote ${id} was not enrolled for the coordinator`,
    );
    ctx.out(
      result.pending.length
        ? `${result.pending.length} credential${result.pending.length === 1 ? " is" : "s are"} still to be revoked on the remote; see the warnings above`
        : "nothing is left to revoke on the remote",
    );
  }
  return 0;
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
  await enterEnrollmentStore(resolve(configDir, config.storeDir));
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
      // A hub reads `dashboard.members` once, when it starts (#2331).
      ctx.out(
        config.dashboard?.members.includes(id)
          ? `a hub reads dashboard.members when it starts: 'orrery dashboard status' says whether the running one reads ${id}`
          : `${id} is not in dashboard.members yet: add it there, then restart 'orrery serve --dashboard', which reads the list when it starts`,
      );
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
    parentActive: storedParentActive(resolve(configDir, config.storeDir)),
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
