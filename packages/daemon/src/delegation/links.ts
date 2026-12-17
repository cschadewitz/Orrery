/**
 * An enrolled link to another daemon, for a purpose (#2011): what a reader on this daemon needs
 * before it may send that remote the purpose's credential, and the checks made on every
 * connection before the credential is sent and before anything is read.
 *
 * Delegation sessions make these same checks inline (`delegatingSessionFactory`). This is the
 * purpose-generic form, for a reader that is not a delegation: the dashboard hub reading a
 * member (#2012), and the coordinator's linked daemons (#1898). Neither builds its own.
 *
 * `enrolledLink` runs entirely before any connection. It refuses, with nothing sent, a remote
 * that is not enrolled for the purpose, whose record cannot be read or is another remote's,
 * whose configured route is no longer the enrolled one, whose credential on file is not the
 * enrolled one, or whose credential has expired. `linkTunnel` then opens ssh only to the pinned
 * hosts and only with the enrolled keys. So the credential goes nowhere but the machine that
 * was enrolled.
 *
 * `withLinkedDaemon` is the only way from a link to a call that carries the credential, and it
 * makes two checks on every connection, in this order:
 *
 * 1. **The workspace, before the credential is sent.** The pinned host key says which machine
 *    answered, not which workspace the daemon on its port serves. So the first request on the
 *    connection carries no credential: it asks the daemon to prove that it is the enrolled
 *    workspace and holds the enrolled credential's record (`auth/link-proof.ts`). A daemon that
 *    serves another workspace, that does not hold the record, or that cannot answer the proof
 *    (an earlier release, or one without the flag) is refused there. The credential was not
 *    sent to it and never is on that connection.
 * 2. **The authority, before any read.** `verifyLinkedDaemon` is the first credentialed
 *    exchange: the daemon must speak a protocol this one reads, name the enrolled workspace
 *    (`operator.discover`, and `hello.identity` when it gives one), answer for the enrolled
 *    principal, and grant the credential what the purpose may hold and no more: for the
 *    dashboard, nothing but reads, as enrollment checked. A credential widened on the member
 *    after enrollment is refused on the next connection, before anything is read with it.
 *
 * Each `scope-changed` refusal says in `details.changed` what changed: `workspace` or `principal`
 * (another daemon answers on the link) or `authority` (the member widened the credential), so a
 * reader can tell a different daemon from a different grant without reading the message.
 *
 * A link does not hand out its credential: `EnrolledLink` has no token field, and the calls
 * `withLinkedDaemon` passes on exist only once both checks have passed on that connection.
 */
import { readFileSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { featureEnabled, featureTurnOn, OrreryError, type RemoteDaemonSpec } from "@orrery/core";
import {
  daemonRelation,
  formatProtocolVersion,
  HelloResultSchema,
  helloOffer,
  OperatorDiscoverySchema,
  type HelloResult,
  type OperatorDiscovery,
} from "@orrery/protocol";
import { SshTunnel, type ConnectionProfile } from "@orrery/protocol/remote-access";
import { askLinkProof } from "../auth/link-proof.js";
import { delegationRefusal, type DelegationRefusalReason } from "./daemon-session.js";
import {
  credentialIdOf,
  enrollmentFile,
  enrollmentInProgress,
  purposeEnrollmentFile,
  readEnrollment,
  routeOf,
  sameRoute,
  tailnetDial,
  type Enrollment,
} from "./enrollment.js";
import { DEFAULT_PURPOSE, PURPOSES, purposeFlagOff, type EnrollmentPurpose } from "./purposes.js";
import {
  RemoteDaemonClient,
  RemoteFault,
  type ConnectionAsk,
  type ConnectionCall,
  type StreamConnect,
} from "./remote-client.js";

/** A remote's files for one purpose. The pins and the lock are the remote's, shared. */
export interface PurposeFiles {
  knownHostsFile: string;
  /** The purpose's own record. */
  enrollmentFile: string;
  /** The delegation record's path, whose `.lock` is the remote's one enrollment lock. */
  lockBase: string;
}

export function purposeFiles(configDir: string, remoteId: string, purpose: EnrollmentPurpose): PurposeFiles {
  return {
    knownHostsFile: resolve(configDir, "auth", "remotes", `${remoteId}.known_hosts`),
    enrollmentFile: purposeEnrollmentFile(configDir, remoteId, purpose),
    lockBase: enrollmentFile(configDir, remoteId),
  };
}

export interface EnrolledLink {
  purpose: EnrollmentPurpose;
  remote: RemoteDaemonSpec;
  profile: ConnectionProfile;
  files: PurposeFiles;
  enrollment: Enrollment;
}

/**
 * The enrolled credential of each link `enrolledLink` returned. Kept here and not on the link,
 * so a reader cannot send it anywhere itself: only `withLinkedDaemon` reads it, and only onto a
 * connection whose daemon proved it is the enrolled workspace. Never logged.
 */
const CREDENTIALS = new WeakMap<EnrolledLink, string>();

const TOKEN = /^orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}$/;

