/**
 * The files of a run or of one step (#2544, behind the incubating flag `remote-files`): pictures as
 * tiles, and under them, in the same scroller, every other file as a row. Opening one shows it in the
 * docked panel (`open-file.ts`).
 *
 * - **It reads while it is looked at.** Nothing is listed while the section is closed or not on
 *   screen, while the window is not shown, or while the daemon cannot be asked. Then it follows
 *   the run, and reads on as the end of the list comes near (`file-lister.ts`).
 * - **It says what it does not have.** The daemon's sentence for why files may be missing, and that
 *   some are withheld, are over the list and in the empty state. A filter is over the files read so
 *   far, and the count says so.
 * - With a daemon or an app that lists no files there is no section.
 */
import { useCallback, useEffect, useMemo, useRef, useState, type JSX } from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import type { FileSource } from "@orrery/protocol";
import type { FilesBridge } from "../../../../src/files-bridge.js";
import { useConnection } from "../../chrome/use-connection.js";
import { useKeyboard } from "../../keyboard-context.js";
import { VirtualList } from "../../list/index.js";
import {
  Button,
  Menu,
  StateView,
  Text,
  bytesInWords,
  counted,
  countedOf,
  textClass,
  unit,
  useKeepFocus,
} from "../../ui/index.js";
import { filesListed } from "../files-served.js";
import { openFile } from "../open-file.js";
import type { ListedFile } from "./file-lister.js";
import { narrowed, NO_FILTER, SHOWN_KINDS, whereItIs, type FileFilter } from "./filter.js";
import { useOnScreen, useWindowShown } from "./on-screen.js";
import { PictureGrid } from "./picture-grid.js";
import { SaveAllButton, SaveAllNote, useSaveAll, WITHHELD } from "./save-all.js";
import { useFileList, type FileList } from "./use-file-list.js";
import "./files.css";

