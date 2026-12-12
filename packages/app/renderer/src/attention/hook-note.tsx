/**
 * The hook note on a permission ask (#1946; protocol 2.131 `context.hook`, incubating flag
 * `hooks`): the hooks whose `tool.pre` answer turned a call Orrery would have allowed into this
 * ask. By reference and id only: a reason or note a hook wrote is never carried, and a note this
 * build cannot read is not shown rather than guessed at. With the flag off no ask carries one.
 */
import type { JSX } from "react";
import { HookAskNoteSchema, type HookAskNote } from "@orrery/protocol";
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
