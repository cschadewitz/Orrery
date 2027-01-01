/** The files a person asked to see, of those that are held (#2544): by a part of the name, and by kind. */
import type { FileEntry } from "@orrery/protocol";
import { fileKind } from "../file-kind.js";
import type { ListedFile } from "./file-lister.js";

export type ShownKind = "all" | "pictures" | "media" | "other";

export const SHOWN_KINDS: readonly { id: ShownKind; label: string }[] = [
  { id: "all", label: "All kinds" },
  { id: "pictures", label: "Pictures" },
  { id: "media", label: "Audio and video" },
  { id: "other", label: "Other files" },
];

export interface FileFilter {
  name: string;
  kind: ShownKind;
}

export const NO_FILTER: FileFilter = { name: "", kind: "all" };

/** The name with the folders it is in. */
export const whereItIs = ({ dir, name }: FileEntry): string => (dir === undefined ? name : `${dir}/${name}`);

const KIND: Record<ReturnType<typeof fileKind>, Exclude<ShownKind, "all">> = {
  image: "pictures",
  audio: "media",
  video: "media",
  other: "other",
};

/** Pictures are drawn as tiles and the rest as rows, each in the order of the list. */
export function narrowed(
  files: readonly ListedFile[],
  { name, kind }: FileFilter,
): { pictures: ListedFile[]; others: ListedFile[] } {
  const part = name.trim().toLowerCase();
  const pictures: ListedFile[] = [];
  const others: ListedFile[] = [];
  for (const file of files) {
    const its = KIND[fileKind(file.entry.mediaType)];
    if (kind !== "all" && kind !== its) continue;
    if (part !== "" && !whereItIs(file.entry).toLowerCase().includes(part)) continue;
    (its === "pictures" ? pictures : others).push(file);
  }
  return { pictures, others };
}
