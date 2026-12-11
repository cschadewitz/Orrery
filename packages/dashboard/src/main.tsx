/**
 * The dashboard's entry point (#2008): the design system's stylesheets in cascade order (tokens,
 * then the component layer, then the page's own), then React. This module is the page's only
 * script; the served Content-Security-Policy allows no other.
 */
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import fixtures from "virtual:dashboard-fixtures";
import "@orrery/design/css/tokens.css";
import "@orrery/design/css/components.css";
import "./dashboard.css";
import { Shell } from "./Shell.js";
import { dashboardSource } from "./source.js";

const root = document.getElementById("root");
if (!root) throw new Error("the dashboard's shell has no #root element");
createRoot(root).render(
  <StrictMode>
    <Shell source={dashboardSource(fixtures)} />
  </StrictMode>,
);
