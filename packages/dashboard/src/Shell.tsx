/**
 * The dashboard's frame (#2008, #2009): a skip link, the banner (the brand, the daemon's name,
 * the connection, the navigation and sign out), the one `main`, and the page's one polite live
 * region. Every screen sits in `main`.
 *
 * Every string here is text, never HTML; that holds for daemon data too.
 */
import type { JSX, ReactNode } from "react";
import { BASE, href, type Route } from "./route.js";
import type { DashboardSource } from "./source.js";
import { Link } from "./ui.js";
import { plain } from "./words.js";

const FLEET: { route: Route; word: string } = { route: { screen: "fleet" }, word: "Fleet" };
const NAV: readonly { route: Route; word: string }[] = [
  { route: { screen: "overview" }, word: "Overview" },
  { route: { screen: "runs" }, word: "Runs" },
  { route: { screen: "attention" }, word: "Attention" },
  { route: { screen: "agents" }, word: "Agents" },
];

export interface ShellProps {
  source: DashboardSource;
  /** The live region's latest sentence. */
  announcement?: string;
  /** Present once signed in: the navigation and the connection show. */
  signedIn?: {
    route: Route;
    /** The daemon reads members (#2013): the Fleet leads the navigation. */
    hub?: boolean;
    daemonName?: string | undefined;
    connection: ReactNode;
    onSignOut: () => void;
  };
  children?: ReactNode;
}

export function Shell({ source, announcement = "", signedIn, children }: ShellProps): JSX.Element {
  // The header names the daemon on every screen, so it follows the same display rule as the
  // overview (#2016): shown without bidirectional or zero-width characters. Only the shown text
  // changes; nothing looks a daemon up by this name.
  const daemonName = signedIn?.daemonName === undefined ? undefined : plain(signedIn.daemonName);
  return (
    <div className="orrery-dashboard">
      <a className="orrery-dash-skip orrery-text-label" href="#main">
        Skip to content
      </a>
      <header className="orrery-dashboard__header">
        <div className="orrery-dashboard__bar">
          <a className="orrery-dashboard__title orrery-text-title" href={BASE}>
            Orrery
          </a>
          {daemonName && (
            <span className="orrery-dashboard__meta orrery-text-label orrery-truncate" title={daemonName}>
              {daemonName}
            </span>
          )}
          {import.meta.env.MODE === "fixtures" && source.kind === "fixtures" && (
            <span className="orrery-dashboard__meta orrery-text-caption">Fixture playback</span>
          )}
          {signedIn && <span className="orrery-dashboard__conn">{signedIn.connection}</span>}
          {signedIn && (
            <button type="button" className="orrery-btn orrery-btn--sm orrery-text-label" onClick={signedIn.onSignOut}>
              Sign out
            </button>
          )}
        </div>
        {signedIn && (
          <nav className="orrery-dashboard__nav" aria-label="Dashboard">
            <ul>
              {(signedIn.hub ? [FLEET, ...NAV] : NAV).map(({ route, word }) => {
                // A run is one of the runs; a member's screens are under the Fleet.
                const on = signedIn.route;
                const screen =
                  "daemon" in on && on.daemon !== undefined ? "fleet" : on.screen === "run" ? "runs" : on.screen;
                const current = route.screen === screen;
                return (
                  <li key={word}>
                    <Link
                      to={href(route) ?? BASE}
                      current={current}
                      className={`orrery-nav orrery-text-label${current ? " orrery-nav--active" : ""}`}
                    >
                      {word}
                    </Link>
                  </li>
                );
              })}
            </ul>
          </nav>
        )}
      </header>
      <main id="main" className="orrery-dashboard__main" tabIndex={-1}>
        {children}
      </main>
      <p className="orrery-visually-hidden" role="status" aria-live="polite">
        {announcement}
      </p>
    </div>
  );
}
