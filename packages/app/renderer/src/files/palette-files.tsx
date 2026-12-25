/**
 * The files opened lately, in the command palette (#2541): the last `RECENT_FILES` anybody opened
 * in this window, the latest first. Their names are held here and nowhere else: they are not saved,
 * and go with the window or with a change of connection.
 */
import { useCallback, useEffect, useRef } from "react";
import type { FileRef } from "@orrery/protocol";
import { useConnection } from "../chrome/use-connection.js";
import { matches, usePaletteSource } from "../palette/sources.js";
import { filesServed } from "./files-served.js";
import { fileTargetName, onOpenFile, openFile, type OpenFileTarget } from "./open-file.js";

export const RECENT_FILES = 20;

export function PaletteFiles(): null {
  const recent = useRef<ReadonlyMap<string, OpenFileTarget>>(new Map());
  const served = filesServed(useConnection().methods, window.orrery.files);

  useEffect(
    () =>
      onOpenFile(({ ref, name, line }) => {
        const target = { ref, ...(name === undefined ? {} : { name }), ...(line === undefined ? {} : { line }) };
        const key = keyOf(ref);
        const others = [...recent.current].filter(([other]) => other !== key);
        recent.current = new Map([[key, target] as const, ...others].slice(0, RECENT_FILES));
      }),
    [],
  );

  usePaletteSource(
    "files",
    "navigation",
    useCallback(
      (query: string) =>
        (served ? [...recent.current] : [])
          .map(([id, target]) => ({ id, target, name: fileTargetName(target), detail: whereIs(target) }))
          .filter(({ name, detail }) => matches(query, name, detail))
          .map(({ id, target, name, detail }) => ({
            id,
            label: `Open file ${name}`,
            labelMachine: name,
            detail,
            detailIsMachine: target.ref.kind === "workspace",
            // The palette has closed and given focus back by now, so closing the file goes there too.
            run: () => openFile(target),
          })),
      [served],
    ),
  );
  return null;
}

const keyOf = (ref: FileRef): string =>
  ref.kind === "artifact"
    ? `artifact ${ref.artifactId}`
    : ref.kind === "media"
      ? `media ${ref.runId} ${ref.mediaId}`
      : `workspace ${ref.runId} ${ref.stepRunId ?? ""} ${ref.path}`;

/** What tells two files of one name apart. */
const whereIs = ({ ref, line }: OpenFileTarget): string =>
  ref.kind === "workspace"
    ? line === undefined
      ? ref.path
      : `${ref.path}:${line}`
    : ref.kind === "artifact"
      ? "Artifact"
      : "Returned by a tool";
