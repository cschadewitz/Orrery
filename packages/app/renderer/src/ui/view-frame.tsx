/**
 * `ViewFrame` — the frame around a view, and the part of the screen a view cannot draw.
 *
 * Orrery says three things about every view, in its own words and from its own records: what
 * the view is called, who designed the revision on screen, and how old the data in it is.
 * They are here, outside the body, so that nothing an agent put *in* a view can stand in for
 * them or contradict them.
 *
 * - **The title** is the view's name, cut at its end with the whole in `title`. `id` is the
 *   slot for the view's id token beside it (an `ObjectId`).
 * - **The line under it** is facts, each one unit: "Designed by the coordinator",
 *   "revision 2", "data as of 14:02:31". The data time is absolute, never relative: a view
 *   may be read while the daemon is unreachable, and an age counted against a stale clock is
 *   a lie (docs/design/40-connection-states.md). With no data read yet it says so.
 * - **`notice`** is a sentence the person should read before the view: "Draft from the
 *   coordinator, not kept". Sunken ground, no status tone.
 * - **`actions`** are the frame's controls, the caller's.
 *
 * The body is the view's one scrolling region (AGENTS.md, "Say where your screen scrolls"):
 * the head and the notice keep their height and the body takes the rest. It is a labelled
 * region and takes focus, so the keyboard can scroll a view with nothing focusable in it.
 */
import { useId, type JSX, type ReactNode } from "react";
import { textClass } from "./text.js";
import { Time } from "./time.js";

export interface ViewFrameProps {
  /** The view's name. */
  title: string;
  /** The view's id token, beside the title: an `ObjectId`. */
  id?: ReactNode;
  /** Who designed the revision shown: "the coordinator", "you". Follows "Designed by". */
  author: string;
  /** The revision shown, from 1. */
  revision: number;
  /** When the oldest data shown was read. Absent before the first answer. */
  dataAsOf?: Date;
  /** One sentence above the body: what this revision is, if it is not simply the kept one. */
  notice?: string;
  /** The frame's controls, at the end of the title line. */
  actions?: ReactNode;
  /** The view. */
  children?: ReactNode;
  className?: string;
}

export function ViewFrame({
  title,
  id,
  author,
  revision,
  dataAsOf,
  notice,
  actions,
  children,
  className,
}: ViewFrameProps): JSX.Element {
  const titleId = useId();
  return (
    <article className={["orrery-viewframe", className].filter(Boolean).join(" ")} aria-labelledby={titleId}>
      <header className="orrery-viewframe__head">
        <div className="orrery-viewframe__titleline">
          <h2 id={titleId} className={`orrery-viewframe__title orrery-truncate ${textClass("heading")}`} title={title}>
            {title}
          </h2>
          {id}
          {actions !== undefined && <div className="orrery-viewframe__actions">{actions}</div>}
        </div>
        <p className={`orrery-viewframe__meta ${textClass("caption")}`}>
          <span className="orrery-viewframe__fact">{`Designed by ${author}`}</span>
          <span aria-hidden="true">·</span>
          <span className="orrery-viewframe__fact">{`revision ${revision}`}</span>
          <span aria-hidden="true">·</span>
          {dataAsOf === undefined ? (
            <span className="orrery-viewframe__fact">no data read yet</span>
          ) : (
            <span className="orrery-viewframe__fact">
              {"data as of "}
              <Time at={dataAsOf} show="absolute" />
            </span>
          )}
        </p>
      </header>
      {notice !== undefined && <p className={`orrery-viewframe__notice ${textClass("caption")}`}>{notice}</p>}
      <div className="orrery-viewframe__body" role="region" aria-labelledby={titleId} tabIndex={0}>
        {children}
      </div>
    </article>
  );
}
