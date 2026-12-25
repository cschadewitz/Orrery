/**
 * A path in somebody else's words, as a link to the file (#2541), and text with such links in it.
 *
 * The text of a link is the path that is opened: it is a text node, drawn left to right whatever
 * is in it, and there is no other target behind it. Which parts of a text are paths is
 * `path-tokens.ts`'s to say. Nothing is asked about one until a person points at it.
 */
import { type JSX, type ReactNode } from "react";
import type { FileRef } from "@orrery/protocol";
import { openFile } from "./open-file.js";
import type { PathToken } from "./path-tokens.js";
import { usePointedFile } from "./use-pointed-file.js";

export interface PathLinkProps {
  /** The path as it is written, its line included. */
  text: string;
  token: { ref: FileRef; line?: number | undefined };
  /** Reached with Tab. A list row's links are, only while the row is the selected one. */
  tabStop?: boolean;
  /** What pressing it does, for a text that is not plainly of one run. */
  hint?: string;
}

export function PathLink({ text, token, tabStop = true, hint = "Open this file" }: PathLinkProps): JSX.Element {
  const { says, missing, point, leave } = usePointedFile(token.ref);
  return (
    <button
      type="button"
      className="orrery-bare orrery-path"
      tabIndex={tabStop ? 0 : -1}
      title={says ?? hint}
      {...(missing ? { "data-missing": "" } : {})}
      onClick={() => {
        leave();
        openFile(token.line === undefined ? { ref: token.ref } : { ref: token.ref, line: token.line });
      }}
      onPointerEnter={point}
      onPointerLeave={leave}
      onFocus={point}
      onBlur={leave}
    >
      {text}
    </button>
  );
}

/** `text`, with its `paths` as links. */
export function LinkedText({
  text,
  paths,
  tabStop = true,
  hint,
}: {
  text: string;
  /** In order, and apart from each other. */
  paths: readonly PathToken[];
  tabStop?: boolean;
  hint?: string;
}): JSX.Element {
  const parts: ReactNode[] = [];
  let at = 0;
  for (const token of paths) {
    if (token.start > at) parts.push(text.slice(at, token.start));
    parts.push(
      <PathLink
        key={token.start}
        text={text.slice(token.start, token.end)}
        token={token}
        tabStop={tabStop}
        {...(hint === undefined ? {} : { hint })}
      />,
    );
    at = token.end;
  }
  parts.push(text.slice(at));
  return <>{parts}</>;
}
