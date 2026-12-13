/**
 * The preload of a relayed start's review (#1903; `src/main/relay-review.ts` opens it,
 * `src/main/relay-review-page.ts` is its page). It is not the app window's bridge and exposes
 * nothing to any page: no `contextBridge`, no global. It runs in the review's isolated world, reads the
 * snapshot the main process wrote into the page (`data-snapshot`), and wires the page's two buttons:
 *
 * - Start workflow is enabled only once the review's scroll region (`#details`) has been scrolled to
 *   its end, and stays enabled after; it sends an approval naming that snapshot.
 * - Deny, and Escape, send a denial. Either answer is sent once, and both buttons are then disabled.
 *
 * The one channel is `RELAY_REVIEW_DECIDE` (written out here: a sandboxed preload imports nothing but
 * `electron`). The main process listens on the review's own contents only, and takes an approval only
 * for the snapshot it showed. `.cts` for the reason `index.cts` gives.
 */
/// <reference lib="dom" />
// eslint-disable-next-line @typescript-eslint/no-require-imports
import electron = require("electron");

const DECIDE = "orrery:relay-review.decide";

window.addEventListener("DOMContentLoaded", () => {
  const details = document.getElementById("details");
  const start = document.getElementById("start") as HTMLButtonElement | null;
  const deny = document.getElementById("deny") as HTMLButtonElement | null;
  const hint = document.getElementById("hint");
  const snapshot = document.body.dataset.snapshot;
  if (!details || !start || !deny || !snapshot) return;
  let reached = false;
  let decided = false;
  const decide = (approve: boolean) => {
    if (decided || (approve && !reached)) return;
    decided = true;
    start.disabled = true;
    deny.disabled = true;
    electron.ipcRenderer.send(DECIDE, { snapshot, approve });
  };
  // At the end: the region's bottom is within a pixel of its content's (fractional scaling rounds).
  const atEnd = () => details.scrollTop + details.clientHeight >= details.scrollHeight - 1;
  const update = () => {
    if (reached || decided || !atEnd()) return;
    reached = true;
    start.disabled = false;
    if (hint) hint.textContent = "You have reached the end of the request.";
  };
  details.addEventListener("scroll", update, { passive: true });
  window.addEventListener("resize", update);
  start.addEventListener("click", () => decide(true));
  deny.addEventListener("click", () => decide(false));
  window.addEventListener("keydown", (event) => {
    if (event.key === "Escape") decide(false);
  });
  update();
  deny.focus();
});
