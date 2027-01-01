/** Whether files can be opened here at all: the daemon lists the reads and this app has the bridge. */
import { FILES_LIST_METHOD, FILES_READ_METHOD, FILES_STAT_METHOD } from "@orrery/protocol";

export function filesServed(methods: readonly string[], bridge: unknown): boolean {
  return bridge !== undefined && methods.includes(FILES_STAT_METHOD) && methods.includes(FILES_READ_METHOD);
}

/** Whether the files of a run can also be listed (#2544). */
export const filesListed = (methods: readonly string[], bridge: unknown): boolean =>
  filesServed(methods, bridge) && methods.includes(FILES_LIST_METHOD);
