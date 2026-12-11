/**
 * `remotes.list` and `remotes.enroll` (#1206, protocol 2.13): delegation remotes enrolled by the
 * daemon that owns the workspace.
 *
 * `orrery remote enroll` writes the enrollment files from a separate CLI process, which a
 * workspace the desktop app set up in first-run refuses ("First-run mutation requires owned
 * daemon admission"): only the daemon the app launched holds that workspace's writer fence. This
 * is the same enrollment run inside that daemon. It takes the same enrollment lock, makes the
 * same host-key and credential checks and writes the same files, so the CLI and the app can
 * never enroll one remote at once, and every later delegation trusts only the record either
 * leaves. Before it writes anything it requires the fence to be still held (`admitted`).
 */
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import {
  featureEnabled,
  OrreryError,
  workflowsDelegatedTo,
  type OrreryConfig,
  type RemoteDaemonSpec,
} from "@orrery/core";
import type {
  RemoteEnrollmentView,
  RemotesBindingParams,
  RemotesBindingResult,
  RemotesTailnetBindingResult,
  RemotesEnrollParams,
  RemotesEnrollResult,
  RemotesListResult,
  RemoteView,
} from "@orrery/protocol";
import type { SshTunnel } from "@orrery/protocol/remote-access";
import {
  credentialIdOf,
  durableEnrollment,
  enrollmentFile,
  enrollRemote,
  type EnrollmentPurpose,
  pinFingerprints,
  readEnrollment,
  readIssuedToken,
  routeOf,
  sameRoute,
} from "./enrollment.js";
import { parseRemoteCredential, readRemoteCredential, remoteFiles, remoteProfile, tailnetOf } from "./index.js";

export interface RemotesSource {
  configDir: string;
  /** The active generation's remotes and agents: the ones delegation uses. */
  config: () => Pick<OrreryConfig, "remotes" | "agents"> & Partial<Pick<OrreryConfig, "pools">>;
  /** This daemon's delegation receipts (the store's `delegations/`). */
  receiptsDir: string;
  /** The principal a remote issues this workspace's credential to (`delegate-<workspace id>`). */
  principal: () => Promise<string>;
  /**
   * The principal a remote issues this workspace's coordinator credential to
   * (`coordinator-<workspace id>`, #1898). Absent: `remotes.enroll` refuses `purpose: "coordinator"`.
   */
  coordinatorPrincipal?: () => Promise<string>;
  /**
   * Whether this daemon may write the workspace now. For a workspace the desktop app set up in
   * first-run, whether this process still holds its writer fence; otherwise always true.
   */
  admitted: () => boolean;
  /** Test seam: the enrolling tunnel. */
  tunnel?: (knownHostsFile: string, pinnedOnly: boolean) => SshTunnel;
  /**
   * Test seam (#1229): runs once the reviewed binding is verified (`"verified"`), and again
   * under the enrollment lock just before the credential is resolved there again (`"locked"`).
   */
  onCredentialCheck?: (stage: "verified" | "locked") => void;
}

/**
 * Which credential an enrollment would use, from one read (#1229): one a pasted enrollment
 * saved in its own generation file, else the one at the configured credential path, else none,
 * so the remote is to issue one. With each, the file it is in and its public id (or what is
 * there instead). Never the secret.
 */
interface CredentialResolution {
  source: "pasted" | "saved" | "to-issue";
  /** The configured credential path, resolved. */
  file: string;
  /** What that file holds: `id:<credential id>`, `none`, `unreadable` or `invalid`. */
  saved: string;
  /** The pasted generation's credential: `id:<credential id>` or `none`. */
  pasted: string;
}

function resolveCredential(files: { credentialFile: string; enrollmentFile: string }): CredentialResolution {
  const token = pastedToken(files.enrollmentFile);
  const pasted = token === undefined ? "none" : `id:${credentialIdOf(token)}`;
  const saved = credentialIdentity(files.credentialFile);
  return {
    source: pasted !== "none" ? "pasted" : saved !== "none" ? "saved" : "to-issue",
    file: files.credentialFile,
    saved,
    pasted,
  };
}

const sameResolution = (a: CredentialResolution, b: CredentialResolution) =>
  a.source === b.source && a.file === b.file && a.saved === b.saved && a.pasted === b.pasted;

