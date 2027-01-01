/**
 * `files.stat` and `files.read` (#2534, incubating flag `remote-files`): a file's bytes, in pieces.
 *
 * What a ref names is a resolver's business, one for each `FileRef` kind: it finds the file, takes
 * out or withholds what the run protects, and answers either a reason the file is not sent or a
 * `ServedFile`. What the two methods promise is this module's: a piece belongs to the version the
 * caller named, and to no other.
 *
 * Every call resolves the ref again, so nothing here remembers a decision about who may see what.
 * The caller is the guard's (`auth/guard.ts`, the `file` resource), before any of this runs.
 */
import { OrreryError } from "@orrery/core";
import {
  ProtocolFault,
  type FileOmitted,
  type FileRef,
  type FilesReadParams,
  type FilesReadResult,
  type FilesStatResult,
  type FileView,
} from "@orrery/protocol";

/** A file as it is sent. `size` and `contentHash` are of exactly the bytes `read` gives. */
export interface ServedFile extends Omit<FileView, "ref"> {
  /** `length` bytes from `offset`. The model never asks past `size`. */
  read(offset: number, length: number): Uint8Array | Promise<Uint8Array>;
}

export type ResolvedFile =
  | { file: ServedFile }
  | { omitted: FileOmitted }
  /** Still the version of `FileCall.knownHash`, which is this. A resolver that cannot tell cheaply answers `file`. */
  | { unchanged: string };

type RefOf<K extends FileRef["kind"]> = Extract<FileRef, { kind: K }>;

/** One read of a workspace file, for the audit log (#2539): which file, never what is in it. */
export interface WorkspaceRead {
  /**
   * `omitted`: described with why it is not sent. `refused`: answered as if there were no such file.
   * `failed`: nothing was sent, for a reason that is no decision about the file.
   */
  outcome: "served" | "omitted" | "refused" | "failed";
  runId: string;
  stepRunId?: string | undefined;
  /** Relative to the workspace for a file that is served; as it was asked for otherwise. Untrusted text. */
  path: string;
  /** The version that is served, or that the caller was told of. */
  contentHash?: string | undefined;
  /** Why it is not served, in the daemon's own words; or what is not proven of the one that is. */
  reason?: string | undefined;
}

/**
 * Called right before a body is read, hashed and searched whole for this caller, and not when the
 * one held for everybody answers. It may throw, which ends the call before any of that work.
 */
export type BeforePrepare = () => void;

/** What the call around a ref says, for a resolver that needs it. */
export interface FileCall {
  /** The version a piece is asked of; absent when the file is being described. */
  contentHash?: string | undefined;
  /** The version the caller has, when it asks whether there is another (#2545). Never with `contentHash`. */
  knownHash?: string | undefined;
  /** Writes a workspace read to the audit log as this call's caller. The guard gives it. */
  recordWorkspaceRead?: ((read: WorkspaceRead) => void) | undefined;
  /** For an artifact and a returned media, the kinds a paired phone may ask for (#2548). */
  beforePrepare?: BeforePrepare | undefined;
}

/**
 * Finds what a ref names as this daemon would send it now, or, for a piece of a version it kept
 * (`FileCall.contentHash`), that version. A ref that names nothing throws the not-found of its kind,
 * the one the guard gives a caller who may not see it.
 */
export type FileResolver<K extends FileRef["kind"]> = (ref: RefOf<K>, call: FileCall) => Promise<ResolvedFile>;

/** One resolver for each kind of ref. A new kind in the protocol does not compile without one. */
export type FileResolvers = { readonly [K in FileRef["kind"]]: FileResolver<K> };

export class FilesModel {
  constructor(private readonly resolvers: FileResolvers) {}

  private resolve<K extends FileRef["kind"]>(ref: RefOf<K>, call: FileCall): Promise<ResolvedFile> {
    return this.resolvers[ref.kind](ref, call);
  }

  async stat(ref: FileRef, call: Omit<FileCall, "contentHash"> = {}): Promise<FilesStatResult> {
    const found = await this.resolve(ref, call);
    if ("omitted" in found) return { omitted: found.omitted };
    if ("unchanged" in found) return { unchanged: true, contentHash: found.unchanged };
    const { name, mediaType, size, contentHash, redacted } = found.file;
    if (contentHash === call.knownHash) return { unchanged: true, contentHash };
    return { file: { ref, name, mediaType, size, contentHash, ...(redacted ? { redacted } : {}) } };
  }

  async read(
    params: FilesReadParams,
    call: Omit<FileCall, "contentHash" | "knownHash"> = {},
  ): Promise<FilesReadResult> {
    const { ref, contentHash, offset } = params;
    const found = await this.resolve(ref, { ...call, contentHash });
    // Answered only to a call that names a version it has, and this one names the version it wants.
    if ("unchanged" in found) throw new OrreryError("INTERNAL", "this file was not read");
    if ("omitted" in found)
      throw new OrreryError("FILE_CHANGED", `this file is not sent any more: ${found.omitted.detail}`);
    const { file } = found;
    if (file.contentHash !== contentHash)
      throw new OrreryError("FILE_CHANGED", "the file changed after it was described; describe it again", {
        contentHash: file.contentHash,
      });
    if (offset > file.size)
      throw new ProtocolFault(
        "PROTOCOL_MESSAGE",
        `offset ${offset} is past the end of the file, which is ${file.size} bytes`,
        { offset, size: file.size },
      );
    const piece = await file.read(offset, Math.min(params.length, file.size - offset));
    return {
      contentHash,
      offset,
      data: Buffer.from(piece.buffer, piece.byteOffset, piece.byteLength).toString("base64"),
      size: file.size,
    };
  }
}