/**
 * The link to `remote` for `purpose`, or a refusal (`DELEGATION_REFUSED`) saying how to enroll
 * it. Reads only this daemon's own files: nothing is connected to and nothing is sent.
 * `profile` is the remote's connection profile (`remoteProfile`), resolved by the caller so a
 * remote the configuration cannot dial is refused there.
 */
export function enrolledLink(
  configDir: string,
  remote: RemoteDaemonSpec,
  profile: ConnectionProfile,
  purpose: EnrollmentPurpose,
  now: number = Date.now(),
): EnrolledLink {
  const id = remote.id;
  const spec = PURPOSES[purpose];
  const how = purpose === DEFAULT_PURPOSE ? `orrery remote enroll ${id}` : `orrery remote enroll ${id} --${purpose}`;
  const refuse = (reason: DelegationRefusalReason, message: string, details: Record<string, unknown> = {}) =>
    delegationRefusal(id, reason, message, { ...(purpose === DEFAULT_PURPOSE ? {} : { purpose }), ...details });
  // A purpose behind a flag is not read with the flag off, whatever is on file.
  const off = purposeFlagOff(purpose, (flag) => featureEnabled(flag));
  if (off !== undefined)
    throw refuse(
      "not-enrolled",
      `Reading remote ${id} for ${spec.noun} needs ${featureTurnOn(off)}. Nothing was sent.`,
    );
  const files = purposeFiles(configDir, id, purpose);
  // An enrollment under way may replace the record or the pins: the caller reads again later.
  if (enrollmentInProgress(files.lockBase))
    throw refuse(
      "enrollment-in-progress",
      `Remote ${id} is being enrolled (${files.lockBase}.lock). Nothing was sent; try again when it has finished.`,
    );
  let enrollment: Enrollment | undefined;
  try {
    enrollment = readEnrollment(files.enrollmentFile, purpose);
  } catch {
    throw refuse(
      "not-enrolled",
      `The enrollment record of remote ${id} for ${spec.noun} (${files.enrollmentFile}) cannot be read. Nothing was sent. Run \`${how}\` again.`,
    );
  }
  if (!enrollment || enrollment.profile !== id)
    throw refuse(
      "not-enrolled",
      `Remote ${id} is not enrolled for ${spec.noun}, so this daemon does not send it a credential. Run \`${how}\` once.`,
    );
  if (!sameRoute(routeOf(profile), enrollment.route))
    throw refuse(
      "not-enrolled",
      `Remote ${id} is configured to a different address, port or jump host than it was enrolled over for ${spec.noun}. Nothing was sent. Run \`${how}\` to enroll the new route.`,
    );
  if (enrollment.expiresAt !== undefined && !(Date.parse(enrollment.expiresAt) > now))
    throw refuse(
      "credential-missing",
      `The credential remote ${id} issued for ${spec.noun} expired on ${enrollment.expiresAt}. Nothing was sent. Run \`${how}\` to renew it.`,
      { expired: true },
    );
  // Every purpose but delegation holds only a credential its own enrollment issued, in the
  // generation file its record names. Delegation's may also be at the configured path, which
  // its own session reads; a reader of the delegation purpose through here takes the issued one.
  const missing = (detail: string) =>
    refuse(
      "credential-missing",
      `No usable credential for ${spec.noun} on remote ${id} (${detail}). Nothing was sent. Run \`${how}\` again.`,
    );
  if (!enrollment.tokenFile) throw missing("its enrollment names no credential file");
  const tokenFile = resolve(dirname(files.enrollmentFile), enrollment.tokenFile);
  let token: string;
  try {
    if (process.platform !== "win32" && (statSync(tokenFile).mode & 0o077) !== 0)
      throw missing("the file is readable by other users");
    token = readFileSync(tokenFile, "utf8").trim();
  } catch (error) {
    if (error instanceof OrreryError) throw error;
    throw missing("the file cannot be read");
  }
  if (!TOKEN.test(token)) throw missing("it does not hold an Orrery token");
  if (credentialIdOf(token) !== enrollment.credentialId)
    throw refuse(
      "not-enrolled",
      `The credential on file for ${spec.noun} on remote ${id} is not the one it was enrolled with. Nothing was sent. Run \`${how}\` again.`,
    );
  const link: EnrolledLink = { purpose, remote, profile, files, enrollment };
  CREDENTIALS.set(link, token);
  return link;
}

