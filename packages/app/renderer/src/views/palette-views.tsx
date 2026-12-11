/**
 * The palette's rows for a person's pinned views (#1971): navigation entries, each handing
 * back the view's canonical `orrery://view/<id>` URL like every other palette row.
 *
 * Pinned only. Pinning is how a person says a view is one they come back to, and a palette that
 * listed every draft an agent ever proposed would be a list of things nobody chose. The Views
 * surface lists the rest.
 *
 * Read once, filtered locally after that, and dropped when the daemon says a view changed
 * (`ui.changed`), as the recent runs are. Mounted by the chrome only while the focused daemon
 * offers views, so against any other daemon the palette is exactly as it was.
 */
import { useCallback, useEffect, useRef, type JSX } from "react";
import type { UiViewSummary } from "@orrery/protocol";
import { useNotifications } from "../notifications-context.js";
import { usePaletteSource } from "../palette/sources.js";
import { viewUrl } from "../route-table.js";

export interface PaletteViewsProps {
  /** Open an `orrery://` URL: `App`'s `navigate`, which is the route table. */
  onOpen: (url: string) => void;
}

/** Nothing to render: this component is one registration and its cache. */
export function PaletteViews({ onOpen }: PaletteViewsProps): JSX.Element | null {
  const stream = useNotifications();
  const pinned = useRef<Promise<readonly UiViewSummary[]> | undefined>(undefined);

  useEffect(
    () =>
      stream.on("ui.changed", () => {
        pinned.current = undefined;
      }),
    [stream],
  );

  usePaletteSource(
    "views",
    "navigation",
    useCallback(
      async (query: string) => {
        const list = window.orrery.ui?.views.list;
        if (list === undefined) return [];
        pinned.current ??= list({ pinned: true }).then((result) => {
          // A failed read is not remembered: the next time the palette asks, it asks again.
          if (!result.ok) pinned.current = undefined;
          return result.ok ? result.result.views : [];
        });
        const views = await pinned.current;
        const needle = query.trim().toLowerCase();
        return views
          .filter((view) => needle === "" || `${view.title}\n${view.id}`.toLowerCase().includes(needle))
          .map((view) => ({
            id: view.id,
            label: view.title,
            /* The id as its token beside the name: two views may share one. Matched whole. */
            detailId: view.id,
            run: () => onOpen(viewUrl(view.id)),
          }));
      },
      [onOpen],
    ),
  );

  return null;
}