export interface RemotesModel {
  list(): RemotesListResult;
  /** One remote as it resolves now, with its binding (#1229). */
  binding(params: RemotesBindingParams): RemotesBindingResult;
  /**
   * The same, with the tailnet node the remote is bound to (#1229, protocol 2.21). The only read a
   * bound remote is reviewed through: `binding` refuses it.
   */
  tailnetBinding(params: RemotesBindingParams): RemotesTailnetBindingResult;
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
  config: Pick<OrreryConfig, "agents"> & Partial<Pick<OrreryConfig, "pools">>,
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

function enrollmentView(
  remote: RemoteDaemonSpec,
  file: string,
  purpose: EnrollmentPurpose = "delegation",
): RemoteEnrollmentView {
  let record;
  try {
    record = readEnrollment(file, purpose);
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
    ...(record.expiresAt !== undefined ? { expiresAt: record.expiresAt } : {}),
  };
}

/** The coordinator enrollment's view (#1898): only with the `coordinator` flag on. */
function coordinatorView(configDir: string, remote: RemoteDaemonSpec): { coordinator?: RemoteEnrollmentView } {
  if (!featureEnabled("coordinator")) return {};
  return { coordinator: enrollmentView(remote, enrollmentFile(configDir, remote.id, "coordinator"), "coordinator") };
}

export function remotesModel(source: RemotesSource): RemotesModel {
  const view = (
    remote: RemoteDaemonSpec,
    config: Pick<OrreryConfig, "agents"> & Partial<Pick<OrreryConfig, "pools">>,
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
      ...coordinatorView(source.configDir, remote),
    };
  };
  /**
   * Everything an enrollment of `remote` would use, hashed (#1229): the whole configured entry
   * (route, jump host, server command and config, identity file, credential path), where its
   * credential file resolves and the public id of the credential there, the credential a pasted
   * enrollment saved, what the enrollment record says, and the pins. Any change gives another.
   */
  const bindingOf = (
    remote: RemoteDaemonSpec,
    credential: CredentialResolution = resolveCredential(remoteFiles(source.configDir, remote)),
  ): string => {
    const files = remoteFiles(source.configDir, remote);
    const shape = canonical({
      remote,
      credential,
      enrollment: enrollmentView(remote, files.enrollmentFile),
      // The coordinator's own enrollment, with the flag on (#1898): what a coordinator enrollment
      // reviewed. Absent with it off, so every binding reads as it always did.
      ...coordinatorView(source.configDir, remote),
      pinned: pinFingerprints(files.knownHostsFile),
      jumpPinned: remote.jump ? pinFingerprints(`${files.knownHostsFile}.jump`) : [],
    });
    return `sha256:${createHash("sha256").update(JSON.stringify(shape)).digest("hex")}`;
  };
  const unknown = (id: string) =>
    new OrreryError(
      "CONFIG_INVALID",
      `No remotes[] entry in the active configuration has id ${id}. Add it, save and apply, then enroll.`,
      { id },
    );
  const tailnetBound = (id: string) =>
    new OrreryError(
      "DELEGATION_REFUSED",
      `Remote ${id} is bound to a machine on your tailnet, and this app cannot read that binding. Nothing was sent to it. Update the app, or enroll it with \`orrery remote enroll ${id}\`.`,
      { reason: "tailnet-bound", id },
    );
  const fenced = () =>
    new OrreryError(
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
      // A client that reads only this cannot see the node, so it would pick host keys by the
      // name in `destination`, which may now be another machine (#1229): it does not review it.
      if (remote.tailnet) throw tailnetBound(remote.id);
      return { remote: view(remote, config), binding: bindingOf(remote) };
    },
    tailnetBinding(params) {
      const config = source.config();
      const remote = config.remotes.find((r) => r.id === params.id);
      if (!remote) throw unknown(params.id);
      return {
        remote: view(remote, config),
        binding: bindingOf(remote),
        ...(remote.tailnet ? { tailnet: tailnetOf(remote)! } : {}),
      };
    },
    async enroll(params) {
      if (!source.admitted()) throw fenced();
      const config = source.config();
      const remote = config.remotes.find((r) => r.id === params.id);
      if (!remote) throw unknown(params.id);
      const files = remoteFiles(source.configDir, remote);
      const changed = () =>
        new OrreryError(
          "DELEGATION_REFUSED",
          `Remote ${remote.id} changed since you reviewed it (its entry, credential, enrollment or pinned keys). Nothing was sent to it; review it again and enroll.`,
          { reason: "remote-changed", id: remote.id },
        );
      // Which credential this enrollment uses, read once (#1229): the binding is verified over
      // exactly this resolution, the choice between a saved, a pasted and an issued credential
      // is made from it, and it must still hold before the remote is asked to issue and again
      // under the enrollment lock, before anything is sent.
      const resolved = resolveCredential(files);
      // The remote the person reviewed: checked before anything is parsed, saved, issued or
      // contacted. Enrollment then uses this resolved entry throughout.
      const reviewed = params.expect !== undefined;
      // A remote bound to a tailnet node is enrolled only as reviewed through `tailnetBinding`,
      // whose node the client's advertised keys came from (#1229).
      if (remote.tailnet && !reviewed) throw tailnetBound(remote.id);
      if (reviewed && bindingOf(remote, resolved) !== params.expect) throw changed();
      source.onCredentialCheck?.("verified");
      const stillResolved = () => {
        if (reviewed && !sameResolution(resolveCredential(files), resolved)) throw changed();
      };
      if (params.credential !== undefined && params.rotate)
        throw new OrreryError("CONFIG_INVALID", "A saved credential cannot be combined with issuing a new one.");
      const profile = remoteProfile(remote);
      if (params.purpose === "coordinator") {
        // The coordinator's own enrollment (#1897, #1898): always issued by the remote over the
        // pinned ssh, in its own record beside delegation's, which it never touches.
        if (!featureEnabled("coordinator") || !source.coordinatorPrincipal)
          throw new OrreryError(
            "DELEGATION_REFUSED",
            `Enrolling remote ${remote.id} for the coordinator needs the incubating coordinator feature on this daemon.`,
            { reason: "not-enrolled", id: remote.id, purpose: "coordinator" },
          );
        if (params.credential !== undefined)
          throw new OrreryError(
            "CONFIG_INVALID",
            "A coordinator credential is always issued by the remote over the verified ssh; it is never pasted.",
          );
        const warnings: string[] = [];
        if (!source.admitted()) throw fenced();
        stillResolved();
        await enrollRemote({
          remote,
          profile,
          knownHostsFile: files.knownHostsFile,
          file: enrollmentFile(source.configDir, remote.id, "coordinator"),
          purpose: "coordinator",
          workflows: [],
          receiptsDir: source.receiptsDir,
          issue: { principal: await source.coordinatorPrincipal(), rotate: params.rotate === true },
          hostKeys: params.hostKeys ?? [],
          jumpHostKeys: params.jumpHostKeys ?? [],
          warn: (message) => warnings.push(message),
          locked: () => {
            source.onCredentialCheck?.("locked");
            // The reviewed remote, coordinator enrollment and pins still hold under the lock.
            if (reviewed && bindingOf(remote) !== params.expect) throw changed();
          },
          beforeCommit: () => {
            if (!source.admitted()) throw fenced();
          },
          ...(source.tunnel ? { tunnel: source.tunnel } : {}),
        });
        return { remote: view(remote, config), warnings };
      }
      const workflows = delegatedWorkflows(config, remote.id);
      // A pasted credential stays in memory: enrollment proves it under its lock and saves it in
      // a generation file of its own only on the way to its commit, so a refusal leaves the
      // current enrollment and its credential exactly as they were.
      let token: string | undefined;
      let saveToken = false;
      if (params.credential !== undefined) {
        token = parseRemoteCredential(params.credential);
        if (token === undefined)
          throw new OrreryError(
            "CONFIG_INVALID",
            "That is not an Orrery credential. Paste the token, or the whole output of `orrery auth issue <name> --preset client --json` on the remote (its serverCommand).",
          );
        saveToken = true;
      }
      const rotate = params.rotate === true;
      // As the CLI decides: a credential on file is used as given (one pasted here before, in
      // its generation file, or one saved by hand at the configured path); without one the
      // remote issues it. Which one is on file is only looked at here to choose between using it
      // and issuing; the credential itself is read by enrollment under its lock, so another
      // enrollment that finishes first cannot leave this one proving a generation it replaced.
      // Decided from the one resolution read above, never from another look at the files.
      const onFile = token === undefined && !rotate && resolved.source !== "to-issue";
      const issue = token === undefined && !onFile;
      const warnings: string[] = [];
      if (!source.admitted()) throw fenced();
      // Before the issuing principal is asked or the lock is taken: still that resolution.
      stillResolved();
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
                    // Read under the enrollment lock. With a reviewed binding, what is there
                    // (or not) must be what was resolved: a file that disappeared refuses here
                    // like one whose credential changed, rather than reading as "none on file".
                    const present = existsSync(files.credentialFile);
                    if (reviewed && !present && resolved.saved !== "none") throw changed();
                    if (!present) return undefined;
                    const token = readRemoteCredential(remote, files.credentialFile);
                    if (reviewed && `id:${credentialIdOf(token)}` !== resolved.saved) throw changed();
                    return token;
                  },
                },
              }),
        hostKeys: params.hostKeys ?? [],
        jumpHostKeys: params.jumpHostKeys ?? [],
        warn: (message) => warnings.push(message),
        // First under the lock, before any ssh or issuance: the credential resolution is still
        // the reviewed one (source, file and ids, including a file that appeared or went).
        locked: () => {
          source.onCredentialCheck?.("locked");
          stillResolved();
        },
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