/**
 * The tunnel a link's credential travels through: ssh only to hosts already pinned, and only
 * while they present the keys the enrollment recorded. The caller opens and closes it.
 */
export function linkTunnel(link: EnrolledLink): SshTunnel {
  return new SshTunnel({
    profile: link.profile,
    knownHostsFile: link.files.knownHostsFile,
    pinnedOnly: true,
    expectKeys: link.enrollment.keys,
    ...tailnetDial(link.profile),
  });
}

const howToEnroll = (link: Pick<EnrolledLink, "purpose" | "remote">) =>
  link.purpose === DEFAULT_PURPOSE
    ? `orrery remote enroll ${link.remote.id}`
    : `orrery remote enroll ${link.remote.id} --${link.purpose}`;

const linkRefusal =
  (link: Pick<EnrolledLink, "purpose" | "remote">) =>
  (reason: DelegationRefusalReason, message: string, details: Record<string, unknown> = {}) =>
    delegationRefusal(link.remote.id, reason, message, {
      ...(link.purpose === DEFAULT_PURPOSE ? {} : { purpose: link.purpose }),
      ...details,
    });

/**
 * The first request on a connection to a linked daemon, and the only one before the credential:
 * the daemon must prove, without being sent the credential, that it is the enrolled workspace
 * and holds the enrolled credential's record. Throws the refusal; the caller then sends nothing
 * else on the connection.
 */
async function confirmLinkedWorkspace(ask: ConnectionAsk, link: EnrolledLink, token: string): Promise<void> {
  const id = link.remote.id;
  const spec = PURPOSES[link.purpose];
  const refuse = linkRefusal(link);
  const outcome = await askLinkProof(ask, { token, workspaceId: link.enrollment.workspaceId });
  if (outcome.proven) return;
  if (outcome.why === "unanswered" && outcome.status === 429)
    throw refuse(
      "workspace-unconfirmed",
      `The daemon on ${id} is answering no more workspace proofs for now (HTTP 429), so this daemon cannot yet tell it is the workspace enrolled for ${spec.noun}. The credential was not sent and nothing was read. Try again shortly.`,
      { status: outcome.status },
    );
  if (outcome.why === "unanswered")
    throw refuse(
      "workspace-unconfirmed",
      `The daemon on ${id} did not answer the workspace proof (HTTP ${outcome.status}), so this daemon cannot tell it is the workspace enrolled for ${spec.noun}. The credential was not sent and nothing was read. Its Orrery may be older than this one, or run without the incubating flag '${spec.flag ?? "daemon-dashboard"}'.`,
      { status: outcome.status },
    );
  throw refuse(
    "scope-changed",
    `The daemon on ${id} did not prove it is the workspace enrolled for ${spec.noun}: it serves another workspace now, or does not hold the credential that was enrolled. The credential was not sent and nothing was read. If the change is intended, run \`${howToEnroll(link)}\` again.`,
    { changed: "workspace" },
  );
}

export interface LinkCheckOptions {
  /** This daemon's name in the remote's session list. */
  client?: string;
  /**
   * The workflows the credential must be scoped to, for a purpose whose credentials are
   * (delegation). Given, an issued credential must be scoped to exactly these; left out, it is
   * held to what the purpose needs at least.
   */
  workflows?: readonly string[];
}

/**
 * The first credentialed exchange on a connection to a linked daemon, before anything is read
 * from it: the daemon must speak a protocol this one reads, name the enrolled workspace (in its
 * discovery, and in its `hello` when that names one), answer for the enrolled principal, and
 * grant the credential what the purpose may hold and no more (`PurposeSpec.authority`, the check
 * enrollment made). That last check is made here on every connection, not only at enrollment:
 * what the member grants the credential can change after it was enrolled. Pass the calls of one
 * connection, so what this proves holds for the reads that follow on it. A refusal here means
 * nothing else is asked of that daemon.
 *
 * `withLinkedDaemon` calls this; a reader does not call it itself.
 */
