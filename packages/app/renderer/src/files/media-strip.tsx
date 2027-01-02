/**
 * A row of small previews: the pictures and recordings of one update, one tool call or one
 * approval (#2541). Pressing one shows the file in the docked panel.
 *
 * - **Its height is fixed**, `rows` lines of output, before anything is fetched and whatever
 *   arrives, so it can stand in a list whose rows are counted and over buttons that must not move.
 * - **A picture is fetched once it is on screen** and has stayed there for a moment, so scrolling
 *   past a thousand of them fetches none. A recording, an SVG, a large picture, and one that may
 *   move under reduced motion, are a card with a name: they wait to be opened.
 * - **At most `STRIP_SHOWN`**, and the rest are in the menu at the end, which says how many.
 */
import { useEffect, useRef, useState, type CSSProperties, type JSX } from "react";
import type { FileRef } from "@orrery/protocol";
import { useMediaQuery } from "../chrome/use-media-query.js";
import { bytesInWords, textClass } from "../ui/index.js";
import { drawnUnasked, fileKind, mayMove, type FileKind } from "./file-kind.js";
import { FileMenu } from "./file-menu.js";
import { openFile } from "./open-file.js";
import { plainName } from "./plain-name.js";
import { useFile } from "./use-file.js";
import { useSettledOnScreen } from "./use-settled-on-screen.js";

export const STRIP_SHOWN = 3;
/** A larger picture is fetched when it is opened, not for a preview. */
export const PREVIEW_MAX_BYTES = 8 * 1024 * 1024;

export interface StripFile {
  ref: FileRef;
  name?: string | undefined;
  mediaType: string;
  size: number;
}

/** What a picture or recording an agent returned is called, when it gave no name. */
const NAMELESS: Readonly<Record<FileKind, string>> = {
  image: "Picture",
  audio: "Recording",
  video: "Video",
  other: "File",
};

const nameOf = ({ name, mediaType }: StripFile): string => plainName(name ?? "") || NAMELESS[fileKind(mediaType)];

export interface MediaStripProps {
  files: readonly StripFile[];
  /** How many lines of output it is tall. */
  rows: number;
  /** Its items are tab stops. Those of a list row are only while the row is the selected one. */
  tabStop?: boolean;
}

export function MediaStrip({ files, rows, tabStop = true }: MediaStripProps): JSX.Element {
  const rest = files.slice(STRIP_SHOWN);
  return (
    <span className="orrery-strip" style={{ "--strip-rows": rows } as CSSProperties}>
      {files.slice(0, STRIP_SHOWN).map((file, at) => (
        <Item key={at} file={file} tabStop={tabStop} />
      ))}
      {rest.length > 0 && (
        <FileMenu files={rest.map((file) => ({ text: nameOf(file), ref: file.ref }))} tabStop={tabStop}>
          {`${rest.length} more`}
        </FileMenu>
      )}
    </span>
  );
}

function Item({ file, tabStop }: { file: StripFile; tabStop: boolean }): JSX.Element {
  const { ref, mediaType, size } = file;
  const name = nameOf(file);
  const reducedMotion = useMediaQuery("(prefers-reduced-motion: reduce)");
  const previewed = drawnUnasked(mediaType) && size <= PREVIEW_MAX_BYTES && !(reducedMotion && mayMove(mediaType));
  const button = useRef<HTMLButtonElement>(null);
  const seen = useSettledOnScreen(button, previewed);
  const [failed, setFailed] = useState(false);
  const facts = `${bytesInWords(size)} · ${mediaType}`;
  return (
    <button
      ref={button}
      type="button"
      className="orrery-bare orrery-strip__item"
      data-kind={previewed && !failed ? "picture" : "card"}
      tabIndex={tabStop ? 0 : -1}
      aria-label={`Open ${name}, ${facts}`}
      title={`${name} · ${facts}`}
      onClick={() => openFile({ ref, name })}
    >
      {previewed && !failed ? (
        seen && <Picture file={ref} onFailed={() => setFailed(true)} />
      ) : (
        <>
          <span className={`orrery-strip__name ${textClass("mono-id")}`}>{name}</span>
          <span className={`orrery-strip__facts ${textClass("caption")}`}>{bytesInWords(size)}</span>
        </>
      )}
    </button>
  );
}

/** Decoration: the button has the name. Its address is held for as long as it is in the document. */
function Picture({ file, onFailed }: { file: FileRef; onFailed: () => void }): JSX.Element | null {
  const { opening } = useFile(file);
  const shown = opening.state === "ready" && drawnUnasked(opening.mediaType) ? opening.url : undefined;
  const none = opening.state !== "opening" && shown === undefined;
  useEffect(() => {
    if (none) onFailed();
  }, [none, onFailed]);
  return shown !== undefined ? (
    <img className="orrery-strip__picture" src={shown} alt="" draggable={false} onError={onFailed} />
  ) : null;
}
