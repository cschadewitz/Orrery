/**
 * The 228px surface nav: one entry per surface, `⌘1` onward in order, collapsing to icon-only
 * below the sidebar breakpoint. Which surfaces is the caller's to say: the chrome passes the ones
 * the focused daemon offers (`surfacesFor`), and with none passed it is the seven every daemon has.
 */
import type { JSX } from "react";
import { textClass } from "../ui/index.js";
import { ALWAYS_SURFACES, type SurfaceDef, type SurfaceId } from "./surfaces.js";

export interface SidebarProps {
  active: SurfaceId;
  onSelect: (id: SurfaceId) => void;
  /** The same number the title bar shows, on the Attention row. Hidden at zero (#161). */
  waitingCount?: number;
  /** The surfaces in the rail, in order. */
  surfaces?: readonly SurfaceDef[];
}

export function Sidebar({ active, onSelect, waitingCount, surfaces = ALWAYS_SURFACES }: SidebarProps): JSX.Element {
  return (
    <div className="orrery-sidebar">
      <div className={`orrery-eyebrow ${textClass("eyebrow")}`}>Surfaces</div>
      <nav aria-label="Surfaces">
        {surfaces.map((surface) => (
          <button
            key={surface.id}
            type="button"
            className={
              surface.id === active
                ? `orrery-nav ${textClass("label")} orrery-nav--active`
                : `orrery-nav ${textClass("label")}`
            }
            aria-current={surface.id === active ? "page" : undefined}
            title={surface.label}
            onClick={() => onSelect(surface.id)}
          >
            <span className="orrery-nav__glyph" aria-hidden="true">
              {surface.glyph}
            </span>
            <span className="orrery-nav__label">{surface.label}</span>
            {surface.id === "attention" && waitingCount ? (
              <span className={`orrery-nav__count ${textClass("mono-id")} orrery-nav__count--waiting`}>
                {waitingCount}
              </span>
            ) : null}
          </button>
        ))}
      </nav>
    </div>
  );
}
