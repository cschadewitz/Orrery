/**
 * The menu of a row that names files (#2541): open one, copy its path as it is written, or copy a
 * link to it (`file-link.ts`).
 */
import type { JSX } from "react";
import type { FileRef } from "@orrery/protocol";
import { Menu, type MenuItem } from "../ui/index.js";
import { connectionOnScreen, fileUrl } from "./file-link.js";
import { openFile } from "./open-file.js";

export interface NamedFile {
  /** The path or the name, as the row shows it. */
  text: string;
  ref: FileRef;
  line?: number | undefined;
}

/** Open what a row names. A path is its own name; anything else is called what the row calls it. */
export function openNamed({ text, ref, line }: NamedFile): void {
  openFile({ ref, ...(ref.kind === "workspace" ? {} : { name: text }), ...(line === undefined ? {} : { line }) });
}

export interface FileMenuProps {
  files: readonly NamedFile[];
  /** Leave out **Open**, for a file that is what is on screen. */
  opened?: boolean;
  /** Drawn on the trigger. By default the mark for "more". */
  children?: string;
  /** Out of the tab order, in a row that is not the selected one. */
  tabStop?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

export function FileMenu({
  files,
  opened = false,
  children,
  tabStop = true,
  open,
  onOpenChange,
}: FileMenuProps): JSX.Element | null {
  const items = files.flatMap(({ text, ref }, at): MenuItem[] => {
    /* One file needs no telling apart; of several, each choice says which. */
    const which = files.length === 1 ? {} : { hintMachine: text };
    return [
      ...(opened ? [] : [{ id: `open ${at}`, label: "Open", ...which }]),
      ...(ref.kind === "workspace" ? [{ id: `path ${at}`, label: "Copy path", ...which }] : []),
      { id: `link ${at}`, label: "Copy link", ...(files.length === 1 ? { hintMachine: "orrery://" } : which) },
    ];
  });
  return (
    <Menu
      label={
        // What is drawn on it is in its name, for somebody who says what they see.
        children !== undefined
          ? `${children} files`
          : files.length === 1
            ? `Actions for ${files[0]!.text}`
            : "Files on this row"
      }
      items={items}
      triggerClassName={`orrery-bare orrery-filemenu${children === undefined ? " orrery-filemenu--more" : ""}`}
      triggerProps={tabStop ? {} : { tabIndex: -1 }}
      {...(open === undefined ? {} : { open })}
      {...(onOpenChange === undefined ? {} : { onOpenChange })}
      onChoose={({ id }) => {
        const [act, at] = id.split(" ");
        const file = files[Number(at)]!;
        if (act === "open") openNamed(file);
        // A clipboard that refuses, or is not there, is nothing a menu can do anything about.
        else void navigator.clipboard?.writeText(act === "path" ? pathOf(file) : linkTo(file));
      }}
    >
      {children ?? "…"}
    </Menu>
  );
}

const pathOf = ({ ref, text }: NamedFile): string => (ref.kind === "workspace" ? ref.path : text);

function linkTo({ ref, line }: NamedFile): string {
  const connection = connectionOnScreen();
  return fileUrl({
    target: line === undefined ? { ref } : { ref, line },
    ...(connection === undefined ? {} : { connection }),
  });
}
