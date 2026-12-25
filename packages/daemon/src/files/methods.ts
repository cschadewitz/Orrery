/**
 * The two file reads (#2534, protocol 2.193), for a daemon whose `remote-files` flag is on. Both only
 * read, so a `--read-only` daemon answers them too.
 */
import {
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  FilesReadParamsSchema,
  FilesStatParamsSchema,
  type FilesReadParams,
  type FilesStatParams,
} from "@orrery/protocol";
import type { MethodContext, MethodTable } from "../methods.js";
import type { FileCall, FilesModel } from "./model.js";

const callOf = ({ recordWorkspaceRead }: MethodContext): FileCall => ({ recordWorkspaceRead });

export function fileMethods(files: FilesModel): MethodTable {
  return {
    [FILES_STAT_METHOD]: {
      params: FilesStatParamsSchema,
      handle: (params: FilesStatParams, ctx) => files.stat(params.ref, { ...callOf(ctx), knownHash: params.knownHash }),
    },
    [FILES_READ_METHOD]: {
      params: FilesReadParamsSchema,
      handle: (params: FilesReadParams, ctx) => files.read(params, callOf(ctx)),
    },
  };
}
