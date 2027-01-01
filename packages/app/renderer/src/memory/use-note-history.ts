/**
 * The moves one note has made (#1407), for the note on screen.
 *
 * `memory.history` is read when a note is opened and again whenever the notes are (`readOfNotes`), so the
 * history follows a change made here or anywhere else. It is bound to the daemon and grant the
 * surface is drawn for, like the notes (`use-memory.ts`): asked for under that scope, shown only
 * for the scope and the note it was read for, and hidden in the same render when either moves.
 * A read that fails leaves what is on screen, if it is of this note, rather than take it away.
 */
import { useEffect, useState } from "react";
import type { MemoryHistoryResult } from "@orrery/protocol";
import { readConnectionScope } from "../chrome/use-connection-scope.js";
import { readOn } from "../views/use-views.js";

export type NoteHistory =
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; moves: MemoryHistoryResult["moves"]; earlier: number };

const LOADING: NoteHistory = { phase: "loading" };

/**
 * `readOfNotes` is what the last read of the notes gave: a new one asks again. `wanted` is false while
 * the daemon does not list the read, or is not answering: nothing is asked.
 */
export function useNoteHistory(id: string, scope: string, readOfNotes: unknown, wanted: boolean): NoteHistory {
  const [held, setHeld] = useState<{ key: string; history: NoteHistory } | undefined>(undefined);
  const key = `${scope}#${id}`;
  useEffect(() => {
    const bridge = window.orrery.memory;
    if (!wanted || !bridge) return;
    let live = true;
    void bridge.history({ id, expected: scope }).then((answer) => {
      if (!live || readConnectionScope() !== scope) return;
      const result = readOn(answer, scope);
      setHeld((before) => {
        if (result.ok) {
          const { moves, earlier } = result.result;
          return { key, history: { phase: "ready", moves, earlier } };
        }
        if (before?.key === key && before.history.phase === "ready") return before;
        return { key, history: { phase: "error", message: result.error.message } };
      });
    });
    return () => {
      live = false;
    };
  }, [id, scope, key, readOfNotes, wanted]);
  return held?.key === key ? held.history : LOADING;
}
