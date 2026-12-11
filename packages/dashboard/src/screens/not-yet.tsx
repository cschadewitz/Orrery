/**
 * The seam for the row screens (#2009): runs, attention and agents read `dashboard.runs`,
 * `dashboard.attention` and `dashboard.agents` (#2005, protocol 2.151), which this build does not
 * read yet. Their routes exist so every count on the overview already links to its rows; until
 * the screens land each says so, and never shows an empty list in place of rows.
 */
import type { JSX } from "react";
import { STATUS_PRESENTATION } from "@orrery/design";
import type { Route } from "../route.js";
import { ScreenTitle } from "../ui.js";

const TITLE = { runs: "Runs", attention: "Waiting on a person", agents: "Agents" } as const;

export function NotYet({ route }: { route: Extract<Route, { screen: keyof typeof TITLE }> }): JSX.Element {
  const filter = route.screen === "runs" && route.status ? ` · ${STATUS_PRESENTATION[route.status].word}` : "";
  return (
    <>
      <ScreenTitle>{`${TITLE[route.screen]}${filter}`}</ScreenTitle>
      <p className="orrery-text-body">
        This list is not in this version of the dashboard yet. The overview has its counts.
      </p>
    </>
  );
}