export interface FilesSectionProps {
  runId: string;
  /** Only the files of this step. */
  stepRunId?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

export function FilesSection(props: FilesSectionProps): JSX.Element | null {
  const { methods, state } = useConnection();
  const files = window.orrery.files;
  if (files === undefined || !filesListed(methods, files)) return null;
  // Another run or step is another list, with nothing of the last one's.
  return (
    <Section key={`${props.runId}/${props.stepRunId ?? ""}`} {...props} files={files} connected={state === "live"} />
  );
}

function Section({
  runId,
  stepRunId,
  open,
  onOpenChange,
  files,
  connected,
}: FilesSectionProps & { files: FilesBridge; connected: boolean }): JSX.Element {
  const [ref, onScreen] = useOnScreen<HTMLElement>();
  const windowShown = useWindowShown();
  const active = open && onScreen && windowShown && connected;
  const of = { runId, ...(stepRunId === undefined ? {} : { stepRunId }) };
  const list = useFileList(files, of, active);
  const saveAll = useSaveAll(files.actions, of);
  const [filter, setFilter] = useState(NO_FILTER);
  const held = list.files;
  const shown = useMemo(() => narrowed(held ?? [], filter), [held, filter]);
  const count = shown.pictures.length + shown.others.length;
  const isEmpty = held?.length === 0 && !list.more;

  return (
    <section ref={ref} className="orrery-files" aria-label="Files" data-of={stepRunId === undefined ? "run" : "step"}>
      <div className="orrery-files__bar">
        <button
          type="button"
          className={`orrery-bare orrery-files__toggle ${textClass("eyebrow")}`}
          aria-expanded={open}
          onClick={() => onOpenChange(!open)}
        >
          <span className="orrery-files__twisty" aria-hidden="true">
            {CHROME_GLYPHS.crumbSeparator}
          </span>
          Files
        </button>
        {open && held !== undefined && !isEmpty && (
          <Text style="caption" className="orrery-files__count orrery-truncate">
            {countOf(count, held.length, list.more)}
          </Text>
        )}
        <span className="orrery-spacer" />
        {open && saveAll !== undefined && !isEmpty && (
          <SaveAllButton {...saveAll} of={stepRunId === undefined ? "run" : "step"} />
        )}
      </div>
      {open && (
        <>
          {saveAll !== undefined && <SaveAllNote {...saveAll} />}
          {held !== undefined && !isEmpty && <FilterBar filter={filter} onChange={setFilter} />}
          <Files
            list={list}
            shown={shown}
            active={active}
            connected={connected}
            isEmpty={isEmpty}
            onClear={() => setFilter(NO_FILTER)}
          />
        </>
      )}
    </section>
  );
}

/** "12 files", "3 of 12 files", and while there are more to read "First 200 files". */
function countOf(shown: number, held: number, more: boolean): string {
  if (!more) return countedOf(shown, held, "file");
  const first = counted(held, "file");
  return shown === held ? `First ${first}` : unit(shown, `of the first ${first}`);
}

function FilterBar({ filter, onChange }: { filter: FileFilter; onChange: (filter: FileFilter) => void }): JSX.Element {
  const kind = SHOWN_KINDS.find(({ id }) => id === filter.kind)!.label;
  return (
    <div className="orrery-files__bar">
      <input
        type="search"
        className={`orrery-input orrery-files__find ${textClass("mono-id")}`}
        aria-label="Filter the files by name"
        placeholder="Name or folder"
        value={filter.name}
        onChange={(event) => onChange({ ...filter, name: event.target.value })}
      />
      <Menu
        label={`Filter by kind, currently ${kind.toLowerCase()}`}
        items={SHOWN_KINDS.map(({ id, label }) => ({ id, label }))}
        onChoose={({ id }) => onChange({ ...filter, kind: SHOWN_KINDS.find((kind) => kind.id === id)!.id })}
        triggerClassName={`orrery-btn ${textClass("caption")} orrery-btn--ghost orrery-btn--sm`}
      >
        {kind}
        <span className="orrery-files__caret" aria-hidden="true">
          {CHROME_GLYPHS.crumbSeparator}
        </span>
      </Menu>
    </div>
  );
}

function Files({
  list,
  shown: { pictures, others },
  active,
  connected,
  isEmpty,
  onClear,
}: {
  list: FileList;
  shown: ReturnType<typeof narrowed>;
  active: boolean;
  connected: boolean;
  isEmpty: boolean;
  onClear: () => void;
}): JSX.Element {
  const { files, more, reading, failed, incomplete, withheld, readMore, retry } = list;
  const keep = useKeepFocus<HTMLDivElement>();
  const [selected, setSelected] = useState<string>();
  const nothing = pictures.length + others.length === 0;

  const [nearEnd, setNearEnd] = useState(false);
  useEffect(() => {
    if (active && more && (nearEnd || nothing) && !reading && !failed) readMore();
  }, [active, more, nearEnd, nothing, reading, failed, readMore]);

  const missing = [...(withheld ? [WITHHELD] : []), ...(incomplete === undefined ? [] : [incomplete])];
  const again = { label: "Try again", onClick: retry };
  let content: JSX.Element;
  if (failed && nothing && (files === undefined || more))
    content = (
      <StateView
        kind="error"
        title="The files could not be listed"
        body="The daemon did not answer as expected."
        action={again}
      />
    );
  else if (files === undefined && !connected)
    content = (
      <StateView
        kind="disconnected"
        title="Not connected"
        body="The files are listed once Orrery is connected again."
      />
    );
  else if (files === undefined || (nothing && more))
    content = <StateView kind="loading" title={files === undefined ? "Listing the files" : "Looking further"} />;
  else if (isEmpty)
    content = (
      <StateView
        kind="empty"
        title={missing.length > 0 ? "No files listed" : "No files"}
        body={
          missing.length > 0
            ? missing.join(" ")
            : "A file is here once a step delivers one, an agent returns one or a tool writes one."
        }
      />
    );
  else if (nothing)
    content = (
      <StateView
        kind="no-results"
        title="No file matches"
        body={`${counted(files.length, "file")} ${files.length === 1 ? "is" : "are"} listed without the filter.`}
        action={{ label: "Clear the filter", onClick: onClear }}
      />
    );
  else
    content = (
      <Rows pictures={pictures} others={others} selected={selected} onSelect={setSelected} onNearEnd={setNearEnd} />
    );

  return (
    <div {...keep} className="orrery-files__body">
      {missing.length > 0 && files !== undefined && !isEmpty && (
        <Text style="caption" as="p" className="orrery-files__missing">
          {missing.join(" ")}
        </Text>
      )}
      {content}
      {files !== undefined && failed && !nothing && (
        <div className="orrery-files__bar" role="status">
          <Text style="caption" className="orrery-truncate" title={UNFINISHED}>
            {UNFINISHED}
          </Text>
          <span className="orrery-spacer" />
          <Button size="sm" onClick={retry}>
            Try again
          </Button>
        </div>
      )}
    </div>
  );
}

const UNFINISHED = "The daemon did not answer, so the list may not be up to date.";

/** How a file came to be on the list, in a word and in a sentence. */
const SOURCES: Readonly<Record<FileSource, { word: string; title: string }>> = {
  artifact: { word: "delivered", title: "A step delivered it" },
  media: { word: "returned", title: "An agent returned it" },
  written: { word: "written", title: "A file tool of the run wrote it" },
  changed: { word: "changed", title: "Git says it is new or changed since the run began, but not which step did it" },
};

function Rows({
  pictures,
  others,
  selected,
  onSelect,
  onNearEnd,
}: {
  pictures: readonly ListedFile[];
  others: readonly ListedFile[];
  selected: string | undefined;
  onSelect: (id: string) => void;
  onNearEnd: (near: boolean) => void;
}): JSX.Element {
  const keyboard = useKeyboard();
  const index = others.findIndex(({ id }) => id === selected);
  const show = ({ entry }: ListedFile): void => openFile({ ref: entry.ref, name: entry.name });

  const openSelected = useRef<() => void>(() => {});
  openSelected.current = () => {
    const file = others[index];
    if (file) show(file);
  };
  useEffect(
    () =>
      keyboard.register({
        scope: "run-files",
        key: "Enter",
        label: "Open the selected file",
        action: () => openSelected.current(),
      }),
    [keyboard],
  );
  const select = useCallback(
    (at: number) => {
      const file = others[at];
      if (file) onSelect(file.id);
    },
    [others, onSelect],
  );

  return (
    <VirtualList
      className="orrery-files__list"
      label="Files"
      noun="file"
      scope="run-files"
      items={others}
      rowId={({ id }) => id}
      rowClassName={(_file, _index, isSelected) =>
        isSelected ? "orrery-files__row orrery-files__row--selected" : "orrery-files__row"
      }
      rowProps={({ entry }) => ({ title: whereItIs(entry) })}
      renderRow={({ entry }) => <Row entry={entry} />}
      selectedIndex={index < 0 ? undefined : index}
      onSelect={select}
      onActivate={(at) => show(others[at]!)}
      onNearEnd={onNearEnd}
      {...(pictures.length === 0
        ? {}
        : { lead: <PictureGrid pictures={pictures} selected={selected} onSelect={onSelect} onOpen={show} /> })}
    />
  );
}

function Row({ entry: { name, dir, size, source } }: { entry: ListedFile["entry"] }): JSX.Element {
  const { word, title } = SOURCES[source];
  return (
    <>
      <span className={`orrery-files__name orrery-truncate ${textClass("mono-id")}`}>{name}</span>
      <span className={`orrery-files__dir orrery-truncate ${textClass("mono-id")}`}>{dir}</span>
      <Text style="caption" className="orrery-files__fact" title={title}>
        {word}
      </Text>
      {size !== undefined && (
        <Text style="caption" className="orrery-files__fact">
          {bytesInWords(size)}
        </Text>
      )}
    </>
  );
}
