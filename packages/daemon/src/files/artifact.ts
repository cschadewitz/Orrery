/**
 * An artifact as a file (#2534): the protected read of `artifacts.get`, for any artifact and as bytes.
 *
 * Text is sent with the run's protected values replaced. A file that is not text and holds one is
 * not sent, because the value cannot be taken out of it (`protected-bytes.ts` says what a search
 * does not find). Text is what the producer says is text and what is valid UTF-8; the rest is
 * searched as it is, whatever its type.
 *
 * What is protected may change while a run goes on. So the values are read on every call, and a
 * prepared body is used only under a digest of the ones it was prepared with: a value added between two
 * pieces changes what is sent, and the next piece is refused as another version. The digest also has
 * the identity of the stored body, so one that is gone or was replaced is not sent from memory.
 */
import { isUtf8 } from "node:buffer";
import { OrreryError, isOrreryError, sha256, type Artifact } from "@orrery/core";
import { FILE_MAX_BYTES, isTextMediaType, type FileOmitted } from "@orrery/protocol";
import { protectedNeedles, redactExecutionValue, type ArtifactStore, type ExecutionStore } from "@orrery/store";
import { artifactNotFound } from "../auth/errors.js";
import { MEDIA_HEAD_BYTES, servedMediaType } from "./media-type.js";
import type { FileResolver } from "./model.js";
import { safeFileName } from "./name.js";
import type { Prepared, PreparedBodies } from "./prepared-bodies.js";
import { holdsProtected, redactTextBytes } from "./protected-bytes.js";

export interface ArtifactFileSource {
  /** Read on each call, like every other read of the read model. */
  stores(): {
    artifacts: Pick<ArtifactStore, "get" | "bytes" | "bodyIdentity">;
    execution: Pick<ExecutionStore, "getInputs">;
  };
  /** The check before any artifact read; it throws when the run's history may not be read. */
  requireReadable(artifact: Artifact): Promise<void>;
  prepared: PreparedBodies;
}

const tooLarge = (what: string): { omitted: FileOmitted } => ({
  omitted: { reason: "tooLarge", detail: `${what}, more than the ${FILE_MAX_BYTES} bytes a daemon sends` },
});

const PROTECTED: FileOmitted = {
  reason: "protected",
  detail: "this file holds a value its run protects, and is not text that the value could be taken out of",
};

const GONE: FileOmitted = {
  reason: "gone",
  detail: "the store has a record of this file but no longer has its contents",
};

/** The store names the artifact in this error, and the name is not redacted there. */
function withoutName(error: unknown, { id }: Artifact): unknown {
  return isOrreryError(error) && error.code === "ARTIFACT_INVALID"
    ? new OrreryError("ARTIFACT_INVALID", "the stored contents of this file do not match its recorded hash", {
        artifactId: id,
      })
    : error;
}

const identity = (artifact: Artifact, store: Pick<ArtifactStore, "bodyIdentity">): Promise<string | undefined> =>
  store.bodyIdentity(artifact).catch((error: unknown) => {
    throw withoutName(error, artifact);
  });

async function prepare(
  artifact: Artifact,
  needles: readonly string[],
  store: Pick<ArtifactStore, "bytes">,
): Promise<Prepared> {
  let stored: Uint8Array;
  try {
    stored = await store.bytes(artifact.id);
  } catch (error) {
    if (isOrreryError(error) && error.code === "ARTIFACT_MISSING") return { omitted: GONE };
    throw withoutName(error, artifact);
  }
  let bytes = Buffer.from(stored.buffer, stored.byteOffset, stored.byteLength);
  if (bytes.length > FILE_MAX_BYTES) return tooLarge(`${bytes.length} bytes`);
  let redacted = false;
  if (needles.length) {
    if (isTextMediaType(artifact.mediaType) && isUtf8(bytes)) {
      const safe = await redactTextBytes(bytes, needles, FILE_MAX_BYTES);
      if (!safe) return tooLarge("with its protected values replaced this file is");
      redacted = safe !== bytes;
      bytes = safe;
    } else if (await holdsProtected(bytes, needles)) return { omitted: PROTECTED };
  }
  return {
    bytes,
    contentHash: sha256(bytes),
    mediaType: servedMediaType(artifact.mediaType, bytes.subarray(0, MEDIA_HEAD_BYTES)),
    ...(redacted ? { redacted } : {}),
  };
}

export function artifactFiles(source: ArtifactFileSource): FileResolver<"artifact"> {
  return async ({ artifactId }, beforePrepare) => {
    const { artifacts, execution } = source.stores();
    const artifact = await artifacts.get(artifactId);
    if (!artifact) throw artifactNotFound({ artifactId });
    await source.requireReadable(artifact);
    if (artifact.size > FILE_MAX_BYTES) return tooLarge(`${artifact.size} bytes`);

    const key = `artifact:${artifact.id}`;
    const now = async () => {
      const body = await identity(artifact, artifacts);
      const inputs = await execution.getInputs(artifact.producedBy.runId);
      // An empty key of a protected object is no value to look for.
      const needles = protectedNeedles(inputs?.secrets ?? []).filter((needle) => needle !== "");
      const revision = sha256(JSON.stringify([body, artifact.mediaType, [...needles].sort()]));
      return { needles, revision, stored: body !== undefined };
    };
    let current = await now();
    for (;;) {
      if (!current.stored) {
        source.prepared.forget(key);
        return { omitted: GONE };
      }
      const { needles, revision } = current;
      const body = await source.prepared.get(key, revision, async () => {
        beforePrepare?.();
        return prepare(artifact, needles, artifacts);
      });
      // A large body takes a while to prepare, and in it a value may be added or the store lose the body.
      current = await now();
      if (current.revision !== revision) continue;
      if ("omitted" in body) return { omitted: body.omitted };
      const { bytes, contentHash, mediaType, redacted } = body;
      const name = safeFileName({ name: artifact.name, path: artifact.path, mediaType }, (text) =>
        redactExecutionValue(text, needles),
      );
      return {
        file: {
          name,
          mediaType,
          size: bytes.length,
          contentHash,
          ...(redacted ? { redacted } : {}),
          read: (offset, length) => bytes.subarray(offset, offset + length),
        },
      };
    }
  };
}
