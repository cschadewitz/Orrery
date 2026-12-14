/**
 * `Note` — prose an agent wrote, in a view.
 *
 * Everything else in a view is Orrery's data; a note is somebody's words about it. So it is
 * drawn to be told apart at a glance and to be mistaken for nothing else: sans (rule 8),
 * quiet, under a fixed lead-in that names whose words they are ("Note from the coordinator"),
 * and never in a status tone, accent or danger. A note cannot look like a state, a control or
 * a warning, because there is no prop that would make it one.
 *
 * `text` is a string and is rendered as a text node: no markup, no link, nothing in it is
 * made clickable. A URL in a note is characters. Line breaks in the string are kept.
 *
 * The lead-in is this component's sentence, not the caller's: the caller names the author
 * and cannot change the words around the name.
 */
import type { JSX } from "react";
import { textClass } from "./text.js";

export interface NoteProps {
  /** The prose, verbatim. Rendered as text and never as markup. */
  text: string;
  /** Whose words: "the coordinator". Follows "Note from". */
  author: string;
  className?: string;
}

export function Note({ text, author, className }: NoteProps): JSX.Element {
  return (
    <div className={["orrery-note", className].filter(Boolean).join(" ")} role="note">
      <span className={`orrery-note__by ${textClass("caption")}`}>{`Note from ${author}`}</span>
      <p className={`orrery-note__text ${textClass("label")}`}>{text}</p>
    </div>
  );
}