export async function verifyLinkedDaemon(
  call: ConnectionCall,
  link: Pick<EnrolledLink, "purpose" | "remote" | "enrollment">,
  options: LinkCheckOptions = {},
): Promise<{ hello: HelloResult; discovery: OperatorDiscovery }> {
  const id = link.remote.id;
  const spec = PURPOSES[link.purpose];
  const how = howToEnroll(link);
  const refuse = linkRefusal(link);
  const ask = async (method: string, params: unknown) => {
    try {
      return await call(method, params);
    } catch (error) {
      // The remote refusing the bearer is an answer about the credential: revoked or expired there.
      if (error instanceof RemoteFault && error.code.startsWith("AUTH_"))
        throw refuse(
          "auth",
          `The daemon on ${id} refused this daemon's credential for ${spec.noun} (${error.code}). Run \`${how}\` to enroll again.`,
        );
      throw error;
    }
  };
  const changed = (what: "workspace" | "principal") =>
    refuse(
      "scope-changed",
      `The daemon on ${id} now names a different ${what} than when it was enrolled for ${spec.noun}: this is not the daemon that was enrolled. Nothing was read from it. If the change is intended, run \`${how}\` again.`,
      { changed: what },
    );
  const hello = HelloResultSchema.parse(
    await ask("hello", { client: options.client ?? "orrery-daemon/link", ...helloOffer() }),
  );
  if (!daemonRelation(hello.protocol))
    throw refuse(
      "protocol",
      `The daemon on ${id} speaks protocol ${formatProtocolVersion(hello.protocol)}, which this daemon cannot read. Update Orrery on one of them so both speak the same major version.`,
      { remoteProtocol: formatProtocolVersion(hello.protocol) },
    );
  if (hello.identity && hello.identity.workspaceId !== link.enrollment.workspaceId) throw changed("workspace");
  const discovery = OperatorDiscoverySchema.parse(await ask("operator.discover", {}));
  if (discovery.target.workspaceId !== link.enrollment.workspaceId) throw changed("workspace");
  if (discovery.principalId !== link.enrollment.principalId) throw changed("principal");
  // What the credential may do there now, by the purpose's own rule. An issued credential is held
  // to exactly what enrollment asked for; one a person saved (delegation only), or a scoped one
  // whose workflows the caller did not name, to what the purpose needs at least.
  const exact =
    link.enrollment.issued && !(spec.scopedToWorkflows && options.workflows === undefined)
      ? { principal: link.enrollment.principalId }
      : undefined;
  const problem = spec.authority({ hello, discovery, workflows: options.workflows ?? [], exact });
  if (problem)
    throw refuse(
      "scope-changed",
      `The credential remote ${id} issued for ${spec.noun} is no longer what ${spec.noun} may hold: ${problem}. Nothing was read with it. Run \`${how}\` to have the remote issue a new one.`,
      { changed: "authority" },
    );
  return { hello, discovery };
}

/**
 * Run `fn` with calls to the linked daemon that carry the link's credential, on one connection
 * (`connect`, a stream of the link's tunnel: `() => tunnel.connect()`). This is the only way a
 * link's credential is sent. On that connection, in order:
 *
 * 1. the daemon proves, without the credential, that it is the enrolled workspace
 *    (`confirmLinkedWorkspace`); refused, the credential is never sent;
 * 2. the daemon answers for the enrolled workspace and principal, and grants the credential
 *    what the purpose may hold and no more (`verifyLinkedDaemon`); refused, nothing is read;
 * 3. `fn` reads. Its calls travel on the same connection, and fail without sending anything
 *    once that connection is gone, so both checks are about the daemon every read reaches.
 *
 * A reader calls this again for a new connection, and both checks are made again.
 */
export async function withLinkedDaemon<T>(
  link: EnrolledLink,
  connect: StreamConnect,
  fn: (call: ConnectionCall, proved: { hello: HelloResult; discovery: OperatorDiscovery }) => Promise<T>,
  options: LinkCheckOptions & { timeoutMs?: number } = {},
): Promise<T> {
  const token = CREDENTIALS.get(link);
  if (token === undefined)
    throw linkRefusal(link)(
      "not-enrolled",
      `This link to remote ${link.remote.id} did not come from its enrollment, so no credential is sent over it. Nothing was sent.`,
    );
  const client = new RemoteDaemonClient({
    connect,
    token,
    ...(options.timeoutMs === undefined ? {} : { timeoutMs: options.timeoutMs }),
  });
  try {
    return await client.onConfirmedConnection(
      (ask) => confirmLinkedWorkspace(ask, link, token),
      async (call) => fn(call, await verifyLinkedDaemon(call, link, options)),
    );
  } finally {
    client.close();
  }
}
