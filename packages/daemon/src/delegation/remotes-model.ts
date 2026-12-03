/**
 * `remotes.list` and `remotes.enroll` (#1206, protocol 2.13): delegation remotes enrolled by the
 * daemon that owns the workspace.
 *
 * `orca-cli remote enroll` writes the enrollment files from a separate CLI process, which a
 * workspace the desktop app set up in first-run refuses ("First-run mutation requires owned
 * daemon admission"): only the daemon the app launched holds that workspace's writer fence. This
 * is the same enrollment run inside that daemon. It takes the same enrollment lock, makes the
 * same host-key and credential checks and writes the same files, so the CLI and the app can
 * never enroll one remote at once, and every later delegation trusts only the record either
 * leaves. Before it writes anything it requires the fence to be still held (`admitted`).
 */
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { OrcaError, workflowsDelegatedTo, type OrcaConfig, type RemoteDaemonSpec } from "@orca/core";
import type {
  RemoteEnrollmentView,
  RemotesBindingParams,
  RemotesBindingResult,
  RemotesEnrollParams,
  RemotesEnrollResult,
  RemotesListResult,
  RemoteView,
} from "@orca/protocol";
import type { SshTunnel } from "@orca/protocol/remote-access";
import {
  credentialIdOf,
  durableEnrollment,
  enrollRemote,
  pinFingerprints,
  readEnrollment,
  readIssuedToken,
  routeOf,
  sameRoute,
} from "./enrollment.js";
import { parseRemoteCredential, readRemoteCredential, remoteFiles, remoteProfile } from "./index.js";

export interface RemotesSource {
  configDir: string;
  /** The active generation's remotes and agents: the ones delegation uses. */
  config: () => Pick<OrcaConfig, "remotes" | "agents"> & Partial<Pick<OrcaConfig, "pools">>;
  /** This daemon's delegation receipts (the store's `delegations/`). */
  receiptsDir: string;
  /** The principal a remote issues this workspace's credential to (`delegate-<workspace id>`). */
  principal: () => Promise<string>;
  /**
   * Whether this daemon may write the workspace now. For a workspace the desktop app set up in
   * first-run, whether this process still holds its writer fence; otherwise always true.
   */
  admitted: () => boolean;
  /** Test seam: the enrolling tunnel. */
  tunnel?: (knownHostsFile: string, pinnedOnly: boolean) => SshTunnel;
}

export interface RemotesModel {
  list(): RemotesListResult;
  /** One remote as it resolves now, with its binding (#1229). */
  binding(params: RemotesBindingParams): RemotesBindingResult;
  enroll(params: RemotesEnrollParams): Promise<RemotesEnrollResult>;
}

/** The public id of the credential a file holds, or what is there instead. Never the secret. */
function credentialIdentity(file: string): string {
  if (!existsSync(file)) return "none";
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    return "unreadable";
  }
  const token = parseRemoteCredential(text);
  return token === undefined ? "invalid" : `id:${credentialIdOf(token)}`;
}

/** Keys in a fixed order, so the same remote always hashes the same. */
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key) => [key, canonical((value as Record<string, unknown>)[key])]),
    );
  return value;
}

/** The workflows a config's agents delegate to one remote, through its id or a pool (#1237). */
function delegatedWorkflows(
  config: Pick<OrcaConfig, "agents"> & Partial<Pick<OrcaConfig, "pools">>,
  id: string,
): string[] {
  return workflowsDelegatedTo(config, id);
}

/** The credential a pasted enrollment saved in its own generation file, or undefined. */
function pastedToken(file: string): string | undefined {
  let record;
  try {
    record = readEnrollment(file);
  } catch {
    return undefined;
  }
  if (!record?.tokenFile || record.issued) return undefined;
  return readIssuedToken(file, record);
}

function enrollmentView(remote: RemoteDaemonSpec, file: string): RemoteEnrollmentView {
  let record;
  try {
    record = readEnrollment(file);
  } catch {
    return { state: "unreadable" };
  }
  if (!record) return { state: "none" };
  if (record.profile !== remote.id) return { state: "unreadable" };
  let routeCurrent: boolean;
  try {
    routeCurrent = sameRoute(record.route, routeOf(remoteProfile(remote)));
  } catch {
    routeCurrent = false;
  }
  return {
    state: "enrolled",
    workspaceId: record.workspaceId,
    principalId: record.principalId,
    credentialId: record.credentialId,
    enrolledAt: record.enrolledAt,
    issued: record.issued === true,
    routeCurrent,
  };
}

