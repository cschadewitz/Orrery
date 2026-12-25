/**
 * Which tab the docked panel shows on Runs, and what the Messages tab is about (#377,
 * experimental flag `peer-collaboration`).
 *
 * Held above every surface for the reason the artifact address is (`artifacts/panel-context.tsx`):
 * the step strip's "Open messages" is in the Runs surface's subtree and the dock is the
 * chrome's, and opening messages has to put the run in the tab, pick the tab and open the
 * dock as one act.
 *
 * - `runId` is the run on screen. The Runs surface sets it while it has a run selected and
 *   clears it when it goes away, so the tab is offered only where there is a run to read.
 * - `root` is that run's workspace, once it is known: which paths in a message are inside it.
 * - `participantId` narrows the list to one agent's messages: what the step strip opens.
 * - `tab` is which half of the dock is in front. An artifact opened anywhere puts the
 *   artifact half back in front (`DockedPanel` does that), because the person just asked for it.
 */
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type JSX,
  type ReactNode,
} from "react";
import { useOptionalArtifactPanel } from "../artifacts/panel-context.js";

export type PeerPanelTab = "artifact" | "messages";

export interface PeerPanelController {
  runId: string | undefined;
  root: string | undefined;
  participantId: string | undefined;
  tab: PeerPanelTab;
  /** The run on screen, or `undefined` when no run is. Clears the participant filter on a change. */
  setRun: (runId: string | undefined, root?: string) => void;
  /** Put a tab in front without opening the dock. */
  show: (tab: PeerPanelTab) => void;
  /** Narrow the list to one participant, or `undefined` for every message in the run. */
  filter: (participantId: string | undefined) => void;
  /** Open the dock on the Messages tab of this run, narrowed to one participant if given. */
  openMessages: (target: { runId: string; participantId?: string }) => void;
}

const PeerContext = createContext<PeerPanelController | null>(null);

export interface PeerPanelProviderProps {
  children: ReactNode;
  /** Called when something asks for the messages: the chrome opens the docked panel. */
  onOpen?: () => void;
}

export function PeerPanelProvider({ children, onOpen }: PeerPanelProviderProps): JSX.Element {
  const [state, setState] = useState<{ runId?: string; root?: string; participantId?: string; tab: PeerPanelTab }>({
    tab: "artifact",
  });
  const open = useRef(onOpen);
  open.current = onOpen;

  /* An artifact opened anywhere is what the person asked to see now: the artifact half comes
     to the front. A change only, not the first render, so a dock that mounts on "Open
     messages" with an artifact already pinned stays on the messages it was opened for. */
  const artifact = useOptionalArtifactPanel()?.target;
  const shown = useRef(artifact);
  useEffect(() => {
    if (shown.current === artifact) return;
    shown.current = artifact;
    if (artifact !== undefined)
      setState((current) => (current.tab === "artifact" ? current : { ...current, tab: "artifact" }));
  }, [artifact]);

  const setRun = useCallback((runId: string | undefined, root?: string) => {
    setState((current) => {
      if (current.runId === runId && current.root === root) return current;
      const at = { ...(runId === undefined ? {} : { runId }), ...(root === undefined ? {} : { root }) };
      return current.runId === runId ? { ...current, ...at } : { tab: current.tab, ...at };
    });
  }, []);
  const show = useCallback((tab: PeerPanelTab) => {
    setState((current) => (current.tab === tab ? current : { ...current, tab }));
  }, []);
  const filter = useCallback((participantId: string | undefined) => {
    setState((current) => {
      const { participantId: _drop, ...rest } = current;
      return participantId === undefined ? rest : { ...rest, participantId };
    });
  }, []);
  const openMessages = useCallback((target: { runId: string; participantId?: string }) => {
    setState((current) => ({
      tab: "messages",
      runId: target.runId,
      ...(current.runId === target.runId && current.root !== undefined ? { root: current.root } : {}),
      ...(target.participantId === undefined ? {} : { participantId: target.participantId }),
    }));
    open.current?.();
  }, []);

  const value = useMemo<PeerPanelController>(
    () => ({
      runId: state.runId,
      root: state.root,
      participantId: state.participantId,
      tab: state.tab,
      setRun,
      show,
      filter,
      openMessages,
    }),
    [state, setRun, show, filter, openMessages],
  );
  return <PeerContext.Provider value={value}>{children}</PeerContext.Provider>;
}

/**
 * The controller if there is one. Optional throughout: the Messages tab is experimental, and a
 * tree with no provider (a primitive test, `#preview`) simply has no tab.
 */
export function useOptionalPeerPanel(): PeerPanelController | null {
  return useContext(PeerContext);
}
