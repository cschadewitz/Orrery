/**
 * What a person asked to be done with one file (#2542), and what came of it: the state half of
 * `FileActionRow`. The main process does all of it (`src/main/files/file-actions.ts`); this names
 * the file and the action, and turns the answer into one sentence.
 *
 * - **The version on screen is the one acted on.** With an address, that is what is named.
 * - **An answer belongs to the file it was asked for.** The panel may show another one by then, or
 *   be gone. A failure is then told in the status bar (`late-failures.ts`), and only then.
 * - **Dragging needs a file that is here already**, because the system's drag starts at once. So it
 *   is fetched when the pointer comes over the handle, if it is not large, and otherwise when it
 *   is pressed; until it is here nothing can be dragged, and a person who tried is told.
 */
import { useCallback, useEffect, useRef, useState, type DragEvent } from "react";
import type { FileRef } from "@orrery/protocol";
import type { FileAction, FileActionResult } from "../../../src/files-bridge.js";
import { copiesAsImage, openedExtension } from "../../../src/file-types.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { useAuthority } from "../chrome/use-connection.js";
import { lateFailures } from "./late-failures.js";

/** Over this, only a press fetches a file to drag: a pointer that passes by asked for nothing. */
export const HOVER_FETCH_MAX_BYTES = 25 * 1024 * 1024;

export interface ActedFile {
  file: FileRef;
  /** The address it is shown from, while there is one. */
  url?: string | undefined;
  /** The hash of the version shown, when it is known. */
  version?: string | undefined;
  /** That of the one it began with, when newer ones took its place since (#2545): what was said stays. */
  first?: string | undefined;
  name: string;
  mediaType: string;
  size?: number | undefined;
}

export interface FileNote {
  text: string;
  /** A saved file, for "Show in folder". */
  saved?: string;
}

/** For the drag handle, and for a picture, which is one too. */
export interface DragHandlers {
  draggable: boolean;
  onPointerEnter: () => void;
  /** Also what a key press on the handle does: a person who cannot drag is told what it is for. */
  onPointerDown: () => void;
  onDragStart: (event: DragEvent) => void;
}

export interface FileActionsState {
  act: (action: Exclude<FileAction, "prepareDrag">) => void;
  show: (saved: string) => void;
  busy: ReadonlySet<FileAction>;
  note: FileNote | undefined;
  opens: boolean;
  copies: boolean;
  drag: DragHandlers;
}

interface Held {
  key: string;
  busy: ReadonlySet<FileAction>;
  note?: FileNote | undefined;
  /** What the main process laid ready, and which version it is. */
  drag?: { id: string; version: string | undefined } | undefined;
}

const NOTHING_BUSY: ReadonlySet<FileAction> = new Set();
const NOT_STARTED: FileActionResult = { state: "failed", detail: "Orrery could not start that. Try again." };

function noteFor(result: FileActionResult): FileNote | undefined {
  switch (result.state) {
    case "opened":
      return { text: "Opened a read-only copy. Changes to it do not go back to the run." };
    case "saved": {
      const where = result.place === "downloads" ? `Saved to Downloads as ${result.name}.` : `Saved as ${result.name}.`;
      const taken = " Another file has the name you chose, and Orrery replaces none.";
      const unmarked = " The system's mark for files from the internet could not be set.";
      return {
        text: `${where}${result.taken && result.place === "chosen" ? taken : ""}${result.unmarked ? unmarked : ""}`,
        saved: result.saved,
      };
    }
    case "copied":
      return { text: "Copied the picture." };
    case "ready":
      return { text: "Ready. Drag it to a folder or another app." };
    case "failed":
      return { text: result.detail };
    case "cancelled":
      return undefined;
  }
}

/** `undefined`: this app has none of it, and nothing is drawn. */
export function useFileActions({
  file,
  url,
  version,
  first = version,
  name,
  mediaType,
  size,
}: ActedFile): FileActionsState | undefined {
  const bridge = window.orrery.files?.actions;
  const announce = useAnnounce();
  const grant = useAuthority();
  const key = JSON.stringify([file, first, grant]);
  const [held, setHeld] = useState<Held>({ key, busy: NOTHING_BUSY });
  const { busy, note, drag: laid }: Omit<Held, "key"> = held.key === key ? held : { busy: NOTHING_BUSY };
  /* Never an earlier version than the one on screen. */
  const drag = laid?.version === version ? laid?.id : undefined;

  /** The file shown now. An answer about another one changes nothing here. */
  const shown = useRef<string>(undefined);
  useEffect(() => {
    shown.current = key;
    return () => void (shown.current = undefined);
  }, [key]);
  const change = useCallback(
    (to: (now: Held) => Partial<Held>) =>
      setHeld((last) => {
        const now = last.key === key ? last : { key, busy: NOTHING_BUSY };
        return { ...now, ...to(now) };
      }),
    [key],
  );

  /** The file somebody pressed to drag. A pointer that only passed by is told nothing. */
  const pressed = useRef<string>(undefined);
  const run = (action: FileAction): void => {
    if (bridge === undefined || busy.has(action)) return;
    const quiet = (): boolean => action === "prepareDrag" && pressed.current !== key;
    change((now) => ({ busy: new Set([...now.busy, action]), ...(quiet() ? {} : { note: undefined }) }));
    void bridge
      .run({ action, file: url === undefined ? { ref: file } : { url } })
      .then((answer) => (answer.ok ? answer.result : NOT_STARTED))
      .then((result) => {
        const said = noteFor(result);
        if (shown.current !== key) {
          if (result.state === "failed" && !quiet()) lateFailures.add(`${name}: ${result.detail}`);
          return;
        }
        change((now) => ({
          busy: new Set([...now.busy].filter((other) => other !== action)),
          ...(result.state === "ready" ? { drag: { id: result.drag, version } } : {}),
          ...(quiet() ? {} : { note: said }),
        }));
        if (said && !quiet()) announce(said.text);
      });
  };

  if (bridge === undefined) return undefined;
  return {
    act: (action) => run(action),
    show: (saved) =>
      void bridge.show({ saved }).then((answer) => {
        if (!answer.ok || !answer.result) change(() => ({ note: { text: "The saved file is not there any more." } }));
      }),
    busy,
    note,
    opens: openedExtension(mediaType, name) !== undefined,
    copies: copiesAsImage(mediaType),
    drag: {
      draggable: drag !== undefined,
      onPointerEnter: () => {
        // Only for a file that is shown by its address: the copy then goes when that does.
        if (drag === undefined && url !== undefined && size !== undefined && size <= HOVER_FETCH_MAX_BYTES)
          run("prepareDrag");
      },
      onPointerDown: () => {
        if (drag !== undefined) return;
        pressed.current = key;
        run("prepareDrag");
        change(() => ({ note: { text: "Getting the file. It can be dragged once it is here." } }));
      },
      onDragStart: (event) => {
        // The system's own drag, of the file: never the browser's, of an address nobody else can open.
        event.preventDefault();
        if (drag !== undefined) bridge.drag({ drag });
      },
    },
  };
}
