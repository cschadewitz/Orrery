/**
 * A stored revision for `ui.data.query`, read from the view journal (#1966).
 *
 * The journal knows nothing about callers, so the ownership rule is applied here: a view is
 * answered to its owner and to nobody else, and everything else is `undefined` without a reason.
 */
import { UiViewIdSchema, uiViewRevision } from "@orrery/core";
import type { UiViewJournal } from "@orrery/store";
import type { UiDataViews } from "./method.js";

export function uiDataViewsOf(journal: Pick<UiViewJournal, "state">): UiDataViews {
  return {
    async revision(principalId, viewId, number) {
      // An id is also a file name: anything but its one spelling names nothing, and is never read.
      if (!UiViewIdSchema.safeParse(viewId).success) return undefined;
      const { view } = await journal.state(viewId);
      if (!view || view.owner !== principalId) return undefined;
      const revision = uiViewRevision(view, number);
      return revision ? { spec: revision.spec } : undefined;
    },
  };
}
