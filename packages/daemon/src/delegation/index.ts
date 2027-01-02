/**
 * Delegating steps to another Orrery daemon (#883): the session factory that routes a
 * `type: orrery-daemon` agent to its remote, and everything about a remote that lives beside
 * this daemon's config.
 *
 * Per remote, beside the config file (all under `auth/`, which Orrery refuses to its agents):
 *
 * - `auth/remotes/<id>.token`: the bearer credential the remote daemon issued for this daemon
 *   (`orrery auth issue <principal> --json` there). Read at every session open, never logged.
 *   `credentialFile` moves it. A credential enrollment issued itself lives in its own
 *   generation file instead, `auth/remotes/<id>.<credential id>.token`, named by the record.
 * - `auth/remotes/<id>.known_hosts`: the remote's SSH host keys (and its jump host's), pinned
 *   only by `orrery remote enroll <id>`.
 * - `auth/remotes/<id>.json`: the enrollment record (`enrollment.ts`): the sealed keys, the
 *   workspace and principal the daemon there named, and the enrolled credential's id.
 * - `auth/remotes/<id>.<purpose>.json` and `<id>.<purpose>.<credential id>.token`: the record and
 *   credential of an enrollment for another purpose than delegation (#2011, `purposes.ts`), such
 *   as `dashboard`. Delegation never reads them; a reader for that purpose never holds the
 *   credential: `withLinkedDaemon` (`links.ts`) sends it for a link `enrolledLink` returned, and
 *   only to a daemon that first proved it is the enrolled workspace. The pins above are shared
 *   by every purpose.
 *
 * A remote that was never enrolled is refused before any connection. Each session opens its own
 * tunnel, trusting only the enrolled keys, and closes it with the session, so a session's slot
 * (#873) is held exactly while its ssh processes live. What each session asked the remote to run
 * is recorded under the store's `delegations/` (`receipts.ts`); what a parent run left there when
 * it ended is settled by the daemon itself (`cleanup.ts`).
 */
import { readFileSync, statSync } from "node:fs";
import { dirname, isAbsolute, resolve } from "node:path";
import { createHash } from "node:crypto";
import { OrreryError, type AgentSpec, type OrreryConfig, type PeerService, type RemoteDaemonSpec } from "@orrery/core";
import { TAILNET_TURN_ON, tailnetEnabled } from "@orrery/protocol/tailnet";
import {
  codexAppServerRefused,
  codexExecGateRefused,
  nativeToolHookRefused,
  type AgentSession,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  ConnectionProfileSchema,
  SshTunnel,
  TunnelRefusal,
  type ConnectionProfile,
  type TunnelRefusalCode,
} from "@orrery/protocol/remote-access";
import { delegationRefusal, openDaemonSession, type DelegationTransport } from "./daemon-session.js";
import {
  credentialIdOf,
  enrollmentFile,
  enrollmentInProgress,
  readEnrollment,
  routeOf,
  sameRoute,
  tailnetDial,
  type Enrollment,
} from "./enrollment.js";
import { DelegationReceipts, type DelegationBinding } from "./receipts.js";
import type { ReachOptions } from "./remote-reach.js";

export {
  takesBridge,
  delegationRefusal,
  DELEGATION_METHODS,
  openDaemonSession,
  recordsOrigin,
  takesGitRef,
  type DelegationRefusalReason,
  type DelegationTransport,
  type OpenDaemonSessionOptions,
} from "./daemon-session.js";
export { RemoteDaemonClient, RemoteFault, RemoteUnreachable } from "./remote-client.js";
export { RemoteCapacity } from "./capacity.js";
export {
  DelegationActivity,
  startDelegationCleanup,
  type DelegationCleanup,
  type DelegationCleanupOptions,
} from "./cleanup.js";
import type { DelegationActivity } from "./cleanup.js";
import type { RemoteCapacity } from "./capacity.js";
export {
  delegationKey,
  DelegationReceipts,
  DelegationReceiptSchema,
  ReceiptConflict,
  type DelegationBinding,
  type DelegationReceipt,
  type ParentActive,
} from "./receipts.js";
export {
  credentialIdOf,
  enrollmentFile,
  durableEnrollment,
  enrollmentInProgress,
  enrollRemote,
  EnrollmentSchema,
  pendingRevokeFile,
  purposeEnrollmentFile,
  readEnrollment,
  readPendingRevokes,
  tokenFileName,
  unenrollRemote,
  type Enrollment,
  type EnrollOptions,
  type Unenrolled,
  type UnenrollOptions,
} from "./enrollment.js";
export {
  assertPurposeEnabled,
  DEFAULT_PURPOSE,
  ENROLLMENT_PURPOSES,
  isEnrollmentPurpose,
  issuingPrincipal,
  PURPOSES,
  type EnrollmentPurpose,
  type NamedPurpose,
  type PurposeSpec,
} from "./purposes.js";
export {
  enrolledLink,
  linkTunnel,
  purposeFiles,
  verifyLinkedDaemon,
  withLinkedDaemon,
  type EnrolledLink,
  type LinkCheckOptions,
  type PurposeFiles,
} from "./links.js";
export type { ReachOptions } from "./remote-reach.js";
export { remotesModel, type RemotesModel, type RemotesSource } from "./remotes-model.js";

