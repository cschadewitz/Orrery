/**
 * A connection to an enrolled remote for reading a delegated run's files (#2543, incubating flag
 * `remote-files`), outside the session that ran the step.
 *
 * It goes where a session goes and nowhere else: over the enrolled route, to the enrolled host keys,
 * with the enrolled credential (`enrolledRemote`). The daemon that answers must name the workspace
 * and the principal the run was admitted under before anything about the run is asked of it, on the
 * very connection that then carries the question, and again on each connection made after a lost one.
 *
 * Each use has a tunnel of its own, closed with it. What goes wrong is told as one of a few sentences
 * for the person who asked for a file. They name the remote as this daemon's configuration does, and
 * nothing of its address, of this machine's files, or of what the remote answered.
 */
import { OrreryError, type RemoteDaemonSpec } from "@orrery/core";
import { daemonRelation, helloOffer, HelloResultSchema, OperatorDiscoverySchema } from "@orrery/protocol";
import type { SshTunnel } from "@orrery/protocol/remote-access";
import { cannotSendFiles, filesRefused } from "./bring-binary.js";
import { sendsFiles, type DelegationTransport } from "./daemon-session.js";
import { RemoteDaemonClient, RemoteFault, RemoteUnreachable, type ConnectionCall } from "./remote-client.js";
import { RemoteFileInvalid, RemoteFileStalled } from "./remote-file.js";

/** A remote as `reachRemote` needs it: ready to be opened, everything local about it checked. */
export interface ReadyRemote {
  token: string;
  tunnel: SshTunnel;
  transport: DelegationTransport;
  /** The workspace and principal it is enrolled as now. */
  workspaceId: string;
  principalId: string;
}

export interface ReachOptions {
  /** The configuration's remotes, read at each use. */
  remotes: () => readonly RemoteDaemonSpec[];
  /** Checks what is on file for a remote and makes its tunnel; throws when it may not be reached. */
  ready: (remote: RemoteDaemonSpec) => ReadyRemote;
}

/** Whom to reach, and as whom: what the step's record says. */
export interface ReachTarget {
  profile: string;
  workspaceId: string;
  principalId: string;
}

export interface Reached {
  name: string;
  call: ConnectionCall;
  /** Whether a lost connection is not made again. */
  lost: () => boolean;
}

const refused = (message: string) => new OrreryError("NOT_SUPPORTED", message);

/** The remote's name for a person: what the configuration calls it now, else the id the step has. */
export function remoteNameOf(remotes: readonly RemoteDaemonSpec[], profile: string): string {
  return remotes.find((r) => r.id === profile)?.name ?? profile;
}

const enrollAgain = (name: string, profile: string) =>
  refused(
    `This daemon cannot reach ${name} as it was enrolled: its enrollment, its credential or its SSH login there is not valid any more. Run \`orrery remote enroll ${profile}\` where this daemon runs to see this step's files.`,
  );

/** What a person is told of a call to `name` that failed. */
export function toldOfRemote(error: unknown, name: string, profile: string): OrreryError {
  if (error instanceof OrreryError) return error;
  if (error instanceof RemoteFault) {
    if (error.code === "AUTH_INVALID" || error.code === "AUTH_REQUIRED") return enrollAgain(name, profile);
    return refused(filesRefused(error, name, profile) ?? `${name} cannot read the files this step worked on.`);
  }
  if (error instanceof RemoteUnreachable || error instanceof RemoteFileStalled)
    return new OrreryError(
      "AGENT_TRANSPORT",
      `${name} did not answer, so this step's files cannot be shown now. Try again when it can be reached.`,
    );
  const what =
    error instanceof RemoteFileInvalid ? "something else than the file it described" : "an answer that is none";
  return new OrreryError("AGENT_PROTOCOL", `${name} sent ${what}, so this step's file cannot be shown.`);
}

/** Runs `use` with calls to the remote `target` names, once it is shown to be that one. */
export async function reachRemote<T>(
  options: ReachOptions,
  target: ReachTarget,
  use: (reached: Reached) => Promise<T>,
): Promise<T> {
  const { profile } = target;
  const remotes = options.remotes();
  const remote = remotes.find((r) => r.id === profile);
  const name = remoteNameOf(remotes, profile);
  if (!remote)
    throw refused(
      `${name}, which ran this step, is not in this daemon's configuration any more, so its files cannot be shown.`,
    );
  let ready: ReadyRemote;
  try {
    ready = options.ready(remote);
  } catch {
    throw enrollAgain(name, profile);
  }
  const { tunnel, transport, token } = ready;
  const mustBeTheirs = (workspaceId: string, principalId: string) => {
    if (workspaceId !== target.workspaceId || principalId !== target.principalId)
      throw refused(
        `This daemon is enrolled with another workspace or principal on ${name} than when this step ran there, so it cannot read the step's files.`,
      );
  };
  const client = new RemoteDaemonClient({ connect: () => transport.connect(), token });
  try {
    mustBeTheirs(ready.workspaceId, ready.principalId);
    await tunnel.open().catch((error: unknown) => {
      throw transport.failed() ? enrollAgain(name, profile) : new RemoteUnreachable("ssh", error);
    });
    let reachedOnce = false;
    const isTheirs = async (call: ConnectionCall) => {
      const hello = HelloResultSchema.parse(await call("hello", { client: "orrery-daemon/files", ...helloOffer() }));
      if (!daemonRelation(hello.protocol) || !sendsFiles(hello)) throw refused(cannotSendFiles(name));
      const { target: there, principalId } = OperatorDiscoverySchema.parse(await call("operator.discover", {}));
      mustBeTheirs(there.workspaceId, principalId);
      reachedOnce = true;
    };
    return await client.onProvenConnections(isTheirs, (call) =>
      // One that was never reached is not waited for: the person is told at once.
      use({ name, call, lost: () => !reachedOnce || transport.failed() !== undefined }),
    );
  } catch (error) {
    throw toldOfRemote(error, name, profile);
  } finally {
    client.close();
    await transport.close().catch(() => undefined);
  }
}
