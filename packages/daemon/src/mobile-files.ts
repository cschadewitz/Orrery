/**
 * The files of a run on a paired phone (#2548, protocol 2.198; incubating flags `mobile-companion`
 * and `remote-files`, both): the daemon's side of `mobile.fileStat` and `mobile.filePiece`, and the
 * file names in `mobile.run` and `mobile.attention`. `@orrery/protocol` mobile-files.ts is the
 * contract.
 *
 * There is no second way to read a file here. What a file is, what may not leave it and its bytes
 * are all `FilesModel`'s; this module decides whether this phone may have them:
 *
 * 1. **Who is asking and how often**: the read facade's own gate (`MobileFacade.admitDevice`).
 * 2. **Which file**: an `artifact` or a `media` ref. The contract lists the kinds a phone may name,
 *    so one that `FilesModel` learns to serve later is refused here until it is added there.
 * 3. **The run**: the file's run must be in the device's scope, before the file is read and again
 *    after. A file of another run answers what one that does not exist answers.
 * 4. **The owner's grant** (`artifactBodies`) for bytes, and a type phones are sent
 *    (`MOBILE_FILE_TYPES`). Without either the phone is told the name, type and size.
 *
 * All four are asked for every piece, so revoking a phone or its grant ends a download at the next
 * one. Every failure leaves as one of the facade's fixed errors.
 *
 * **How often.** Pieces have an allowance of their own, 120 a minute: a 25 MiB file is 100 pieces
 * and fits in it, and a download neither spends nor is stopped by the allowance of the other reads.
 * What the smaller artifact allowance protects is not bytes but work: the daemon reads, searches and
 * hashes a whole file before it sends any of it, and holds the result for everybody in a cache that
 * other files push it out of. So describing a file spends one of those 20, and a piece spends one
 * each time the daemon has to prepare the file for it. However many phones take turns pushing each
 * other's files out, each can make the daemon prepare no more files in a minute than before.
 */
import { isOrreryError } from "@orrery/core";
import {
  FILE_OMITTED_REASONS,
  MOBILE_FILE_TYPES,
  MOBILE_MAX_PAGE_SIZE,
  MobileFileItemSchema,
  MobileFilePieceParamsSchema,
  MobileFilePieceResultSchema,
  MobileFileStatParamsSchema,
  MobileFileStatResultSchema,
  type MobileFilePieceResult,
  type MobileFileRef,
  type MobileFiles,
  type MobileFileStatResult,
} from "@orrery/protocol";
import type { z } from "zod";
import type { Principal } from "./auth/principal.js";
import type { FileCall, FilesModel } from "./files/model.js";
import type { RunFileFilter, RunFileIndex } from "./files/run-files.js";
import {
  bodiesGranted,
  mobileMediaType,
  mobileError,
  sanitizeMobileError,
  type MobileBucket,
  type MobileFacade,
  type MobileReadAuthority,
  type MobileSourceAttention,
  type MobileViewer,
} from "./mobile-facade.js";

// ------------------------------------------------------------------ the names in the lists

/** The files the facade names beside a run and beside what waits on a person. */
export interface MobileFileLists {
  /** What a run's steps made, at most `limit`. */
  run(runId: string, limit: number): Promise<MobileFiles>;
  /** What belongs to an attention item, or undefined for one that has no files of its own. */
  attention(item: MobileSourceAttention): Promise<MobileFiles | undefined>;
}

export function mobileFileLists(index: Pick<RunFileIndex, "list">): MobileFileLists {
  const list = async (runId: string, filter: RunFileFilter, limit: number): Promise<MobileFiles> => {
    const { files, truncated } = await index.list(runId, filter, limit);
    const items = files.flatMap((file) => {
      // A row the contract cannot hold is left out, and the list then says that it is not whole.
      const item = MobileFileItemSchema.safeParse({ ...file, mediaType: mobileMediaType(file.mediaType) });
      return item.success ? [item.data] : [];
    });
    return { completeness: truncated || items.length < files.length ? "truncated" : "complete", items };
  };
  return {
    run: (runId, limit) => list(runId, {}, limit),
    attention: async (item) => {
      // A gate is about the artifacts its step had in hand.
      if (item.artifactIds) return list(item.runId, { artifactIds: item.artifactIds }, MOBILE_MAX_PAGE_SIZE);
      // A permission ask is an agent's, in the middle of its step: what that step made so far.
      if (item.source === "permission" && item.stepRunId !== undefined)
        return list(item.runId, { stepRunId: item.stepRunId }, MOBILE_MAX_PAGE_SIZE);
      return undefined;
    },
  };
}

// ------------------------------------------------------------------ the two methods

export interface MobileFilesOptions {
  facade: Pick<MobileFacade, "admitDevice" | "authorityCheck" | "context">;
  files: Pick<FilesModel, "stat" | "read">;
  index: Pick<RunFileIndex, "owner">;
  /** Whether `principal` may read `runId`: the facade's own check. */
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  now?: (() => Date) | undefined;
}