/** Tunnel refusals that only the person can fix; a retry would meet them again. */
const PERMANENT_TUNNEL: ReadonlySet<TunnelRefusalCode> = new Set([
  "ssh-missing",
  "host-key-changed",
  "host-key-missing",
  "pin-write-failed",
  "auth-failed",
]);

/**
 * The tailnet node a remote is bound to (#1229), named by `tailnet.name` or else `destination`'s
 * host, lowercased as MagicDNS names are; undefined for an unbound remote.
 */
export function tailnetOf(remote: RemoteDaemonSpec): { node: string; name: string } | undefined {
  if (!remote.tailnet) return undefined;
  const name = remote.tailnet.name ?? remote.destination.slice(remote.destination.lastIndexOf("@") + 1);
  return { node: remote.tailnet.node, name: name.toLowerCase() };
}

/** The shared connection profile for a configured remote, or why it is not one. */
export function remoteProfile(remote: RemoteDaemonSpec): ConnectionProfile {
  // A tailnet binding (#1229) is only dialled with the experimental flag on: never ignored, so a
  // build without it refuses the remote instead of dialling the typed host.
  if (remote.tailnet && !tailnetEnabled())
    throw delegationRefusal(
      remote.id,
      "profile-invalid",
      `remotes[${remote.id}]: tailnet: binding a remote to a tailnet node needs the tailnet-hosts feature. ${TAILNET_TURN_ON}`,
    );
  const parsed = ConnectionProfileSchema.safeParse({
    id: remote.id,
    name: remote.name ?? remote.id,
    destination: remote.destination,
    ...(remote.sshPort !== undefined ? { sshPort: remote.sshPort } : {}),
    ...(remote.identityFile !== undefined ? { identityFile: remote.identityFile } : {}),
    ...(remote.jump ? { jump: remote.jump } : {}),
    ...(remote.remotePort !== undefined ? { remotePort: remote.remotePort } : {}),
    ...(remote.serverCommand !== undefined ? { serverCommand: remote.serverCommand } : {}),
    ...(remote.serverConfig !== undefined ? { serverConfig: remote.serverConfig } : {}),
    ...(remote.tailnet ? { tailnet: tailnetOf(remote)! } : {}),
  });
  if (!parsed.success)
    throw delegationRefusal(
      remote.id,
      "profile-invalid",
      `remotes[${remote.id}]: ${parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; ")}`,
    );
  return parsed.data;
}

/** Problems with the configured remotes, as `path: message` lines for config validation. */
export function validateRemotes(config: Pick<OrreryConfig, "remotes">): string[] {
  const problems: string[] = [];
  for (const remote of config.remotes)
    try {
      remoteProfile(remote);
    } catch (error) {
      problems.push((error as Error).message);
    }
  return problems;
}

export interface RemoteFiles {
  credentialFile: string;
  knownHostsFile: string;
  enrollmentFile: string;
}

/** Where a remote's credential and pinned host key live, beside the config. */
export function remoteFiles(configDir: string, remote: RemoteDaemonSpec): RemoteFiles {
  const credential = remote.credentialFile ?? `auth/remotes/${remote.id}.token`;
  return {
    credentialFile: isAbsolute(credential) ? credential : resolve(configDir, credential),
    knownHostsFile: resolve(configDir, "auth", "remotes", `${remote.id}.known_hosts`),
    enrollmentFile: enrollmentFile(configDir, remote.id),
  };
}

const TOKEN = /^orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}$/;

