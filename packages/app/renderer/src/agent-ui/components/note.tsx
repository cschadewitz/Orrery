/**
 * `note`: short prose the view's author wrote. Plain text under a fixed lead-in naming the
 * author, who is the revision's recorded author and not anything the spec says. Never
 * markup, and a URL in it is characters.
 */
import type { JSX } from "react";
import type { UiNoteNode } from "@orrery/protocol";
import { Note } from "../../ui/index.js";
import type { KindProps } from "../kind.js";

export function NoteKind({ node, view }: KindProps<UiNoteNode>): JSX.Element {
  return <Note text={node.text} author={view.author} />;
}
