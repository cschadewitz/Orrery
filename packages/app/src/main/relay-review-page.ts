/**
 * The page of a relayed start's review (#1903; `relay-review.ts` opens it). Electron-free, so what the
 * person is shown is tested directly.
 *
 * Static HTML, built in the main process from one request's immutable prompt and loaded as a `data:`
 * URL: every value is escaped text, and the page's Content-Security-Policy allows no script, no
 * request and no frame (`default-src 'none'`, inline styles only). The two buttons are wired by the
 * review's own preload (`src/preload/relay-review.cts`) in its isolated world; the page itself runs
 * nothing and is handed nothing.
 *
 * Layout: a fixed header with the question, a scroll region (`#details`) with every detail and every
 * input line, and a fixed footer with Deny (focused) and Start workflow, which starts disabled and is
 * enabled by the preload only once `#details` has been scrolled to its end (`#end`, after the last input
 * line). Long lines wrap (never a horizontal scroll a person could miss), and the region keeps a height
 * at the app's smallest window size.
 */
import { rawTokens, TITLEBAR_GEOMETRY, type ThemeId } from "@orrery/design";
import type { RelayStartPrompt } from "./coordinator-relay.js";

/** The one channel the review's preload sends on; only the review's own contents is listened to. */
export const RELAY_REVIEW_DECIDE = "orrery:relay-review.decide";

/** The page's policy: nothing runs, nothing loads. */
export const RELAY_REVIEW_CSP = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";

/** The top strip left for the window's own controls, which the OS draws over the content. */
const TITLE_STRIP_PX = TITLEBAR_GEOMETRY["bar-title"];

/** The design system's colours, as the page's custom properties for `theme` (no literal colours here). */
const COLORS = [
  "surface-canvas",
  "surface-raised",
  "border-hairline",
  "ink-primary",
  "ink-secondary",
  "accent",
  "on-accent",
];
function palette(theme: ThemeId): string {
  return COLORS.map((name) => {
    const value = rawTokens[theme][name];
    if (!value) throw new Error(`@orrery/design has no ${name} for theme ${theme}`);
    return `--${name}: ${value};`;
  }).join(" ");
}

function escape(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

const STYLE = () => `
:root { color-scheme: light dark; ${palette("light")} }
@media (prefers-color-scheme: dark) { :root { ${palette("dark")} } }
:root { --bg: var(--surface-canvas); --fg: var(--ink-primary); --muted: var(--ink-secondary); --rule: var(--border-hairline); --field: var(--surface-raised); }
* { box-sizing: border-box; }
html, body { height: 100%; margin: 0; }
body { display: flex; flex-direction: column; background: var(--bg); color: var(--fg); font: 13px/1.45 system-ui, -apple-system, "Segoe UI", sans-serif; overflow: hidden; }
#strip { flex: 0 0 ${TITLE_STRIP_PX}px; -webkit-app-region: drag; }
header { flex: 0 0 auto; padding: 0 16px 8px; border-bottom: 1px solid var(--rule); }
h1 { font-size: 15px; margin: 0 0 4px; }
header p { margin: 0; color: var(--muted); overflow-wrap: anywhere; }
#details { flex: 1 1 auto; min-height: 96px; overflow-y: auto; overflow-x: hidden; padding: 10px 16px; outline-offset: -2px; }
dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 2px 12px; margin: 0 0 10px; }
dt { color: var(--muted); }
dd { margin: 0; overflow-wrap: anywhere; }
h2 { font-size: 13px; margin: 8px 0 4px; }
pre { margin: 0; padding: 8px; background: var(--field); border: 1px solid var(--rule); font: 12px/1.4 ui-monospace, Menlo, Consolas, monospace; white-space: pre-wrap; overflow-wrap: anywhere; word-break: break-all; }
#end { margin: 10px 0 0; color: var(--muted); overflow-wrap: anywhere; }
footer { flex: 0 0 auto; display: flex; align-items: center; gap: 8px; padding: 10px 16px; border-top: 1px solid var(--rule); }
#hint { flex: 1 1 auto; color: var(--muted); font-size: 12px; }
button { font: inherit; padding: 5px 14px; border-radius: 6px; border: 1px solid var(--rule); background: var(--field); color: var(--fg); }
button:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
#start:not(:disabled) { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
button:disabled { opacity: 0.55; }
`;

/** The review's whole document for `prompt`. */
export function relayReviewHtml(prompt: RelayStartPrompt): string {
  const rows: [string, string][] = [
    ["Asked by", `the coordinator on ${prompt.remote.name} (workspace ${prompt.remote.workspaceId})`],
    ["Thread", prompt.thread],
    ["Action", prompt.action],
    ["Workflow", prompt.workflowId],
    ["Version", prompt.workflowVersion],
    ["Revision", prompt.revision],
    ["Configuration generation", prompt.configGeneration],
    ...(prompt.requestId !== undefined ? ([["Request", prompt.requestId]] as [string, string][]) : []),
    ...(prompt.workItemId !== undefined ? ([["Work item", prompt.workItemId]] as [string, string][]) : []),
    ["Closes at", prompt.expiresAt],
  ];
  const lines = prompt.inputs.split("\n");
  return [
    "<!DOCTYPE html>",
    '<html lang="en"><head><meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${escape(RELAY_REVIEW_CSP)}">`,
    "<title>Start a workflow on this computer?</title>",
    `<style>${STYLE()}</style>`,
    `</head><body data-snapshot="${escape(prompt.snapshot)}">`,
    '<div id="strip"></div>',
    "<header>",
    "<h1>Start a workflow on this computer?</h1>",
    `<p>The coordinator on ${escape(prompt.remote.name)} asks to start ${escape(prompt.workflowId)} here. Read every detail below; Start is available once you reach the end.</p>`,
    "</header>",
    '<main id="details" tabindex="0" aria-label="The request, in full">',
    `<dl>${rows.map(([name, value]) => `<dt>${escape(name)}</dt><dd>${escape(value)}</dd>`).join("")}</dl>`,
    `<h2>Inputs (${lines.length} ${lines.length === 1 ? "line" : "lines"})</h2>`,
    `<pre id="inputs">${lines
      .map((line, index) => `<span class="line" data-line="${index + 1}">${escape(line)}</span>`)
      .join("\n")}</pre>`,
    `<p id="end">End of the request. It runs on this computer, started with this app's own credential. This question closes at ${escape(prompt.expiresAt)}.</p>`,
    "</main>",
    "<footer>",
    '<span id="hint" role="status">Scroll to the end to enable Start.</span>',
    '<button id="deny" type="button" autofocus>Deny</button>',
    '<button id="start" type="button" disabled>Start workflow</button>',
    "</footer>",
    "</body></html>",
  ].join("\n");
}