/** The remote's credential, or a refusal saying how to provide one. Never echoes the file. */
export function readRemoteCredential(remote: RemoteDaemonSpec, file: string): string {
  const missing = (detail: string) =>
    delegationRefusal(
      remote.id,
      "credential-missing",
      `No usable credential for remote ${remote.id} (${detail}). Run \`orrery remote enroll ${remote.id} --issue\` here to have the remote issue one over ssh, or on the remote run \`orrery auth issue <name> --preset client --json\` and save its token to ${file}, readable only by this user.`,
    );
  let text: string;
  try {
    if (process.platform !== "win32" && (statSync(file).mode & 0o077) !== 0)
      throw missing("the file is readable by other users");
    text = readFileSync(file, "utf8");
  } catch (error) {
    if (error instanceof OrreryError) throw error;
    throw missing("the file cannot be read");
  }
  const token = parseRemoteCredential(text);
  if (token === undefined) throw missing("it does not hold an Orrery token");
  return token;
}

/**
 * The Orrery token in a saved credential: a bare token, or `orrery auth issue --json`'s output
 * saved as is. Undefined when there is none. Never echoes the text.
 */
export function parseRemoteCredential(text: string): string | undefined {
  let token = text.trim();
  if (token.startsWith("{"))
    try {
      const field = (JSON.parse(token) as { token?: unknown }).token;
      token = typeof field === "string" ? field : "";
    } catch {
      token = "";
    }
  return TOKEN.test(token) ? token : undefined;
}

/**
 * What a session's receipts are bound to: the enrolled scope and credential, the enrollment
 * itself (a re-enrollment is another binding), the workflow, the parent run's configuration
 * generation, and the remote endpoint and prompt variable.
 */
export function delegationBinding(
  enrollment: Enrollment,
  profile: ConnectionProfile,
  agent: Pick<AgentSpec, "workflow" | "promptVar" | "gitRef">,
  configGeneration: string,
): DelegationBinding {
  const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
  return {
    workspaceId: enrollment.workspaceId,
    principalId: enrollment.principalId,
    credentialId: enrollment.credentialId,
    workflowId: agent.workflow!,
    configGeneration,
    enrollment: digest(enrollment),
    target: digest({
      destination: profile.destination,
      sshPort: profile.sshPort ?? null,
      jump: profile.jump ?? null,
      remotePort: profile.remotePort ?? null,
      serverCommand: profile.serverCommand ?? null,
      serverConfig: profile.serverConfig ?? null,
      // Only when bound (#1229), so every other binding keeps its digest.
      ...(profile.tailnet ? { tailnet: profile.tailnet.node } : {}),
      promptVar: agent.promptVar ?? "prompt",
      // Only when set, so a binding made before refs existed keeps its digest.
      ...(agent.gitRef !== undefined ? { gitRef: agent.gitRef } : {}),
    }),
  };
}

/** The credential file an enrollment binds: an issued generation's own file, else the configured one. */
export function enrolledCredentialFile(files: RemoteFiles, enrollment: Enrollment): string {
  return enrollment.tokenFile ? resolve(dirname(files.enrollmentFile), enrollment.tokenFile) : files.credentialFile;
}

/** The remote's enrollment record, or a refusal saying how to enroll it. */
export function enrolled(remote: RemoteDaemonSpec, files: RemoteFiles): Enrollment {
  let record: Enrollment | undefined;
  try {
    record = readEnrollment(files.enrollmentFile);
  } catch {
    throw delegationRefusal(
      remote.id,
      "not-enrolled",
      `The enrollment record for remote ${remote.id} (${files.enrollmentFile}) cannot be read. Run \`orrery remote enroll ${remote.id}\` again.`,
    );
  }
  if (!record || record.profile !== remote.id)
    throw delegationRefusal(
      remote.id,
      "not-enrolled",
      `Remote ${remote.id} is not enrolled, so this daemon does not send it a credential. Run \`orrery remote enroll ${remote.id}\` once to pin its host keys and check its credential.`,
    );
  return record;
}

/** An SSH tunnel as the session's transport. */
export function tunnelTransport(tunnel: SshTunnel): DelegationTransport {
  let permanent: TunnelRefusalCode | undefined;
  return {
    connect: () => {
      try {
        return tunnel.connect();
      } catch (error) {
        if (error instanceof TunnelRefusal && PERMANENT_TUNNEL.has(error.code)) permanent = error.code;
        throw error;
      }
    },
    failed: () => {
      const state = tunnel.state;
      if (state.phase === "failed" && PERMANENT_TUNNEL.has(state.refusal)) permanent = state.refusal;
      return permanent ? "tunnel" : undefined;
    },
    close: () => tunnel.close(),
  };
}

