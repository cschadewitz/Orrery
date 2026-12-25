/**
 * The end of a text file, as it is (#2545). While its run works it is followed to its end, as a step's
 * output is, until the person scrolls away: from then on the text stays exactly as it is, and the button
 * says how much was added since. Back at the end, by the button or by scrolling, it is followed again.
 *
 * It is not a live region: a log that grows would talk all the time (docs/design/RULES.md rule 11).
 */
import { useEffect, useLayoutEffect, useRef, useState, type JSX } from "react";
import { counted, textClass } from "../ui/index.js";
import type { ShownText } from "./use-current-file.js";

export function FileTextView({
  name,
  end,
  live,
  waiting,
  onFollow,
}: { name: string; end: NonNullable<ShownText["end"]> } & Omit<ShownText, "end" | "failed">): JSX.Element {
  const body = useRef<HTMLPreElement>(null);
  /** Unset until the person has scrolled, or the run is known to work. A file nobody writes opens at its start. */
  const [following, setFollowing] = useState<boolean>();
  if (live && following === undefined) setFollowing(true);

  const follow = useRef(onFollow);
  useEffect(() => {
    follow.current = onFollow;
  });
  useEffect(() => {
    if (following !== undefined) follow.current(following);
  }, [following]);
  useLayoutEffect(() => {
    if (following && body.current) body.current.scrollTop = body.current.scrollHeight;
  }, [following, end.text]);

  const lines = waiting?.lines;
  return (
    <>
      <pre
        ref={body}
        className={`orrery-file__text ${textClass("mono-body")}`}
        // Its keys scroll it, so it has to be reachable by one.
        tabIndex={0}
        role="group"
        aria-label={`${name}, text`}
        onScroll={({ currentTarget: at }) => {
          // Within a line of the end is at the end: a fraction of a pixel is always left over.
          const line = parseFloat(getComputedStyle(at).lineHeight) || 1;
          setFollowing(at.scrollHeight - at.scrollTop - at.clientHeight <= line);
        }}
      >
        {end.text}
      </pre>
      {following !== true && waiting !== undefined && (
        <button type="button" className={`orrery-jump ${textClass("caption")}`} onClick={() => setFollowing(true)}>
          {`↓ ${lines === undefined || lines === 0 ? "Newer version" : counted(lines, "new line")}`}
        </button>
      )}
    </>
  );
}
