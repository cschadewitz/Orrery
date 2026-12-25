/**
 * The mark a system puts on a file that came from the internet (#2542), so that it asks before it
 * runs one and other programs open it with care: the `Zone.Identifier` stream on Windows, the
 * `com.apple.quarantine` attribute on macOS. Each is read back, because a file system without
 * streams or attributes may take the write and keep nothing.
 *
 * Linux has no such mark. Its `user.xdg.origin.url` only notes an address and protects from
 * nothing, so it is not written and nothing is claimed. No mark here says which host or address a
 * file came from.
 */
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { promisify } from "node:util";

/** `none`: this system has no such mark. */
export type Mark = "marked" | "failed" | "none";

/** What the marks are written with. A test for another system than its own gives its own. */
export interface MarkTools {
  platform: NodeJS.Platform;
  writeStream(path: string, text: string): Promise<void>;
  readStream(path: string): Promise<string>;
  /** Runs `/usr/bin/xattr`, macOS's own tool, and answers what it printed. */
  xattr(args: readonly string[]): Promise<string>;
}

export const NATIVE_MARKS: MarkTools = {
  platform: process.platform,
  writeStream: (path, text) => writeFile(path, text),
  readStream: (path) => readFile(path, "utf8"),
  xattr: async (args) => (await promisify(execFile)("/usr/bin/xattr", [...args], { timeout: 10_000 })).stdout,
};

/** Zone 3 is the internet. */
const ZONE = "[ZoneTransfer]\r\nZoneId=3\r\n";
const QUARANTINE = "com.apple.quarantine";

export async function markFromInternet(path: string, tools: MarkTools = NATIVE_MARKS): Promise<Mark> {
  try {
    if (tools.platform === "win32") {
      const stream = `${path}:Zone.Identifier`;
      await tools.writeStream(stream, ZONE);
      return (await tools.readStream(stream)) === ZONE ? "marked" : "failed";
    }
    if (tools.platform === "darwin") {
      // Downloaded, not yet approved; when; by which app; an id of its own.
      const seconds = Math.floor(Date.now() / 1000).toString(16);
      await tools.xattr(["-w", QUARANTINE, `0081;${seconds};Orrery;${randomUUID().toUpperCase()}`, path]);
      return (await tools.xattr(["-p", QUARANTINE, path])).startsWith("0081;") ? "marked" : "failed";
    }
    return "none";
  } catch {
    return "failed";
  }
}
