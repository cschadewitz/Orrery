/**
 * The coordinator in the command palette (#1883): open the panel, start a thread, and jump to one
 * of the focused daemon's threads. Every row is a canonical `orrery://coordinator/…` URL opened
 * through the route table, like every other palette row.
 *
 * Offered only while the focused daemon lists the coordinator's methods: it is incubating, and a
 * command that could only ever open the panel's "not available here" state would be noise in
 * every other person's palette. A link still opens that state, which says why.
 *
 * The thread list is read once and filtered locally; `coordinator.changed` and a move to another
 * daemon drop it, so the next query reads again. Nothing polls.
 */
import { useCallback, useEffect, useRef } from "react";
import { COORDINATOR_THREADS_LIST_METHOD, type CoordinatorThreadSummaryView } from "@orrery/protocol";
import { useConnection, useMethodPresent } from "../chrome/use-connection.js";
import { useKeyboard } from "../keyboard-context.js";
import { useNotifications } from "../notifications-context.js";
import { usePaletteSource } from "../palette/sources.js";
import { coordinatorUrl } from "../route-table.js";
import { coordinatorSupport, threadName } from "./coordinator-model.js";
import { THREADS_SHOWN } from "./use-coordinator.js";

export interface PaletteCoordinatorProps {
  onOpen: (url: string) => void;
  /** Open the panel on a new thread. */
  onNewThread: () => void;
}

export function PaletteCoordinator({ onOpen, onNewThread }: PaletteCoordinatorProps): null {
  const keyboard = useKeyboard();
  const stream = useNotifications();
  const connection = useConnection();
  const readable = useMethodPresent(COORDINATOR_THREADS_LIST_METHOD) && window.orrery.coordinator !== undefined;
  const canOpen = coordinatorSupport(connection.methods).open;
  const epoch = window.orrery.daemonConnection?.read().epoch ?? 0;
  const threads = useRef<{ epoch: number; list: Promise<readonly CoordinatorThreadSummaryView[]> } | undefined>(
    undefined,
  );

  useEffect(() => {
    if (!readable) return;
    const unregister = [
      keyboard.register({
        scope: "global",
        label: "Open the coordinator",
        detail: "Talk to the focused daemon's coordinator in the panel",
        section: "navigation",
        action: () => onOpen(coordinatorUrl()),
      }),
      ...(canOpen
        ? [
            keyboard.register({
              scope: "global",
              label: "New coordinator thread",
              detail: "Start a conversation with the focused daemon's coordinator",
              action: onNewThread,
            }),
          ]
        : []),
    ];
    return () => unregister.forEach((off) => off());
  }, [keyboard, readable, canOpen, onOpen, onNewThread]);

  useEffect(
    () =>
      stream.on("coordinator.changed", () => {
        threads.current = undefined;
      }),
    [stream],
  );

  usePaletteSource(
    "coordinator-threads",
    "navigation",
    useCallback(
      async (query: string) => {
        const bridge = window.orrery.coordinator;
        if (!readable || bridge === undefined) return [];
        // One daemon's threads are never offered under another's: the cache is the epoch's.
        if (threads.current?.epoch !== epoch)
          threads.current = {
            epoch,
            list: bridge.list({ limit: THREADS_SHOWN }).then((answer) => (answer.ok ? answer.result.threads : [])),
          };
        const listed = await threads.current.list;
        const needle = query.trim().toLowerCase();
        return listed
          .filter((thread) => needle === "" || `${threadName(thread)} ${thread.id}`.toLowerCase().includes(needle))
          .map((thread) => ({
            id: `coordinator:${thread.id}`,
            label: threadName(thread),
            detailId: thread.id,
            run: () => onOpen(coordinatorUrl(thread.id)),
          }));
      },
      [readable, epoch, onOpen],
    ),
  );

  return null;
}
