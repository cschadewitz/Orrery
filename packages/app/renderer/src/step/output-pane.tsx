/**
 * `OutputPane` — a step's agent output, one line per row, virtualised.
 *
 * The rows are *lines* at `row-log`, which is what makes a screen of log worth scrolling
 * (docs/design/30-long-running-content.md): fixed height, `white-space: pre`, no wrapping,
 * and a line longer than 2,000 characters collapsed to `… n more characters` rather than
 * allowed to own the screen. The substrate underneath is the same `VirtualList` the run
 * list uses, in the `stream` scope, so `J`/`K` and the page keys mean "next line" here
 * while still meaning "next run" over there.
 *
 * The three behaviours worth reading before changing anything:
 *
 * - **Following and held.** Following is pinned to the end; scrolling away stops it
 *   *immediately* and nothing scrolls under the reader's eyes after that. The jump button
 *   says how many lines have arrived since. Returning to the bottom by any means — the
 *   button, `⇧G`, or `End`, which is the substrate's own "last line" — re-enters
 *   following, which is why `End` is not registered again here: it is already the
 *   substrate's in this scope, and selecting the last row is what re-entering following
 *   means.
 * - **Search is over the buffer, and says so.** `/` searches the lines that are held, not
 *   the log on disk: the protocol has no text parameter over events, and a search that
 *   only saw what happened to be in memory while claiming otherwise would be a lie. The
 *   count beside the field is how many it found and in what.
 * - **A labelled `log` region that never speaks** (rule 11, #167). The spec asks for two
 *   things at once and they pull against each other: the pane is "a labelled `log` region
 *   the person reads on demand", *and* streaming output is not a live region, because an
 *   agent producing forty lines a second would make the app unusable with a screen reader.
 *   `role="log"` on its own gives the second away — the role carries an implicit
 *   `aria-live="polite"`, so the role by itself *is* the flood. So the role is stated and
 *   the live behaviour is turned off beside it with an explicit `aria-live="off"`. What
 *   that buys is navigation without narration: the pane appears in the region list a
 *   screen reader offers, named for the step it belongs to ("Output of build, attempt 2",
 *   `outputLabel` at the bottom of this file), and a person goes to it and reads it when
 *   they choose to. What announces instead is the app's one polite live region
 *   (`a11y/announcer.tsx`): step transitions and terminal states, which is the part of the
 *   flood worth hearing. Do not drop the `aria-live="off"` to "complete" the role — that
 *   attribute is the whole of what keeps this pane usable.
 * - **Files are opened from here (#2541), where the app may show them.** `place` says so: a path
 *   in a line is a link (`files/path-tokens.ts` says which text is one, from the text alone and
 *   only for the rows in the document), and an update's pictures are a strip `MEDIA_ROWS` rows
 *   tall. The list is a `grid` then, because its rows have controls in them. The list stays one
 *   tab stop: only the selected row's links are more, and `Enter` opens what that row names.
 */
import {
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type JSX,
  type ReactNode,
  type KeyboardEvent as ReactKeyboardEvent,
  type Ref,
} from "react";
import { useKeyboard } from "../keyboard-context.js";
import { VirtualList, type VirtualListHandle } from "../list/index.js";
import { Text, counted, textClass } from "../ui/index.js";
import {
  FileMenu,
  LinkedText,
  MediaStrip,
  openNamed,
  pathsIn,
  type NamedFile,
  type PathToken,
  type RunPlace,
} from "../files/index.js";
import { MEDIA_ROWS, foldLabel, type LineRow, type MediaRow, type OutputRow } from "./line-buffer.js";

/** The first row of the pane: what is, or is not, in front of what the buffer holds. */
interface EdgeRow {
  kind: "edge";
  key: string;
  /** The `before` cursor, or `undefined` when this is genuinely the start of the output. */
  before: number | undefined;
}

type PaneRow = OutputRow | EdgeRow;

export interface OutputPaneHandle {
  /** After a page lands in front of the list, keep the reader where they were. */
  shiftBy: (rows: number) => void;
  reveal: (index: number) => void;
}

