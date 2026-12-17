/**
 * The hook note on a permission ask (#1946; protocol 2.131 `context.hook`, experimental flag
 * `hooks`): the hooks whose `tool.pre` answer turned a call Orrery would have allowed into this
 * ask. By reference and id only: a reason or note a hook wrote is never carried, and a note this
 * build cannot read is not shown rather than guessed at. With the flag off no ask carries one.
 *
 * And the notes `permission.request` hooks answered the ask with (#2251, protocol 2.163
 * `context.hookNotes`): the hook's own words, shown as plain text and labelled as the hook's, never
 * as Orrery's. They inform the person; nothing in them answers the ask.
 */
import type { JSX } from "react";
import { HookAskNoteSchema, HookAskNotesSchema, type HookAskNote, type HookAskNotes } from "@orrery/protocol";
import { textClass } from "../ui/index.js";

/** The hook note on an ask's context, when it carries one this build can read. */
export function hookAskNote(context: Record<string, unknown>): HookAskNote | undefined {
  const parsed = HookAskNoteSchema.safeParse(context["hook"]);
  return parsed.success ? parsed.data : undefined;
}

export function HookNote({ note }: { note: HookAskNote }): JSX.Element {
  const many = note.hooks.length > 1;
  return (
    <div className="orrery-attn__judge" role="note" aria-label="Hooks">
      <span className={textClass("caption")}>
        {many
          ? "Orrery would have allowed this, but hooks asked for a person to decide:"
          : "Orrery would have allowed this, but a hook asked for a person to decide:"}
      </span>
      <ul className="orrery-attn__hooks">
        {note.hooks.map((hook) => (
          <li key={hook.hookRef} className={`orrery-attn__judge-reason ${textClass("caption")}`}>
            {hook.hookId}{" "}
            <span className={`orrery-id ${textClass("mono-id")}`} title={hook.hookRef}>
              {hook.hookRef}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** The `permission.request` hooks' notes on an ask's context, when it carries ones this build can read. */
export function hookAskNotes(context: Record<string, unknown>): HookAskNotes | undefined {
  const parsed = HookAskNotesSchema.safeParse(context["hookNotes"]);
  return parsed.success ? parsed.data : undefined;
}

export function HookNotes({ notes }: { notes: HookAskNotes }): JSX.Element {
  return (
    <div className="orrery-attn__judge" role="note" aria-label="Notes from hooks">
      <span className={textClass("caption")}>
        {notes.notes.length > 1 ? "Notes from hooks (their own words):" : "A note from a hook (its own words):"}
      </span>
      <ul className="orrery-attn__hooks">
        {notes.notes.map((entry) => (
          <li key={entry.hookRef} className={`orrery-attn__judge-reason ${textClass("caption")}`}>
            {entry.hookId}{" "}
            <span className={`orrery-id ${textClass("mono-id")}`} title={entry.hookRef}>
              {entry.hookRef}
            </span>
            : <q className="orrery-attn__hook-note">{entry.note}</q>
          </li>
        ))}
      </ul>
    </div>
  );
}