export interface DelegationOptions {
  /** The config's remotes, read at each open so an applied config edit takes effect. */
  remotes: () => readonly RemoteDaemonSpec[];
  configDir: string;
  /** Where delegation receipts are kept: the store's `delegations/`. */
  receiptsDir: string;
  /** Test seam: the tunnel for a profile (always pinned-only, expecting the enrolled keys). */
  tunnel?: (profile: ConnectionProfile, files: RemoteFiles, enrollment: Enrollment) => SshTunnel;
  /** Test seam: how often a running remote run is read. */
  pollMs?: number;
  /** How long a session open waits for an enrollment of its remote to finish. Default 2 min. */
  enrollmentWaitMs?: number;
  /** This daemon's workspace id, stated as each delegated run's origin (#883). */
  workspaceId?: () => Promise<string>;
  /** Told each remote's session cap at every open (#884), for the engine's slot queue. */
  capacity?: RemoteCapacity;
  /**
   * Told when a remote became reachable or unreachable, or refused a delegated step (#1947): the
   * daemon's `remote.changed` lifecycle record. Fixed codes and ids only (`RemoteChange`).
   */
  onRemoteChanged?: ((change: RemoteChange) => void) | undefined;
  /**
   * This daemon's peer service (#376; experimental `peer-collaboration`), read at each open: a
   * delegated step in a collaboration group bridges its remote run's participants into it.
   */
  peers?: (() => PeerService | undefined) | undefined;
  /** Told of each session opened (#2606): the clean-up leaves its parent run's work alone until it ends. */
  activity?: DelegationActivity | undefined;
}

/**
 * A remote's state as a session open found it (#1947): `reachable` once a session opened,
 * `unreachable` when it could not be reached, `refused` when a step was refused. Reachability is
 * told only when it changes; a refusal every time, with the run it refused. `reasonCode` is
 * Orrery's own fixed code (a `DelegationRefusalReason`, a tunnel refusal code or `transport`),
 * never a message, an address or anything the remote said.
 */
export interface RemoteChange {
  readonly remoteId: string;
  readonly state: "reachable" | "unreachable" | "refused";
  readonly reasonCode?: string | undefined;
  /** The parent run whose step was refused; only with `refused`. */
  readonly runId?: string | undefined;
}

const FIXED_CODE = /^[a-z][a-z0-9-]{0,63}$/;

/** What a failed session open says about its remote, or nothing (a cancel, a fault of this daemon's). */
export function remoteChangeOf(remoteId: string, error: unknown, runId?: string): RemoteChange | undefined {
  if (!(error instanceof OrreryError)) return undefined;
  const details = (error.details ?? {}) as { reason?: unknown; tunnel?: unknown };
  const code = (value: unknown, fallback: string) =>
    typeof value === "string" && FIXED_CODE.test(value) ? value : fallback;
  if (error.code === "DELEGATION_REFUSED")
    return {
      remoteId,
      state: "refused",
      reasonCode: code(details.reason, "refused"),
      ...(runId !== undefined ? { runId } : {}),
    };
  if (error.code === "AGENT_TRANSPORT")
    return { remoteId, state: "unreachable", reasonCode: code(details.tunnel, "transport") };
  return undefined;
}

/** What the engine says a session is opened for (`SessionOrigin` in `@orrery/engine`). */
export interface DelegationOrigin {
  runId: string;
  generationId?: string;
  remotes?: readonly RemoteDaemonSpec[];
  /** Set when this open picked a member of this pool (#1237), never for a bound retry: see `requireWorkflow`. */
  pool?: string;
  /** With `pool`: throws once the picked member began draining (#1237). See `beforeAdmit`. */
  checkPick?: () => void;
}
export type SessionFactoryLike = (options: OpenSessionOptions & { origin?: DelegationOrigin }) => Promise<AgentSession>;

/**
 * The remote an earlier attempt of a delegation went to (#1237), from its receipt, for the
 * engine's `delegatedMember`: a pool step that has one goes back there. A receipt that cannot
 * be read throws, as everywhere else: never guess where a delegation went.
 */
export function receiptMember(receiptsDir: string): (runId: string, delegationId: string) => string | undefined {
  const receipts = new DelegationReceipts(receiptsDir);
  return (runId, delegationId) => receipts.read(runId, delegationId)?.profile;
}

/**
 * Wrap a session factory so `type: orrery-daemon` agents open a session on their remote daemon
 * and every other agent goes to `base` unchanged.
 */