export interface OutputPaneProps {
  /** The lines, and the seams where the stream stopped and started again. */
  rows: readonly OutputRow[];
  /** What the pane is called for a screen reader: "Output of build, attempt 2". */
  label: string;
  /** True while the step is producing output; draws the caret at the end of the stream. */
  streaming: boolean;
  /** `following` pins to the end; `held` shows the jump button. */
  mode: "following" | "held";
  /** Lines that have arrived since following stopped. */
  pending: number;
  /** Set when there is output in front of the buffer: renders **Load earlier output**. */
  trimmedBefore?: number;
  loadingEarlier?: boolean;
  onJumpToLatest: () => void;
  /** Called once when a scroll leaves the end while following. */
  onHold: () => void;
  onLoadEarlier?: () => void;
  /** Whose files the output names. Absent: this app cannot show files, and every row is plain text. */
  files?: OutputFiles | undefined;
  className?: string;
  ref?: Ref<OutputPaneHandle>;
}

export interface OutputFiles {
  place: RunPlace;
  /** Paths in the workspace may be links: the credential may read them (`files/workspace-access.ts`). */
  paths: boolean;
}

const rowId = (row: PaneRow): string => `log-${row.key}`;

/** A row's text, for search. Seams and the edge marker have none to match on. */
const textOfRow = (row: PaneRow): string => (row.kind === "line" ? row.text : "");

/** `14:02:31` — the seam says when, in the one format a log correlates with. */
function clockOf(iso: string): string {
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return iso;
  const pad = (n: number): string => String(n).padStart(2, "0");
  return `${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`;
}

