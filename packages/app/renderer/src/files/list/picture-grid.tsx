/**
 * The pictures of a run as tiles of one size (#2544), over the list of its other files.
 *
 * - **A tile fetches its picture while it is on screen** and gives the address back when it is not, so
 *   a run with a thousand pictures costs what a person looks at. There are no small versions of a
 *   picture: the whole file is fetched, and one over `TILE_MAX_BYTES` says its size instead.
 * - **Nothing moves.** A tile has its size before its picture, and a picture that may move is not drawn
 *   under reduced motion, nor an SVG at all: opening it asks.
 * - It is a `listbox` with one tab stop, like the list below it, and has a keyboard scope of its own,
 *   because here the arrows go sideways too.
 */
import { useCallback, useEffect, useRef, type JSX } from "react";
import { useMediaQuery } from "../../chrome/use-media-query.js";
import { useKeyboard } from "../../keyboard-context.js";
import { scopeProps } from "../../keyboard-map.js";
import { moveIndex, useListKeys, type ListMove } from "../../list/index.js";
import { bytesInWords, textClass } from "../../ui/index.js";
import { drawnUnasked, mayMove } from "../file-kind.js";
import { useFile } from "../use-file.js";
import type { ListedFile } from "./file-lister.js";
import { whereItIs } from "./filter.js";
import { useOnScreen } from "./on-screen.js";

export const TILE_MAX_BYTES = 10 * 1024 * 1024;

export interface PictureGridProps {
  pictures: readonly ListedFile[];
  selected: string | undefined;
  onSelect: (id: string) => void;
  onOpen: (file: ListedFile) => void;
}

export function PictureGrid({ pictures, selected, onSelect, onOpen }: PictureGridProps): JSX.Element {
  const grid = useRef<HTMLDivElement>(null);
  const keyboard = useKeyboard();
  const index = pictures.findIndex(({ id }) => id === selected);

  const go = useRef<(by: ListMove | number) => void>(() => {});
  go.current = (by) => {
    const tiles = [...(grid.current?.children ?? [])] as HTMLElement[];
    const columns = columnsOf(tiles);
    const from = index < 0 ? undefined : index;
    const to =
      typeof by === "number"
        ? moveIndex(by > 0 ? "next" : "previous", from, pictures.length, 1)
        : by === "next" || by === "previous"
          ? line(from, by === "next" ? columns : -columns, pictures.length)
          : moveIndex(by, from, pictures.length, columns * linesInView(tiles[0]));
    const file = pictures[to];
    if (file === undefined) return;
    onSelect(file.id);
    reveal(tiles[to]);
  };
  useListKeys(
    "line of pictures",
    useCallback((move: ListMove) => go.current(move), []),
    "run-pictures",
  );

  const open = useRef<() => void>(() => {});
  open.current = () => {
    const file = pictures[index];
    if (file) onOpen(file);
  };
  useEffect(() => {
    const off = [
      { key: "ArrowRight", label: "Next picture", action: () => go.current(1) },
      { key: "ArrowLeft", label: "Previous picture", action: () => go.current(-1) },
      { key: "Enter", label: "Open the selected picture", action: () => open.current() },
    ].map((shortcut) => keyboard.register({ scope: "run-pictures", ...shortcut }));
    return () => off.forEach((unregister) => unregister());
  }, [keyboard]);

  return (
    <div
      ref={grid}
      className="orrery-files__grid"
      role="listbox"
      aria-label="Pictures"
      tabIndex={0}
      {...(index < 0 ? {} : { "aria-activedescendant": pictures[index]!.id })}
      {...scopeProps("run-pictures")}
    >
      {pictures.map((file) => (
        <Tile
          key={file.id}
          file={file}
          selected={file.id === selected}
          onOpen={() => {
            onSelect(file.id);
            onOpen(file);
          }}
        />
      ))}
    </div>
  );
}

function Tile({
  file: { id, entry },
  selected,
  onOpen,
}: {
  file: ListedFile;
  selected: boolean;
  onOpen: () => void;
}): JSX.Element {
  const [ref, near] = useOnScreen<HTMLDivElement>();
  const where = whereItIs(entry);
  return (
    <div
      ref={ref}
      id={id}
      role="option"
      aria-selected={selected}
      aria-label={where}
      title={where}
      className="orrery-files__tile"
      onClick={onOpen}
    >
      <span className={`orrery-files__frame ${textClass("caption")}`}>
        {/* Another version of the file is another picture. */}
        {near && <Picture key={`${entry.at} ${entry.size}`} entry={entry} />}
      </span>
      <span className={`orrery-files__name orrery-truncate ${textClass("mono-id")}`}>{entry.name}</span>
    </div>
  );
}

function Picture({ entry }: { entry: ListedFile["entry"] }): JSX.Element {
  const still = useMediaQuery("(prefers-reduced-motion: reduce)") && mayMove(entry.mediaType);
  if (!drawnUnasked(entry.mediaType)) return <>SVG</>;
  if (still) return <>May move</>;
  if ((entry.size ?? 0) > TILE_MAX_BYTES) return <>{bytesInWords(entry.size!)}</>;
  return <Fetched entry={entry} />;
}

function Fetched({ entry }: { entry: ListedFile["entry"] }): JSX.Element | null {
  const { opening, lost } = useFile(entry.ref);
  if (opening.state === "opening") return null;
  if (opening.state !== "ready" || !drawnUnasked(opening.mediaType)) return <>Not shown</>;
  const { url } = opening;
  // The tile is named already, and it is opened, not dragged: the address means nothing elsewhere.
  return <img src={url} alt="" draggable={false} onError={() => lost(url)} />;
}

/** The tiles beside each other in the first line: as many as fit, which only the layout knows. */
function columnsOf(tiles: readonly HTMLElement[]): number {
  const second = tiles.findIndex((tile) => tile.offsetTop !== tiles[0]?.offsetTop);
  return second < 0 ? Math.max(1, tiles.length) : second;
}

const scrollerOf = (tile: Element | undefined): Element | null | undefined => tile?.closest(".orrery-list__scroller");

function linesInView(tile: HTMLElement | undefined): number {
  const height = scrollerOf(tile)?.clientHeight ?? 0;
  return tile === undefined || tile.offsetHeight === 0 ? 1 : Math.max(1, Math.floor(height / tile.offsetHeight));
}

/** The tile in the line above or below. At an end the selection stays, and the last line may be short. */
function line(from: number | undefined, by: number, count: number): number {
  if (from === undefined) return by > 0 ? 0 : count - 1;
  const to = from + by;
  if (to < 0) return from;
  const columns = Math.abs(by);
  const isLastLine = Math.floor(from / columns) === Math.floor((count - 1) / columns);
  return to < count ? to : isLastLine ? from : count - 1;
}

/** As the list below does for a row: it moves only when the tile is not whole in view. */
function reveal(tile: HTMLElement | undefined): void {
  const scroller = scrollerOf(tile);
  if (!tile || !scroller) return;
  const { top, bottom } = tile.getBoundingClientRect();
  const view = scroller.getBoundingClientRect();
  if (top < view.top) scroller.scrollTop += top - view.top;
  else if (bottom > view.bottom) scroller.scrollTop += bottom - view.bottom;
}
