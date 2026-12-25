/** Whether files can be opened here at all: the daemon lists the reads and this app has the bridge. */
import { FILES_READ_METHOD, FILES_STAT_METHOD } from "@orrery/protocol";

export function filesServed(methods: readonly string[], bridge: unknown): boolean {
  return bridge !== undefined && methods.includes(FILES_STAT_METHOD) && methods.includes(FILES_READ_METHOD);
}
