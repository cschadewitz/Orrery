/**
 * The dashboard's entry point (#2008, #2009): the design system's stylesheets in cascade order
 * (tokens, then the component layer, then the page's own), then the UI: Preact, reached through
 * React's names (`preact/compat`, vite.config.ts). This module is the page's only script; the
 * served Content-Security-Policy allows no other.
 */
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import fixtures from "virtual:dashboard-fixtures";
import "@orrery/design/css/tokens.css";
import "@orrery/design/css/components.css";
import "./dashboard.css";
import { App } from "./App.js";
import { daemonClient } from "./client.js";
import { dashboardSource } from "./source.js";

// A page restored from the back-forward cache would show what it held before a sign-out; start
// it again instead, so it asks the daemon whether there is still a session.
addEventListener("pageshow", (event) => {
  if (event.persisted) location.reload();
});

const source = dashboardSource(fixtures);
// Fixture playback exists only in the dev server's `fixtures` mode; a build drops this branch
// and the module with it, so the embedded page carries none of it.
const client =
  import.meta.env.MODE === "fixtures" && source.kind === "fixtures"
    ? (await import("./fixture-client.js")).fixtureClient(
        source.packets,
        new URLSearchParams(location.search).getAll("case"),
      )
    : daemonClient();

const root = document.getElementById("root");
if (!root) throw new Error("the dashboard's shell has no #root element");
createRoot(root).render(
  <StrictMode>
    <App client={client} source={source} host={location.host} />
  </StrictMode>,
);
