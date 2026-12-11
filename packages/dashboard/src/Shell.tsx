/**
 * The dashboard's shell (#2008): the frame every screen will sit in, and nothing else yet. The
 * screens (sign-in, overview, runs, run, attention, agents) arrive with #2009.
 *
 * Every string here is text, never HTML; that holds for daemon data too once it arrives.
 */
import type { DashboardSource } from "./source.js";
import { counted } from "./words.js";

export function Shell({ source }: { source: DashboardSource }) {
  const fixtures = source.kind === "fixtures" ? Object.keys(source.packets).length : undefined;
  return (
    <div className="orrery-dashboard">
      <header className="orrery-dashboard__header">
        <h1 className="orrery-dashboard__title orrery-text-title">Orrery</h1>
        <span className="orrery-dashboard__meta orrery-text-caption">Daemon dashboard</span>
      </header>
      <main className="orrery-dashboard__main">
        <div className="orrery-state" role="status">
          <p className="orrery-state__title orrery-text-heading">Nothing to show yet</p>
          <p className="orrery-state__body orrery-text-label">
            {fixtures === undefined
              ? "This daemon serves its dashboard here. Its screens are not built yet."
              : `Playing back ${counted(fixtures, "fixture packet")}. The screens are not built yet.`}
          </p>
        </div>
      </main>
    </div>
  );
}
