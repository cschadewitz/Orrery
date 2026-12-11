/**
 * An enrolled link to another daemon, for a purpose (#2011): what a reader on this daemon needs
 * before it may send that remote the purpose's credential, and the check it makes on the
 * remote's first answer.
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
 * `verifyLinkedDaemon` is the first exchange on a connection, before any read: the daemon must
 * name the enrolled workspace (`operator.discover`, and `hello.identity` when it gives one) and
 * answer for the enrolled principal. A daemon that names another is refused there and asked nothing else.
 * That exchange is authenticated, as delegation's is: the daemon is in token mode and answers
 * nothing without a credential, so the workspace it serves is learned from its first answer,
 * not before it. What is refused before the credential is sent is everything above.
 */
import { readFileSync, statSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { featureEnabled, OrreryError, type RemoteDaemonSpec } from "@orrery/core";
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
import { DEFAULT_PURPOSE, PURPOSES, type EnrollmentPurpose } from "./purposes.js";
import { RemoteFault, type ConnectionCall } from "./remote-client.js";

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
  /** The enrolled credential. Never logged; sent only through `linkTunnel`'s streams. */
  token: string;
}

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
  const refuse = (reason: DelegationRefusalReason, message: string) =>
    delegationRefusal(id, reason, message, purpose === DEFAULT_PURPOSE ? {} : { purpose });
  // A purpose behind a flag is not read with the flag off, whatever is on file.
  if (spec.flag !== undefined && !featureEnabled(spec.flag))
    throw refuse(
      "not-enrolled",
      `Reading remote ${id} for ${spec.noun} needs the incubating '${spec.flag}' flag. Nothing was sent.`,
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
  return { purpose, remote, profile, files, enrollment, token };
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

/**
 * The first exchange on a connection to a linked daemon, before anything is read from it: the
 * daemon must speak a protocol this one reads, name the enrolled workspace (in its discovery,
 * and in its `hello` when that names one) and answer for the enrolled principal. Pass the calls of one connection
 * (`RemoteDaemonClient.onOneConnection`), so what this proves holds for the reads that follow
 * on it. A refusal here means nothing else is asked of that daemon.
 */
export async function verifyLinkedDaemon(
  call: ConnectionCall,
  link: Pick<EnrolledLink, "purpose" | "remote" | "enrollment">,
  client = "orrery-daemon/link",
): Promise<{ hello: HelloResult; discovery: OperatorDiscovery }> {
  const id = link.remote.id;
  const spec = PURPOSES[link.purpose];
  const how =
    link.purpose === DEFAULT_PURPOSE ? `orrery remote enroll ${id}` : `orrery remote enroll ${id} --${link.purpose}`;
  const refuse = (reason: DelegationRefusalReason, message: string, details: Record<string, unknown> = {}) =>
    delegationRefusal(id, reason, message, {
      ...(link.purpose === DEFAULT_PURPOSE ? {} : { purpose: link.purpose }),
      ...details,
    });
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
  const changed = (what: string) =>
    refuse(
      "scope-changed",
      `The daemon on ${id} now names a different ${what} than when it was enrolled for ${spec.noun}: this is not the daemon that was enrolled. Nothing was read from it. If the change is intended, run \`${how}\` again.`,
    );
  const hello = HelloResultSchema.parse(await ask("hello", { client, ...helloOffer() }));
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
  return { hello, discovery };
}
