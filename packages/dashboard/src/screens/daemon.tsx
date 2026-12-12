/**
 * The daemon switcher (#2013): on a hub, the runs, run, attention and agents screens show one
 * daemon at a time, and this line says which. On a member it says how the member answered the
 * read (relayed by the hub just now), and links back to the hub's own screen and to the Fleet.
 * On a daemon that is not a hub it is not drawn.
 */
import type { JSX } from "react";
import type { RelayedMember } from "../read-packet.js";
import { href, type Route } from "../route.js";
import { Link } from "../ui.js";
import { plain } from "../words.js";
import { REASON_WORDS } from "./fleet.js";

type RowRoute = Extract<Route, { screen: "runs" | "run" | "attention" | "agents" }>;

/** The same screen on the hub itself: a member's run is not one of the hub's, so its runs. */
function onHub(route: RowRoute): string {
  if (route.screen === "run" || route.screen === "runs") return href({ screen: "runs" });
  return href({ screen: route.screen });
}

export function DaemonLine({ route, member }: { route: RowRoute; member?: RelayedMember | undefined }): JSX.Element {
  const daemon = route.daemon;
  return (
    <nav className="orrery-dash-daemon orrery-text-label" aria-label="Daemon">
      {daemon === undefined ? (
        <span>On this hub.</span>
      ) : (
        <span>
          On <span className="orrery-mono">{plain(daemon)}</span>, read through this hub.
          {member && member.state !== "current" && member.reason && ` ${REASON_WORDS[member.reason]}`}
        </span>
      )}
      <span>
        {daemon !== undefined && (
          <>
            <Link to={onHub(route)}>This hub</Link>
            {" · "}
          </>
        )}
        <Link to={href({ screen: "fleet" })}>Every daemon</Link>
      </span>
    </nav>
  );
}
