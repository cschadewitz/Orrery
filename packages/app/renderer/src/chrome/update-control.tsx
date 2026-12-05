/** Header update action, also discoverable through the keyboard command registry. */
import { useCallback, useEffect, useLayoutEffect, useState, type JSX } from "react";
import type { UpdateAction } from "../../../src/update-contract.js";
import { useKeyboard } from "../keyboard-context.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { hasUpdateDrafts } from "../update-drafts.js";
import { Button } from "../ui/index.js";
import { MacUpdateControl } from "./mac-update-control.js";
import { LinuxUpdateNotice } from "./linux-update-notice.js";
// Restoration belongs to the guarded root in this renderer document, not to a
// component subscription. The preload owns which lease may send prepare/release.
const priorInert = new WeakMap<HTMLElement, boolean>();
export function UpdateControl(): JSX.Element | null {
  const [state, setState] = useState(() => window.orrery.updates.read());
  const keyboard = useKeyboard();
  const announce = useAnnounce();
  useEffect(() => window.orrery.updates.subscribe(setState), []);
  useLayoutEffect(
    () =>
      window.orrery.updates.prepare((locked) => {
        const root = document.querySelector<HTMLElement>(".orrery-window");
        if (!root) return false;
        if (locked) {
          if (!priorInert.has(root)) priorInert.set(root, Boolean(root.inert));
          root.inert = true;
          return priorInert.get(root) === false && !hasUpdateDrafts();
        }
        const previous = priorInert.get(root);
        if (previous !== undefined) root.inert = previous;
        priorInert.delete(root);
        return true;
      }),
    [],
  );
  const action: UpdateAction = state.phase === "ready" ? "restart" : state.phase === "available" ? "download" : "check";
  const busy = ["checking", "downloading", "restarting"].includes(state.phase);
  const label =
    state.phase === "ready"
      ? state.overdue
        ? `Restart to update to ${state.version ?? "downloaded version"} · waiting 3 days`
        : `Restart to update to ${state.version ?? "downloaded version"}`
      : state.phase === "available"
        ? `Download ${state.version ?? "update"}`
        : state.phase === "downloading"
          ? `Downloading ${Math.floor(state.percent ?? 0)}%`
          : state.phase === "checking"
            ? "Checking for updates"
            : state.phase === "restarting"
              ? "Preparing restart"
              : state.phase === "error"
                ? "Retry update check"
                : state.phase === "current"
                  ? `${state.current} is current · Check again`
                  : "Check for updates";
  const act = useCallback(() => {
    if (!busy)
      void window.orrery.updates.act(action).then((result) => {
        if (!result.ok) announce(result.error.message);
      });
  }, [action, busy, announce]);
  useEffect(() => {
    if (state.phase !== "unavailable") return keyboard.register({ scope: "global", label, action: act });
    return undefined;
  }, [keyboard, label, act, state.phase]);
  useEffect(() => {
    if (!["idle", "unavailable", "downloading"].includes(state.phase)) announce(state.message ?? label);
  }, [state.phase, state.message, label, announce]);
  // Automatic updates (#566) are on unless turned off here; the palette holds the switch.
  const automatic = state.automatic;
  useEffect(() => {
    if (state.phase === "unavailable" || automatic === undefined) return undefined;
    return keyboard.register({
      scope: "global",
      label: automatic ? "Turn off automatic updates" : "Turn on automatic updates",
      action: () =>
        void window.orrery.preferences.write({ updates: { automatic: !automatic } }).then((result) => {
          if (!result.ok) announce(result.error.message);
          else announce(automatic ? "Automatic updates are off" : "Automatic updates are on");
        }),
    });
  }, [keyboard, automatic, announce, state.phase]);
  if (state.phase === "unavailable")
    return window.orrery.platform === "darwin" ? (
      <MacUpdateControl />
    ) : window.orrery.platform === "linux" ? (
      <LinuxUpdateNotice />
    ) : null;
  return (
    <Button
      tone={state.phase === "ready" && state.overdue ? "primary" : "ghost"}
      size="sm"
      data-app-region="no-drag"
      disabled={busy}
      title={state.message}
      onClick={act}
    >
      {label}
    </Button>
  );
}
