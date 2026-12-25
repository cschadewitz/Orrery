/**
 * Open the file an `orrery://file/…` link means (#2541), or say in one sentence why not. A link is
 * held to what a click on a path is held to: the daemon shows files, the credential may read a
 * run's workspace, and then the daemon decides about this file when the panel asks for it.
 *
 * A link that names a connection is followed on that one only, and never connects to it: a person
 * chooses where the app connects. One that names none is followed where the app is.
 */
import { connectionOnScreen, type FileLink } from "./file-link.js";
import { filesServed } from "./files-served.js";
import { openFile } from "./open-file.js";
import { workspaceAccess } from "./workspace-access.js";

const ELSEWHERE = "This link is to a file on another connection. Connect to it, then open the link again.";
const NOT_SERVED = "This daemon does not send the files of a run, so this link cannot be opened here.";
const NOT_ALLOWED = "Files in a run's workspace cannot be read on this connection, so this link cannot be opened here.";

/** `wanted`: nobody has followed another link since. */
export async function followFileLink(
  { target, connection }: FileLink,
  wanted: () => boolean,
): Promise<string | undefined> {
  const { methods, authority } = window.orrery.connection.read();
  const { files } = window.orrery;
  const elsewhere = (): boolean => connection !== undefined && connection !== connectionOnScreen();
  if (elsewhere()) return ELSEWHERE;
  if (files === undefined || !filesServed(methods ?? [], files)) return NOT_SERVED;
  const allowed = target.ref.kind !== "workspace" || (await workspaceAccess(files, authority));
  if (!wanted()) return undefined;
  if (!allowed) return NOT_ALLOWED;
  // The app may have been connected to something else while that was asked.
  if (elsewhere()) return ELSEWHERE;
  openFile(target);
  return undefined;
}