const servedToPhones = (type: string): boolean => (MOBILE_FILE_TYPES as readonly string[]).includes(type);

/**
 * `FILE_CHANGED` is not a mobile error. It answers what a missing file does, and the phone, which
 * knew the file a moment ago, describes it again.
 */
const fileError = (error: unknown): Error =>
  isOrreryError(error, "FILE_CHANGED") ? mobileError("ARTIFACT_MISSING") : sanitizeMobileError(error);

interface Call<P> {
  viewer: MobileViewer;
  params: P;
  /** Throws unless the device is still who it was and the run of `ref` is in its scope, now. */
  visible(ref: MobileFileRef): Promise<void>;
}

export class MobileFileMethods {
  constructor(private readonly opts: MobileFilesOptions) {}

  /** `mobile.fileStat`: what a file is, and whether its bytes may come to this phone. */
  stat(raw: unknown, authority: MobileReadAuthority): Promise<MobileFileStatResult> {
    return this.answer(MobileFileStatParamsSchema, ["reads", "artifacts"], raw, authority, async (call) => {
      const { viewer, params } = call;
      const { ref } = params;
      await call.visible(ref);
      // The call itself spent one.
      const { file, omitted } = await this.opts.files.stat(ref, this.spend(authority, 1));
      await call.visible(ref);
      const result = {
        context: this.opts.facade.context(viewer),
        asOf: (this.opts.now?.() ?? new Date()).toISOString(),
        ref,
      };
      const described = file && { name: file.name, mediaType: mobileMediaType(file.mediaType), size: file.size };
      // Without the grant, why nobody is sent this file is not this phone's to know either.
      if (!bodiesGranted(viewer) || (file && !servedToPhones(file.mediaType)))
        return MobileFileStatResultSchema.parse({ ...result, state: "withheld", file: described });
      if (!file) {
        const state = FILE_OMITTED_REASONS.find((reason) => reason === omitted?.reason);
        if (!state) throw mobileError("MOBILE_UNAVAILABLE");
        return MobileFileStatResultSchema.parse({ ...result, state });
      }
      return MobileFileStatResultSchema.parse({
        ...result,
        state: "available",
        file: described,
        contentHash: file.contentHash,
      });
    });
  }

  /** `mobile.filePiece`: one piece of exactly the version named. */
  piece(raw: unknown, authority: MobileReadAuthority): Promise<MobileFilePieceResult> {
    return this.answer(MobileFilePieceParamsSchema, ["pieces"], raw, authority, async (call) => {
      const { viewer, params } = call;
      const { ref, contentHash } = params;
      if (!bodiesGranted(viewer)) throw mobileError("AUTH_FORBIDDEN");
      await call.visible(ref);
      const spend = this.spend(authority);
      const { file } = await this.opts.files.stat(ref, spend);
      if (!file || file.contentHash !== contentHash) throw mobileError("ARTIFACT_MISSING");
      if (!servedToPhones(file.mediaType)) throw mobileError("AUTH_FORBIDDEN");
      const piece = await this.opts.files.read(params, spend);
      await call.visible(ref);
      return MobileFilePieceResultSchema.parse({ context: this.opts.facade.context(viewer), ...piece });
    });
  }

  /** One of the phone's artifact reads for each file the daemon prepares, after the first `paid`. */
  private spend(authority: MobileReadAuthority, paid = 0): Pick<FileCall, "beforePrepare"> {
    const beforePrepare = () => {
      if (paid-- <= 0) this.opts.facade.admitDevice(authority, ["artifacts"]);
    };
    return { beforePrepare };
  }

  /**
   * One call, start to finish: who is asking and how often, then the parameters, then the answer,
   * with the device's authority asked again after each wait and once more at the end.
   */
  private async answer<S extends z.ZodType, R>(
    schema: S,
    buckets: readonly MobileBucket[],
    raw: unknown,
    authority: MobileReadAuthority,
    produce: (call: Call<z.infer<S>>) => Promise<R>,
  ): Promise<R> {
    try {
      const viewer = this.opts.facade.admitDevice(authority, buckets);
      const params = schema.safeParse(raw ?? {});
      if (!params.success) throw mobileError("PROTOCOL_MESSAGE");
      const alive = this.opts.facade.authorityCheck(viewer, authority);
      const visible = async (ref: MobileFileRef): Promise<void> => {
        const runId = await this.opts.index.owner(ref);
        const allowed = runId !== undefined && (await this.opts.allowsRun(viewer.principal, runId));
        alive();
        if (!allowed) throw mobileError("ARTIFACT_MISSING");
      };
      const result = await produce({ viewer, params: params.data, visible });
      await authority.seen?.(viewer);
      alive();
      return result;
    } catch (error) {
      throw fileError(error);
    }
  }
}
