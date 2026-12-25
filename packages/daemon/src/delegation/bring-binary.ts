/**
 * A delegated run's binary deliverable, brought to where the step collects it (#2543, incubating
 * flag `remote-files`): a picture, a PDF, an archive, as the text ones come with `artifacts.get`.
 *
 * It is the artifact the remote run recorded, by id and hash: a file whose hash is not the record's
 * is refused, and one that came only in part is never at the deliverable's path (`remote-file.ts`,
 * `HostFileSystem.writeFileBytes`). From there on it is any agent's output: the step reads it, and
 * its limits and its search for protected values apply.
 *
 * A remote that cannot or will not send it does not fail the step here. The answer is then the
 * sentence that says so, and the step finds the deliverable missing, as it always did.
 */
import type { HostFileSystem, TurnDeliverable } from "@orrery/agents";
import { FILE_MAX_BYTES, type ArtifactView, type FileOmittedReason, type FileView } from "@orrery/protocol";
import { RemoteFault, type ConnectionCall } from "./remote-client.js";
import {
  describeRemoteFile,
  RemoteFileChanged,
  RemoteFileInvalid,
  remoteFilePieces,
  type RemoteFileLimits,
} from "./remote-file.js";

/** Why a remote describes a file and does not send it, in this daemon's words. */
const NOT_SENT: Record<FileOmittedReason, string> = {
  tooLarge: `it is larger than the ${FILE_MAX_BYTES / (1024 * 1024)} MiB a daemon sends`,
  protected: "it holds a value its run protects",
  gone: "it does not have the file any more",
};

/** How often a file that changed under the read is described again. */
const DESCRIBED_AGAIN = 2;

export interface BringBinary {
  call: ConnectionCall;
  /** Whether the remote's `hello` lists both `files.*` methods. */
  sendsFiles: boolean;
  artifact: ArtifactView;
  deliverable: TurnDeliverable;
  fs: Pick<HostFileSystem, "writeFileBytes">;
  /** The remote's name and its id in this daemon's config, for the sentences. */
  remoteName: string;
  profile: string;
  limits: RemoteFileLimits;
}

/** Why the remote does not send files, as a sentence with what to do; undefined when that is not why. */
export function filesRefused(error: unknown, remoteName: string, profile: string): string | undefined {
  if (!(error instanceof RemoteFault)) return undefined;
  if (error.code === "PROTOCOL_METHOD" || error.code === "PROTOCOL_MESSAGE") return cannotSendFiles(remoteName);
  if (error.code === "AUTH_FORBIDDEN")
    return `This daemon's credential for ${remoteName} may not read files there. With \`remote-files\` on there, run \`orrery remote enroll ${profile} --issue\` here to get one that may.`;
  return undefined;
}

export function cannotSendFiles(remoteName: string): string {
  return `The Orrery on ${remoteName} does not send files. Update it if it is older than this one, and turn on \`remote-files\` there.`;
}

/** Brings the artifact's bytes to the deliverable's path, or answers why they did not come. */
export async function bringBinary(o: BringBinary): Promise<string | undefined> {
  const { artifact, deliverable, limits, remoteName } = o;
  if (!o.sendsFiles) return cannotSendFiles(remoteName);
  if (deliverable.mediaType === undefined)
    return `It is ${artifact.mediaType}, a binary file, and this step takes text there. Declare that \`mediaType\` for ${deliverable.name ?? deliverable.kind} in this workflow.`;
  const ref = { kind: "artifact", artifactId: artifact.id } as const;
  try {
    for (let again = 0; ; again++) {
      const { file, omitted } = await describeRemoteFile(o.call, ref, limits);
      if (!file) return `${remoteName} does not send it: ${NOT_SENT[omitted!.reason]}.`;
      if (file.contentHash !== artifact.contentHash) throw new RemoteFileInvalid("digest");
      try {
        await write(o, file);
        return undefined;
      } catch (error) {
        if (!(error instanceof RemoteFileChanged) || again === DESCRIBED_AGAIN) throw error;
      }
    }
  } catch (error) {
    const refused = filesRefused(error, remoteName, o.profile);
    if (refused === undefined) throw error;
    return refused;
  }
}

function write(o: BringBinary, file: FileView): Promise<void> {
  const { signal } = o.limits;
  return o.fs.writeFileBytes(o.deliverable.path, {
    size: file.size,
    pieces: remoteFilePieces(o.call, { ...file, ref: { kind: "artifact", artifactId: o.artifact.id } }, o.limits),
    ...(signal ? { signal } : {}),
  });
}
