/**
 * The moves one note has made (#1407), for the note on screen.
 *
 * `memory.history` is read when a note is opened and again whenever the notes are (`readOfNotes`), so the
 * history follows a change made here or anywhere else. It is bound to the daemon and grant the
 * surface is drawn for, like the notes (`use-memory.ts`): asked for under that scope, shown only
 * for the scope and the note it was read for, and hidden in the same render when either moves.
 * A read that never reached the daemon leaves what is on screen, if it is of this note, and says it is
 * from an earlier read. Anything the daemon refused takes it away: the note may be forgotten, or no
 * longer this caller's to see.
 */
import { useEffect, useState } from "react";
import type { MemoryHistoryResult } from "@orrery/protocol";
import { readConnectionScope } from "../chrome/use-connection-scope.js";
import { readOn } from "../views/use-views.js";

export type NoteHistory =
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; moves: MemoryHistoryResult["moves"]; earlier: number; asOf: string; missed?: string };

/** What the main process says when a call got no answer, as opposed to a refusal. */
const NO_ANSWER = "AGENT_TRANSPORT";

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
          const { moves, earlier, asOf } = result.result;
          return { key, history: { phase: "ready", moves, earlier, asOf } };
        }
        const { code, message } = result.error;
        if (code === NO_ANSWER && before?.key === key && before.history.phase === "ready")
          return { key, history: { ...before.history, missed: message } };
        return { key, history: { phase: "error", message } };
      });
    });
    return () => {
      live = false;
    };
  }, [id, scope, key, readOfNotes, wanted]);
  return held?.key === key ? held.history : LOADING;
}
