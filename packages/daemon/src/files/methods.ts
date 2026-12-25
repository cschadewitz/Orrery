/**
 * The two file reads (#2534, protocol 2.193) and the list of a run's files (#2544, 2.196), for a
 * daemon whose `remote-files` flag is on. All only read, so a `--read-only` daemon answers them too.
 */
import {
  FILES_LIST_METHOD,
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  FilesListParamsSchema,
  FilesReadParamsSchema,
  FilesStatParamsSchema,
  type FilesListParams,
  type FilesReadParams,
  type FilesStatParams,
} from "@orrery/protocol";
import type { MethodContext, MethodTable } from "../methods.js";
import type { FileList } from "./list/model.js";
import type { FileCall, FilesModel } from "./model.js";

const callOf = ({ recordWorkspaceRead }: MethodContext): FileCall => ({ recordWorkspaceRead });

export function fileMethods(files: FilesModel, fileList: FileList): MethodTable {
  return {
    [FILES_STAT_METHOD]: {
      params: FilesStatParamsSchema,
      handle: (params: FilesStatParams, ctx) => files.stat(params.ref, { ...callOf(ctx), knownHash: params.knownHash }),
    },
    [FILES_READ_METHOD]: {
      params: FilesReadParamsSchema,
      handle: (params: FilesReadParams, ctx) => files.read(params, callOf(ctx)),
    },
    [FILES_LIST_METHOD]: {
      params: FilesListParamsSchema,
      handle: (params: FilesListParams, ctx) => fileList.list(params, { folders: ctx.listsWorkspaceFiles === true }),
    },
  };
}
