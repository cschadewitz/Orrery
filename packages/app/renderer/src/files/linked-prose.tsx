/**
 * Something an agent wrote to a person or to another agent, with the paths in it as links (#2541):
 * a coordinator's answer, a peer message. Text nodes and buttons, never markup.
 *
 * `place` is whose files the paths are. Without it, or where the credential may not read a
 * workspace, the text is only text.
 */
import { useMemo, type JSX } from "react";
import { LinkedText } from "./path-link.js";
import { pathsIn, type RunPlace } from "./path-tokens.js";
import { useWorkspaceAccess } from "./workspace-access.js";

export function LinkedProse({
  text,
  place,
  hint,
}: {
  text: string;
  place: RunPlace | undefined;
  hint?: string;
}): JSX.Element {
  return place === undefined ? <>{text}</> : <Linked text={text} place={place} {...(hint ? { hint } : {})} />;
}

function Linked({ text, place, hint }: { text: string; place: RunPlace; hint?: string }): JSX.Element {
  const allowed = useWorkspaceAccess();
  const paths = useMemo(() => (allowed ? pathsIn(text, place) : []), [allowed, text, place]);
  return <LinkedText text={text} paths={paths} {...(hint ? { hint } : {})} />;
}