export function OutputPane(props: OutputPaneProps): JSX.Element {
  const {
    rows,
    label,
    streaming,
    mode,
    pending,
    trimmedBefore,
    loadingEarlier = false,
    onJumpToLatest,
    onHold,
    onLoadEarlier,
    files,
    className,
    ref,
  } = props;

  const keyboard = useKeyboard();
  const list = useRef<VirtualListHandle>(null);
  const search = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<number | undefined>(undefined);

  /* The edge marker is always row zero, in one of its two readings: "there is more in
     front of this, and here is how to get it", or "this is where the output starts". The
     second is not decoration — docs/design/30-long-running-content.md's rule is that the
     app never *silently* shows a partial log, and a row that says which of the two you are
     looking at is the whole of that promise. Keeping it at index 0 in both readings also
     keeps `shiftBy` arithmetic honest: the row count in front of the lines never changes
     under a page that just landed. */
  const items = useMemo<PaneRow[]>(
    () => [{ kind: "edge", key: "edge", before: trimmedBefore }, ...rows],
    [rows, trimmedBefore],
  );

  const matches = useMemo<number[]>(() => {
    const needle = query.trim().toLowerCase();
    if (needle === "") return [];
    const found: number[] = [];
    for (let i = 0; i < items.length; i++) {
      if (textOfRow(items[i]!).toLowerCase().includes(needle)) found.push(i);
    }
    return found;
  }, [items, query]);

  /* Everything the shortcuts act on, through refs, so the five registrations below happen
     once for the life of the pane rather than on every frame of a stream. */
  const state = useRef({ items, matches, selected, onJumpToLatest, files });
  state.current = { items, matches, selected, onJumpToLatest, files };
  /* The selected row's menu, which `Enter` opens on a row that names several files. */
  const [menuOpen, setMenuOpen] = useState(false);

  const goTo = useCallback((to: number) => {
    const index = pastSpacers(state.current.items, to, undefined);
    setSelected(index);
    setMenuOpen(false);
    list.current?.reveal(to);
  }, []);

  const cycle = useCallback(
    (delta: number) => {
      const { matches: found, selected: at } = state.current;
      if (found.length === 0) return;
      const from = at ?? -1;
      const next =
        delta > 0
          ? (found.find((i) => i > from) ?? found[0]!)
          : ([...found].reverse().find((i) => i < from) ?? found[found.length - 1]!);
      goTo(next);
    },
    [goTo],
  );

  useEffect(() => {
    const shortcuts = [
      {
        key: "G",
        label: "Top of the output",
        action: () => goTo(0),
      },
      {
        key: "Shift+G",
        label: "Latest output, and follow it",
        action: () => {
          goTo(Math.max(0, state.current.items.length - 1));
          state.current.onJumpToLatest();
        },
      },
      { key: "/", label: "Search the output held in memory", action: () => search.current?.focus() },
      { key: "N", label: "Next match", action: () => cycle(1) },
      { key: "Shift+N", label: "Previous match", action: () => cycle(-1) },
    ];
    const off = shortcuts.map((s) => keyboard.register({ scope: "stream", ...s }));
    return () => off.forEach((u) => u());
  }, [keyboard, goTo, cycle]);

  const opens = files !== undefined;
  useEffect(() => {
    if (!opens) return;
    return keyboard.register({
      scope: "stream",
      key: "Enter",
      label: "Open the file on this line",
      action: () => {
        const { items: now, selected: at, files: from } = state.current;
        const row = at === undefined ? undefined : now[at];
        const named = row === undefined ? [] : filesOn(row, from);
        if (named.length > 1) setMenuOpen(true);
        else if (named[0] !== undefined) openNamed(named[0]);
      },
    });
  }, [keyboard, opens]);

  useImperativeHandle(
    ref,
    () => ({
      shiftBy: (n: number) => list.current?.shiftBy(n),
      reveal: (index: number) => list.current?.reveal(index),
    }),
    [],
  );

  const select = useCallback(
    (to: number) => {
      const index = pastSpacers(state.current.items, to, state.current.selected);
      setSelected(index);
      // Pressing the row's own menu is a press on the row as well, and must not close it.
      if (index !== state.current.selected) setMenuOpen(false);
      // All of a strip, not only the row that draws it.
      if (state.current.items[index]?.kind === "media") list.current?.reveal(index + MEDIA_ROWS - 1);
      // Returning to the end by any means re-enters following — including `End`, which is
      // the substrate's and must not be registered a second time in this scope.
      if (to === items.length - 1) onJumpToLatest();
    },
    [items.length, onJumpToLatest],
  );

  /** `Enter` commits the search and hands focus back to the lines, where `N` works. */
  const onSearchKey = (event: ReactKeyboardEvent<HTMLInputElement>): void => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    const first = matches[0];
    if (first !== undefined) {
      goTo(first);
      list.current?.focus();
    }
  };

  const last = items.length - 1;

  return (
    <div
      className={["orrery-log", textClass("mono-log"), className].filter(Boolean).join(" ")}
      /* The region, its name and its silence, in that order — see the header. The role is
         what puts the output in a screen reader's region list; `aria-live="off"` is what
         stops the role's implicit `polite` from reading the stream out loud. */
      role="log"
      aria-live="off"
      aria-label={label}
    >
      <div className={`orrery-pane__head ${textClass("label-strong")}`}>
        <span>Output</span>
        <input
          ref={search}
          className={`orrery-input ${textClass("mono-body")} orrery-step__find`}
          type="search"
          value={query}
          aria-label="Search the output held in memory"
          placeholder="Search buffered lines"
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={onSearchKey}
        />
        {query.trim() !== "" && (
          <Text style="caption" className="orrery-faint">
            {`${matches.length} in ${rows.length - rows.filter(isSpacer).length} buffered lines`}
          </Text>
        )}
      </div>

      <VirtualList
        className="orrery-step__stream"
        label={label}
        noun="line"
        scope="stream"
        items={items}
        rowId={rowId}
        rowClassName={rowClassName}
        {...(opens ? { role: "grid" as const, rowProps } : {})}
        renderRow={(row, index, isSelected) => (
          <Row
            row={row}
            caret={streaming && index === last}
            loading={loadingEarlier}
            onLoadEarlier={onLoadEarlier}
            files={files}
            selected={isSelected}
            menuOpen={menuOpen}
            onMenuOpen={setMenuOpen}
          />
        )}
        selectedIndex={selected}
        onSelect={select}
        follow={mode === "following"}
        onHold={onHold}
        ref={list}
      />

      {mode === "held" && (
        <button type="button" className={`orrery-jump ${textClass("caption")}`} onClick={onJumpToLatest}>
          {/* The count is the point: "go to the end" is worth less than "412 lines have
              happened since you stopped looking". */}
          {`↓ ${counted(pending, "new line")}`}
        </button>
      )}
    </div>
  );
}