export function delegatingSessionFactory(base: SessionFactoryLike, options: DelegationOptions): SessionFactoryLike {
  const receipts = new DelegationReceipts(options.receiptsDir);
  /** Each remote's reachability as last told, so only a change is told again. */
  const reachability = new Map<string, "reachable" | "unreachable">();
  const tell = (change: RemoteChange) => {
    if (!options.onRemoteChanged) return;
    if (change.state !== "refused") {
      if (reachability.get(change.remoteId) === change.state) return;
      reachability.set(change.remoteId, change.state);
    }
    try {
      options.onRemoteChanged(change);
    } catch {
      // A listener's failure is its own: the session open goes on as it was.
    }
  };
  const openDelegated = openRemote(receipts, options);
  return async (open) => {
    if (open.agent.type !== "orrery-daemon") return base(open);
    const remoteId = open.agent.pool === undefined ? open.agent.profile : undefined;
    try {
      const session = await openDelegated(open);
      if (remoteId !== undefined) tell({ remoteId, state: "reachable" });
      return session;
    } catch (error) {
      const change = remoteId === undefined ? undefined : remoteChangeOf(remoteId, error, open.origin?.runId);
      if (change) tell(change);
      throw error;
    }
  };
}

/**
 * A remote's enrollment and the credential that was enrolled, checked before ssh starts. A refusal
 * says what a person has to do.
 */
function enrolledRemote(
  remote: RemoteDaemonSpec,
  profile: ConnectionProfile,
  files: RemoteFiles,
): { enrollment: Enrollment; token: string } {
  const { id } = remote;
  // The record first: it names the credential generation (an issued one's own file), so a
  // re-enrollment that has not committed yet never changes what this session sends.
  const enrollment = enrolled(remote, files);
  const token = readRemoteCredential(remote, enrolledCredentialFile(files, enrollment));
  // The bearer goes only where enrollment proved it belongs: this route, these keys, this
  // credential. Each is checked before ssh starts.
  if (!sameRoute(routeOf(profile), enrollment.route))
    throw delegationRefusal(
      id,
      "not-enrolled",
      `Remote ${id} is configured to a different address, port or jump host than it was enrolled over. Nothing was sent. Run \`orrery remote enroll ${id}\` to enroll the new route.`,
    );
  if (credentialIdOf(token) !== enrollment.credentialId)
    throw delegationRefusal(
      id,
      "not-enrolled",
      `The credential for remote ${id} is not the one it was enrolled with. Run \`orrery remote enroll ${id}\` to enroll it.`,
    );
  return { enrollment, token };
}

/** The tunnel to an enrolled remote: only its enrolled host keys are taken. */
function remoteTunnel(
  dial: DelegationOptions["tunnel"],
  profile: ConnectionProfile,
  files: RemoteFiles,
  enrollment: Enrollment,
): SshTunnel {
  return (
    dial?.(profile, files, enrollment) ??
    new SshTunnel({
      profile,
      knownHostsFile: files.knownHostsFile,
      pinnedOnly: true,
      expectKeys: enrollment.keys,
      ...tailnetDial(profile),
    })
  );
}

/** How `delegatedWorkspaces` reaches a delegated step's remote (#2543), with a session's own checks. */
export function remoteReach(options: Pick<DelegationOptions, "remotes" | "configDir" | "tunnel">): ReachOptions {
  return {
    remotes: options.remotes,
    ready: (remote) => {
      const profile = remoteProfile(remote);
      const files = remoteFiles(options.configDir, remote);
      const { enrollment, token } = enrolledRemote(remote, profile, files);
      const tunnel = remoteTunnel(options.tunnel, profile, files, enrollment);
      const { workspaceId, principalId } = enrollment;
      return { token, tunnel, transport: tunnelTransport(tunnel), workspaceId, principalId };
    },
  };
}

/**
 * Connect to an enrolled remote: its record, the credential it names and a tunnel over its pinned
 * keys. Refuses before ssh starts when any of them is not what enrollment proved. `stop` gives up a
 * tunnel that is still being opened.
 */
