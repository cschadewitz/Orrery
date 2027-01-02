/**
 * The chrome's own shortcuts from docs/design/50-accessibility-and-keyboard.md — ⌘1 onward
 * for the surfaces in the rail (a surface the daemon does not offer has no key, and the tenth is in the
 * palette without one), ⌘\ for the panel — registered in the keyboard map like every other
 * shortcut, so the palette lists them with their keys and nothing here dispatches its own
 * `keydown`. The surface keys are filed under the palette's navigation section; the panel
 * toggle acts on the window, so it is an action.
 */
import { useEffect } from "react";
import { useKeyboard } from "../keyboard-context.js";
import { ALWAYS_SURFACES, type SurfaceDef, type SurfaceId } from "./surfaces.js";

export const TOGGLE_PANEL_KEY = "Mod+\\";

export interface ChromeShortcuts {
  onSurface: (id: SurfaceId) => void;
  onTogglePanel: () => void;
  /** The surfaces in the rail. Pass a stable array: a new one re-registers every key. */
  surfaces?: readonly SurfaceDef[];
}

export function useChromeShortcuts({ onSurface, onTogglePanel, surfaces = ALWAYS_SURFACES }: ChromeShortcuts): void {
  const keyboard = useKeyboard();

  useEffect(() => {
    const unregister = [
      ...surfaces.map((surface) =>
        keyboard.register({
          scope: "global",
          ...(surface.shortcut === undefined ? {} : { key: `Mod+${surface.shortcut}` }),
          label: `Go to ${surface.label}`,
          section: "navigation",
          action: () => onSurface(surface.id),
        }),
      ),
      keyboard.register({
        scope: "global",
        key: TOGGLE_PANEL_KEY,
        label: "Show or hide the artifact panel",
        action: onTogglePanel,
      }),
    ];
    return () => unregister.forEach((u) => u());
  }, [keyboard, onSurface, onTogglePanel, surfaces]);
}
