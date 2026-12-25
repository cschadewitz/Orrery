/**
 * `openFile` — show a file of a run in the docked panel, from anywhere (#2541, incubating flag
 * `remote-files`).
 *
 * A file is named in places that share no tree: a line of output, a tool's row, an approval, an
 * answer from the coordinator, the palette. Each of them calls this and nothing else. The chrome
 * listens (`chrome/use-dock.ts`), because opening one also opens the dock, and closing it puts
 * focus back where it was; so where focus is now is noted here, in the call.
 *
 * Naming a file proves nothing about it. The daemon decides whether this person may read it, when
 * the panel asks (`use-file.ts`).
 */
import type { FileRef } from "@orrery/protocol";
import { plainName } from "./plain-name.js";
import { parseId } from "../ui/object-id-model.js";
import { rememberFocus, type FocusPoint } from "../ui/return-focus.js";

export interface OpenFileTarget {
  ref: FileRef;
  /** What the caller calls the file, shown until the daemon has described it. */
  name?: string;
  /** Counted from 1. Text opens there; a file with no lines ignores it. */
  line?: number;
}

export interface OpenFileRequest extends OpenFileTarget {
  /** Distinct per call, so the same file asked for again is shown again, at its line. */
  seq: number;
  from: FocusPoint;
}

const listeners = new Set<(request: OpenFileRequest) => void>();
let seq = 0;

export function openFile(target: OpenFileTarget): void {
  seq += 1;
  const request = { ...target, seq, from: rememberFocus() };
  for (const listener of [...listeners]) listener(request);
}

export function onOpenFile(listener: (request: OpenFileRequest) => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

/** What to call the file until the daemon has: the caller's name, the last part of its path, or of its id. */
export function fileTargetName({ ref, name }: Pick<OpenFileTarget, "ref" | "name">): string {
  if (name !== undefined && plainName(name) !== "") return plainName(name);
  if (ref.kind === "workspace") return ref.path.split(/[\\/]/).pop() || ref.path;
  return parseId(ref.kind === "artifact" ? ref.artifactId : ref.mediaId).tail();
}