/**
 * Every row is exactly one `--row-h` tall, whichever of the three kinds it is (rule 9).
 *
 * A seam takes `.orrery-timeline-rule` *instead of* `.orrery-log__line`, not as well: the rule
 * draws its hairline with `::before`/`::after` flex fills and the line is a two-column
 * grid, and the two cannot be the same box. `.orrery-step__seam` is what cuts the rule's
 * padding back to the bound row height.
 */
const rowClassName = (row: PaneRow, _index: number, selected: boolean): string => {
  const seam = row.kind === "paused" || row.kind === "reconnected";
  return [
    seam
      ? `orrery-timeline-rule ${textClass("caption")} orrery-step__seam`
      : `orrery-log__line${row.kind === "media" ? " orrery-log__line--media" : ""}`,
    selected ? "orrery-step__line--selected" : "",
  ]
    .filter(Boolean)
    .join(" ");
};

/** A row that only makes the strip above it as tall as it is. */
const isSpacer = (row: PaneRow): boolean => row.kind === "media" && row.part > 0;

const rowProps = (row: PaneRow): Record<string, boolean> => (isSpacer(row) ? { "aria-hidden": true } : {});

/** The row a move to `to` selects: past a strip on the way down, and the strip itself otherwise. */
function pastSpacers(items: readonly PaneRow[], to: number, from: number | undefined): number {
  const row = items[to];
  if (row?.kind !== "media" || row.part === 0) return to;
  const strip = to - row.part;
  const after = strip + MEDIA_ROWS;
  return from !== undefined && from >= strip && from < to && after < items.length ? after : strip;
}

/** The files a row names, whichever way it does. */
function filesOn(row: PaneRow, files: OutputFiles | undefined): NamedFile[] {
  if (files === undefined) return [];
  if (row.kind === "media")
    return stripFiles(row, files.place).map(({ name, ref }) => ({ text: name ?? "Picture", ref }));
  if (row.kind !== "line") return [];
  return pathsOn(row, files, false).map(({ start, end, ref, line }) => ({
    text: row.text.slice(start, end),
    ref,
    line,
  }));
}

const stripFiles = ({ media }: MediaRow, { runId }: RunPlace) =>
  media.map(({ id, name, mediaType, size }) => ({
    ref: { kind: "media" as const, runId, mediaId: id },
    name,
    mediaType,
    size,
  }));

const pathsOn = (row: LineRow, files: OutputFiles, growing: boolean): PathToken[] =>
  files.paths ? pathsIn(row.text, files.place, row.folded > 0 || growing) : [];

interface RowProps {
  row: PaneRow;
  caret: boolean;
  loading: boolean;
  onLoadEarlier?: (() => void) | undefined;
  files: OutputFiles | undefined;
  selected: boolean;
  menuOpen: boolean;
  onMenuOpen: (open: boolean) => void;
}

function Row({ row, caret, loading, onLoadEarlier, files, ...menu }: RowProps): JSX.Element {
  const cell = files === undefined ? {} : CELL;
  if (row.kind === "line")
    return files === undefined ? (
      <Line row={row} caret={caret} />
    ) : (
      <LinkedLine row={row} caret={caret} files={files} {...menu} />
    );
  if (row.kind === "media")
    return files === undefined || row.part > 0 ? <span {...cell} /> : <Media row={row} files={files} {...menu} />;
  if (row.kind === "edge")
    return <Edge before={row.before} loading={loading} onLoadEarlier={onLoadEarlier} cell={cell} />;
  return (
    <span {...cell}>
      {row.kind === "paused" ? `${PAUSED_GLYPH} paused — reconnecting` : `reconnected ${clockOf(row.at)}`}
    </span>
  );
}

/** What a cell is in a `grid`. In a `listbox` a row has no cells. */
const CELL = { role: "gridcell" } as const;

interface RowMenuProps {
  selected: boolean;
  menuOpen: boolean;
  onMenuOpen: (open: boolean) => void;
}

