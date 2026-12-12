/**
 * `ViewStack`, `ViewGrid` and `ViewSection` — the three ways a view lays its blocks out.
 *
 * A view has no CSS, pixels or breakpoints to give, so layout is these and nothing else:
 *
 * - **`ViewStack`**: children top to bottom.
 * - **`ViewGrid`**: children in up to `columns` columns (1 to 4). The grid collapses by its
 *   own width, not the window's: a column is never narrower than the `view-col-min` token,
 *   so a three-column grid in a narrow pane is two columns, then one. Reading order is
 *   source order at every width.
 * - **`ViewSection`**: a titled region. The title is a heading and names the region for a
 *   screen reader (`aria-labelledby`). It is a hairline box, not a `Card`: a card's rail and
 *   raised ground say an interruption arrived, and a section is a view at rest.
 *
 * None takes a width, a gap or a tone.
 */
import { useId, type JSX, type ReactNode } from "react";
import { textClass } from "./text.js";

export interface ViewStackProps {
  children?: ReactNode;
  className?: string;
}

export function ViewStack({ children, className }: ViewStackProps): JSX.Element {
  return <div className={["orrery-viewstack", className].filter(Boolean).join(" ")}>{children}</div>;
}

export type ViewGridColumns = 1 | 2 | 3 | 4;

export interface ViewGridProps {
  /** The most columns the grid shows. It shows fewer in a narrow container. */
  columns: ViewGridColumns;
  children?: ReactNode;
  className?: string;
}

export function ViewGrid({ columns, children, className }: ViewGridProps): JSX.Element {
  return (
    <div
      className={["orrery-viewgrid", columns === 1 ? "" : `orrery-viewgrid--${columns}`, className]
        .filter(Boolean)
        .join(" ")}
    >
      {children}
    </div>
  );
}

export interface ViewSectionProps {
  title: string;
  children?: ReactNode;
  className?: string;
}

export function ViewSection({ title, children, className }: ViewSectionProps): JSX.Element {
  const titleId = useId();
  return (
    <section className={["orrery-viewsection", className].filter(Boolean).join(" ")} aria-labelledby={titleId}>
      <h3 id={titleId} className={`orrery-viewsection__title orrery-truncate ${textClass("heading")}`} title={title}>
        {title}
      </h3>
      <div className="orrery-viewsection__body">{children}</div>
    </section>
  );
}