export function remotesModel(source: RemotesSource): RemotesModel {
  const view = (
    remote: RemoteDaemonSpec,
    config: Pick<OrcaConfig, "agents"> & Partial<Pick<OrcaConfig, "pools">>,
  ): RemoteView => {
    const files = remoteFiles(source.configDir, remote);
    return {
      id: remote.id,
      name: remote.name ?? remote.id,
      destination: remote.destination,
      ...(remote.sshPort !== undefined ? { sshPort: remote.sshPort } : {}),
      ...(remote.jump ? { jump: remote.jump.destination } : {}),
      workflows: delegatedWorkflows(config, remote.id),
      pinned: pinFingerprints(files.knownHostsFile),
      jumpPinned: remote.jump ? pinFingerprints(`${files.knownHostsFile}.jump`) : [],
      credentialSaved: existsSync(files.credentialFile) || pastedToken(files.enrollmentFile) !== undefined,
      enrollment: enrollmentView(remote, files.enrollmentFile),
    };
  };
  /**
   * Everything an enrollment of `remote` would use, hashed (#1229): the whole configured entry
   * (route, jump host, server command and config, identity file, credential path), where its
   * credential file resolves and the public id of the credential there, the credential a pasted
   * enrollment saved, what the enrollment record says, and the pins. Any change gives another.
   */
  const bindingOf = (remote: RemoteDaemonSpec): string => {
    const files = remoteFiles(source.configDir, remote);
    const pasted = pastedToken(files.enrollmentFile);
    const shape = canonical({
      remote,
      credentialFile: files.credentialFile,
      credential: credentialIdentity(files.credentialFile),
      pasted: pasted === undefined ? "none" : `id:${credentialIdOf(pasted)}`,
      enrollment: enrollmentView(remote, files.enrollmentFile),
      pinned: pinFingerprints(files.knownHostsFile),
      jumpPinned: remote.jump ? pinFingerprints(`${files.knownHostsFile}.jump`) : [],
    });
    return `sha256:${createHash("sha256").update(JSON.stringify(shape)).digest("hex")}`;
  };
  const unknown = (id: string) =>
    new OrcaError(
      "CONFIG_INVALID",
      `No remotes[] entry in the active configuration has id ${id}. Add it, save and apply, then enroll.`,
      { id },
    );
  const fenced = () =>
    new OrcaError(
      "DELEGATION_REFUSED",
      "This daemon no longer holds the workspace's writer fence, so it cannot enroll a remote for it. Reconnect from the desktop app and try again.",
      { reason: "not-enrolled" },
    );
  return {
    list() {
      const config = source.config();
      return { remotes: config.remotes.map((r) => view(r, config)), canIssue: durableEnrollment() };
    },
    binding(params) {
      const config = source.config();
      const remote = config.remotes.find((r) => r.id === params.id);
      if (!remote) throw unknown(params.id);
      return { remote: view(remote, config), binding: bindingOf(remote) };
    },
    async enroll(params) {
      if (!source.admitted()) throw fenced();
      const config = source.config();
      const remote = config.remotes.find((r) => r.id === params.id);
      if (!remote) throw unknown(params.id);
      // The remote the person reviewed (#1229): checked before anything is parsed, saved,
      // issued or contacted. Enrollment then uses this resolved entry throughout.
      if (params.expect !== undefined && bindingOf(remote) !== params.expect)
        throw new OrcaError(
          "DELEGATION_REFUSED",
          `Remote ${remote.id} changed since you reviewed it (its entry, credential, enrollment or pinned keys). Nothing was sent to it; review it again and enroll.`,
          { reason: "remote-changed", id: remote.id },
        );
      const bound =
        params.expect !== undefined
          ? credentialIdentity(remoteFiles(source.configDir, remote).credentialFile)
          : undefined;
      if (params.credential !== undefined && params.rotate)
        throw new OrcaError("CONFIG_INVALID", "A saved credential cannot be combined with issuing a new one.");
      const profile = remoteProfile(remote);
      const files = remoteFiles(source.configDir, remote);
      const workflows = delegatedWorkflows(config, remote.id);
      // A pasted credential stays in memory: enrollment proves it under its lock and saves it in
      // a generation file of its own only on the way to its commit, so a refusal leaves the
      // current enrollment and its credential exactly as they were.
      let token: string | undefined;
      let saveToken = false;
      if (params.credential !== undefined) {
        token = parseRemoteCredential(params.credential);
        if (token === undefined)
          throw new OrcaError(
            "CONFIG_INVALID",
            "That is not an ORCA credential. Paste the token, or the whole output of `orca-cli auth issue <name> --preset client --json` on the remote (its serverCommand).",
          );
        saveToken = true;
      }
      const rotate = params.rotate === true;
      // As the CLI decides: a credential on file is used as given (one pasted here before, in
      // its generation file, or one saved by hand at the configured path); without one the
      // remote issues it. Which one is on file is only looked at here to choose between using it
      // and issuing; the credential itself is read by enrollment under its lock, so another
      // enrollment that finishes first cannot leave this one proving a generation it replaced.
      const onFile =
        token === undefined &&
        !rotate &&
        (pastedToken(files.enrollmentFile) !== undefined || existsSync(files.credentialFile));
      const issue = token === undefined && !onFile;
      const warnings: string[] = [];
      if (!source.admitted()) throw fenced();
      await enrollRemote({
        remote,
        profile,
        knownHostsFile: files.knownHostsFile,
        file: files.enrollmentFile,
        workflows,
        receiptsDir: source.receiptsDir,
        ...(issue
          ? { issue: { principal: await source.principal(), rotate } }
          : token !== undefined
            ? { token, saveToken }
            : {
                stored: {
                  configured: () => {
                    if (!existsSync(files.credentialFile)) return undefined;
                    const token = readRemoteCredential(remote, files.credentialFile);
                    // Read under the enrollment lock: still the credential that was reviewed.
                    if (bound !== undefined && `id:${credentialIdOf(token)}` !== bound)
                      throw new OrcaError(
                        "DELEGATION_REFUSED",
                        `The credential saved for remote ${remote.id} changed since you reviewed it. Nothing was sent; review it again and enroll.`,
                        { reason: "remote-changed", id: remote.id },
                      );
                    return token;
                  },
                },
              }),
        hostKeys: params.hostKeys ?? [],
        jumpHostKeys: params.jumpHostKeys ?? [],
        warn: (message) => warnings.push(message),
        // The commit itself happens only while this daemon still holds the workspace's fence.
        beforeCommit: () => {
          if (!source.admitted()) throw fenced();
        },
        ...(source.tunnel ? { tunnel: source.tunnel } : {}),
      });
      return { remote: view(remote, config), warnings };
    },
  };
}