/** A line whose paths are links, and, while it is the selected one, the menu for them. */
function LinkedLine({
  row,
  caret,
  files,
  selected,
  menuOpen,
  onMenuOpen,
}: RowMenuProps & { row: LineRow; caret: boolean; files: OutputFiles }): JSX.Element {
  /* A path the stream has not finished writing is not a path yet. */
  const paths = useMemo(() => pathsOn(row, files, caret), [row, files, caret]);
  return (
    <>
      <Line row={row} caret={caret} cell={CELL}>
        {paths.length === 0 ? row.text : <LinkedText text={row.text} paths={paths} tabStop={selected} />}
      </Line>
      {selected && paths.length > 0 && (
        <span className="orrery-log__menu" {...CELL}>
          <FileMenu files={filesOn(row, files)} open={menuOpen} onOpenChange={onMenuOpen} />
        </span>
      )}
    </>
  );
}

/** The strip of what an update returned, over the rows that follow it. */
function Media({
  row,
  files,
  selected,
  menuOpen,
  onMenuOpen,
}: RowMenuProps & { row: MediaRow; files: OutputFiles }): JSX.Element {
  const strip = useMemo(() => stripFiles(row, files.place), [row, files.place]);
  return (
    <>
      <span className="orrery-log__n" {...CELL}>
        {row.seq}
      </span>
      <span className="orrery-log__strip" {...CELL}>
        <MediaStrip files={strip} rows={MEDIA_ROWS} tabStop={selected} />
      </span>
      {selected && (
        <span className="orrery-log__menu" {...CELL}>
          <FileMenu files={filesOn(row, files)} open={menuOpen} onOpenChange={onMenuOpen} />
        </span>
      )}
    </>
  );
}

function Line({
  row,
  caret,
  cell = {},
  children = row.text,
}: {
  row: LineRow;
  caret: boolean;
  cell?: { role?: "gridcell" };
  children?: ReactNode;
}): JSX.Element {
  return (
    <>
      {/* The line's *event* sequence number, not an ordinal. It repeats when one
          `agent.update` rendered several lines, and that is the honest rendering: a line
          boundary is not a thing the wire can name, and `seq` is what a `before` cursor
          and the trim marker are both written in. */}
      <span className="orrery-log__n" {...cell}>
        {row.seq}
      </span>
      <span
        {...cell}
        className={`orrery-log__t${row.tone === "out" ? "" : ` orrery-log__t--${row.tone === "dim" ? "dim" : "err"}`}`}
      >
        {children}
        {row.folded > 0 && <span className={`orrery-log__fold ${textClass("caption")}`}>{foldLabel(row.folded)}</span>}
        {caret && <span className="orrery-log__caret" aria-hidden="true" />}
      </span>
    </>
  );
}

function Edge({
  before,
  loading,
  onLoadEarlier,
  cell,
}: {
  before: number | undefined;
  loading: boolean;
  onLoadEarlier?: (() => void) | undefined;
  cell: { role?: "gridcell" };
}): JSX.Element {
  if (before === undefined) {
    return (
      <>
        <span className="orrery-log__n" {...cell} />
        <Text style="caption" className="orrery-faint" {...cell}>
          Start of this step&rsquo;s output
        </Text>
      </>
    );
  }
  return (
    <>
      <span className="orrery-log__n" {...cell} />
      <span className="orrery-log__t--dim" {...cell}>
        <Text style="caption" className="orrery-faint">
          {`Earlier output is on disk, from event ${before}. `}
        </Text>
        {/* A bare button, not `.orrery-btn`: this sits inside a row bound to `row-log`, and a
            control with a control height in it would be a row that grew for its content. */}
        <button
          type="button"
          className={`orrery-bare ${textClass("caption")} orrery-step__more`}
          onClick={() => onLoadEarlier?.()}
          {...(loading || !onLoadEarlier ? { "aria-disabled": true } : {})}
        >
          {loading ? "Loading…" : "Load earlier output"}
        </button>
      </span>
    </>
  );
}

/** What the pane is called for a screen reader — the one place the wording is written. */
export function outputLabel(nodeId: string, attempt: number): string {
  return `Output of ${nodeId}, attempt ${attempt}`;
}

/** `status-stale`'s glyph: the system's mark for "nothing is happening here now". */
export const PAUSED_GLYPH = "◷";
