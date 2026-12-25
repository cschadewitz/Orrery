/**
 * What the docked panel shows, and whether it is open: the chrome's one answer to both.
 *
 * Two things are held apart, because one lies over the other. `shows` is what stands in the dock:
 * what a surface or an artifact put there, or the coordinator (#1883). `file` is a file somebody
 * opened from its name (#2541): it covers what was there and gives it back when it is closed, and
 * a dock that was closed when the file was opened closes again with it.
 *
 * Closing the file, or hiding the dock with it, puts focus back where it was when the file was
 * opened. Anything else asked of the dock takes it from the file, and focus stays with the asker.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { onOpenFile, type OpenFileRequest } from "../files/open-file.js";
import { returnFocus, type FocusPoint } from "../ui/return-focus.js";

export type DockContent = "default" | "coordinator";

interface DockState {
  open: boolean;
  shows: DockContent;
  file?: OpenFileRequest;
  /** The dock was open when the file was, so there is something to go back to. */
  over: boolean;
}

export interface Dock extends DockState {
  /** Open the dock on `content`, in place of any file. */
  show: (content: DockContent) => void;
  /** `⌘\`. A file stays in a hidden dock, as everything else in it does. */
  toggle: () => void;
  closeFile: () => void;
}

export function useDock(): Dock {
  const [state, setState] = useState<DockState>({ open: false, shows: "default", over: false });
  const now = useRef(state);
  now.current = state;
  /* Given back after the commit: what had focus may be in the part of the dock the file covers. */
  const giveBack = useRef<FocusPoint>(undefined);
  useLayoutEffect(() => {
    const point = giveBack.current;
    giveBack.current = undefined;
    if (point !== undefined) returnFocus(point);
  });

  useEffect(
    () =>
      onOpenFile((request) => {
        setState((current) => {
          /* Asked for from inside the file's own panel, there is no newer place to go back to. */
          const inside = request.from.some((element) => element.dataset["filePanel"] !== undefined);
          const from = current.file !== undefined && inside ? current.file.from : request.from;
          return {
            ...current,
            open: true,
            file: { ...request, from },
            over: current.file === undefined ? current.open : current.over,
          };
        });
      }),
    [],
  );

  const show = useCallback((shows: DockContent) => setState({ open: true, shows, over: false }), []);
  const toggle = useCallback(() => {
    if (now.current.open) giveBack.current = now.current.file?.from;
    setState((current) => ({ ...current, open: !current.open }));
  }, []);
  const closeFile = useCallback(() => {
    giveBack.current = now.current.file?.from;
    setState(({ shows, over }) => ({ open: over, shows, over: false }));
  }, []);

  return useMemo(() => ({ ...state, show, toggle, closeFile }), [state, show, toggle, closeFile]);
}
