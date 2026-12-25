/**
 * A folder inside the one a person chose (#2544), named by a daemon and so by an agent: every part of
 * it is made a safe name (`safe-name.ts`), and is a real folder and not a link, whether it was there
 * or is made now. So nothing named here is written outside the chosen folder, not even through a link
 * that is already in it.
 *
 * It is looked at once, before a file is written. A program on this computer that puts a link in a
 * folder's place in the moment after that is not held off.
 */
import { lstat, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { safeName } from "./safe-name.js";

/** Something other than a folder has the name. */
export class InTheWay extends Error {}

/** `dir` has `/` between its parts, and none or an empty one is the chosen folder itself. */
export async function folderInside(chosen: string, dir = ""): Promise<string> {
  let folder = chosen;
  for (const part of dir.split("/")) {
    if (part === "" || part === ".") continue;
    folder = join(folder, safeName(part));
    await mkdir(folder).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "EEXIST") throw error;
    });
    // A link is no folder here, whatever it leads to. On Windows a junction is a link too.
    if (!(await lstat(folder)).isDirectory()) throw new InTheWay("There is something else in the folder's place");
  }
  return folder;
}
