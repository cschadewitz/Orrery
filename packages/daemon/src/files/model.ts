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

export type ResolvedFile = { file: ServedFile } | { omitted: FileOmitted };

type RefOf<K extends FileRef["kind"]> = Extract<FileRef, { kind: K }>;

/**
 * Called right before a body is read, hashed and searched whole for this caller, and not when the
 * one held for everybody answers. It may throw, which ends the call before any of that work.
 */
export type BeforePrepare = () => void;

/**
 * Finds what a ref names as this daemon would send it now. A ref that names nothing throws the
 * not-found of its kind, the one the guard gives a caller who may not see it.
 */
export type FileResolver<K extends FileRef["kind"]> = (
  ref: RefOf<K>,
  beforePrepare?: BeforePrepare,
) => Promise<ResolvedFile>;

/** One resolver for each kind of ref. A new kind in the protocol does not compile without one. */
export type FileResolvers = { readonly [K in FileRef["kind"]]: FileResolver<K> };

export class FilesModel {
  constructor(private readonly resolvers: FileResolvers) {}

  private resolve<K extends FileRef["kind"]>(ref: RefOf<K>, beforePrepare?: BeforePrepare): Promise<ResolvedFile> {
    return this.resolvers[ref.kind](ref, beforePrepare);
  }

  async stat(ref: FileRef, beforePrepare?: BeforePrepare): Promise<FilesStatResult> {
    const found = await this.resolve(ref, beforePrepare);
    if ("omitted" in found) return { omitted: found.omitted };
    const { name, mediaType, size, contentHash, redacted } = found.file;
    return { file: { ref, name, mediaType, size, contentHash, ...(redacted ? { redacted } : {}) } };
  }

  async read(params: FilesReadParams, beforePrepare?: BeforePrepare): Promise<FilesReadResult> {
    const { ref, contentHash, offset } = params;
    const found = await this.resolve(ref, beforePrepare);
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
