/**
 * A text file as it is written (#2541): one text node, never read as HTML or Markdown, with the
 * line numbers beside it as another. So a long file is two nodes, not one for each line.
 *
 * `line` is where somebody pointed: that line is marked and brought into view once, and the
 * region's name says it. A line the file does not have, or that is past the part that was read, is
 * said in words, with the file shown from its start.
 */
import { useEffect, useMemo, useRef, type CSSProperties, type JSX } from "react";
import { Text, counted, textClass } from "../ui/index.js";

export interface FileTextProps {
  name: string;
  text: string;
  /** There is more of the file than `text`. */
  cut: boolean;
  line?: number | undefined;
  /** Another one asks for `line` again: the same line opened twice is shown twice. */
  asked?: number | undefined;
}

export function FileText({ name, text, cut, line, asked }: FileTextProps): JSX.Element {
  const lines = useMemo(() => countLines(text), [text]);
  const numbers = useMemo(() => Array.from({ length: lines }, (_, at) => at + 1).join("\n"), [lines]);
  const mark = useRef<HTMLDivElement>(null);
  const shown = line !== undefined && line >= 1 && line <= lines ? line : undefined;

  // In braces: a scroll answers with a promise, and what an effect returns is called when it ends.
  useEffect(() => {
    void mark.current?.scrollIntoView?.({ block: "center" });
  }, [shown, asked]);

  const says =
    line !== undefined && shown === undefined
      ? cut
        ? `Line ${line} is past the part of this file that is shown.`
        : `There is no line ${line}. This file has ${counted(lines, "line")}.`
      : undefined;
  return (
    <>
      {(says !== undefined || cut) && (
        <Text style="caption" as="p" className="orrery-filetext__says">
          {[says, cut ? "Only the beginning is shown. Save the file to read all of it." : undefined]
            .filter((part) => part !== undefined)
            .join(" ")}
        </Text>
      )}
      <div
        className={`orrery-filetext ${textClass("mono-log")}`}
        role="group"
        aria-label={shown === undefined ? `Text of ${name}` : `Text of ${name}, line ${shown}`}
        // Scrolled with the arrow keys.
        tabIndex={0}
      >
        <pre className="orrery-filetext__numbers" aria-hidden="true">
          {numbers}
        </pre>
        <div className="orrery-filetext__body">
          {shown !== undefined && (
            <div
              ref={mark}
              className="orrery-filetext__mark"
              style={{ "--at-line": shown } as CSSProperties}
              aria-hidden="true"
            />
          )}
          <pre className="orrery-filetext__text">{text}</pre>
        </div>
      </div>
    </>
  );
}

/** As an editor counts: a newline at the very end closes the last line and starts none. */
function countLines(text: string): number {
  let count = 1;
  for (let at = text.indexOf("\n"); at !== -1; at = text.indexOf("\n", at + 1)) count += 1;
  return text.endsWith("\n") ? count - 1 : count;
}