export async function connectEnrolled(
  remote: RemoteDaemonSpec,
  profile: ConnectionProfile,
  files: RemoteFiles,
  dial: DelegationOptions["tunnel"],
  stop?: AbortSignal,
): Promise<{ enrollment: Enrollment; token: string; transport: DelegationTransport }> {
  const { id } = remote;
  const { enrollment, token } = enrolledRemote(remote, profile, files);
  const tunnel = remoteTunnel(dial, profile, files, enrollment);
  const giveUp = () => void tunnel.close().catch(() => undefined);
  stop?.addEventListener("abort", giveUp, { once: true });
  try {
    await tunnel.open();
  } catch (error) {
    await tunnel.close().catch(() => undefined);
    const code = error instanceof TunnelRefusal ? error.code : "ssh-failed";
    if (PERMANENT_TUNNEL.has(code))
      throw delegationRefusal(id, "tunnel", `SSH to remote ${id} was refused: ${(error as Error).message}`, {
        tunnel: code,
      });
    throw new OrreryError("AGENT_TRANSPORT", `SSH to remote ${id} failed: ${(error as Error).message}`, {
      profile: id,
      tunnel: code,
    });
  } finally {
    stop?.removeEventListener("abort", giveUp);
  }
  return { enrollment, token, transport: tunnelTransport(tunnel) };
}

/** Open one delegated session: the remote's profile, enrollment, credential, tunnel and session. */
function openRemote(receipts: DelegationReceipts, options: DelegationOptions): SessionFactoryLike {
  return async (open) => {
    // Config refuses this combination; a spec built another way is refused before any dispatch.
    const refused =
      nativeToolHookRefused(open.agent, "remote-delegation") ??
      codexExecGateRefused(open.agent, "remote-delegation") ??
      codexAppServerRefused(open.agent, "remote-delegation");
    if (refused) throw refused;
    if (open.agent.pool !== undefined)
      // The engine opens a pool agent's session with the member its slot was granted on as
      // `profile` (#1237). A spec that still names its pool chose no member: never guess one.
      throw delegationRefusal(
        open.agent.pool,
        "profile-invalid",
        `Agent ${open.agent.id} reached the delegating session with pool ${open.agent.pool} and no chosen member. Nothing was sent.`,
      );
    const id = open.agent.profile!;
    // The remotes of the generation the parent run is bound to, not of whichever is current.
    const remote = (open.origin?.remotes ?? options.remotes()).find((r) => r.id === id);
    if (!remote) throw delegationRefusal(id, "profile-invalid", `no remotes[] entry has id ${id}`);
    const profile = remoteProfile(remote);
    const files = remoteFiles(options.configDir, remote);
    // An enrollment under way may replace the record: wait for it, so this session binds the
    // generation it leaves active.
    const waitUntil = Date.now() + (options.enrollmentWaitMs ?? 120_000);
    while (enrollmentInProgress(files.enrollmentFile)) {
      if (Date.now() > waitUntil)
        throw delegationRefusal(
          id,
          "enrollment-in-progress",
          `Remote ${id} is being enrolled and that has not finished. Nothing was sent. If none is running, remove ${files.enrollmentFile}.lock.`,
        );
      await new Promise((r) => setTimeout(r, 250));
    }
    const { enrollment, token, transport } = await connectEnrolled(remote, profile, files, options.tunnel);
    // A workspace id that cannot be read leaves the origin out; the run is still delegated.
    const originWorkspaceId = await options.workspaceId?.().catch(() => undefined);
    const binding = delegationBinding(enrollment, profile, open.agent, open.origin?.generationId ?? "unversioned");
    const session = await openDaemonSession({
      agent: open.agent,
      host: open.host,
      cwd: open.cwd,
      profile: id,
      remoteName: profile.name,
      ...(open.origin?.pool !== undefined ? { requireWorkflow: true } : {}),
      ...(open.origin?.pool !== undefined && open.origin.checkPick ? { beforeAdmit: open.origin.checkPick } : {}),
      transport,
      token,
      binding,
      receipts,
      enrollment: {
        inProgress: () => enrollmentInProgress(files.enrollmentFile),
        current: () => {
          try {
            const now = readEnrollment(files.enrollmentFile);
            return (
              now !== undefined && delegationBinding(now, profile, open.agent, "-").enrollment === binding.enrollment
            );
          } catch {
            return false;
          }
        },
      },
      ...(originWorkspaceId ? { originWorkspaceId } : {}),
      ...(open.askPermission ? { askPermission: (req, invocation) => open.askPermission!(req, invocation) } : {}),
      ...(open.logger ? { logger: open.logger } : {}),
      ...(open.clock ? { clock: open.clock } : {}),
      ...(options.pollMs ? { pollMs: options.pollMs } : {}),
      ...(options.capacity ? { onCapacity: (max) => options.capacity!.learn(id, max) } : {}),
      ...(() => {
        const peers = options.peers?.();
        return peers ? { peers } : {};
      })(),
    });
    options.activity?.opened(id, open.origin?.runId, session.terminated ?? session.closed);
    return session;
  };
}
