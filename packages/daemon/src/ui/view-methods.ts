/**
 * The view methods (#1967, protocol 2.141): `ui.views.list` and `ui.views.get` whenever the
 * daemon keeps views, and the six writes only on a daemon that may write.
 *
 * Each handler hands the service the caller the guard verified and nothing else about them: a
 * read gets the actor it bound, a write the `UiCaller` (who, and whether the call carries the
 * owner's authority). No params name an owner, an author or a route.
 */
import type { z } from "zod";
import {
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_GET_METHOD,
  UI_VIEWS_LIST_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_SAVE_METHOD,
  UI_VIEWS_UNPIN_METHOD,
  UiViewsActivateParamsSchema,
  UiViewsDeleteParamsSchema,
  UiViewsGetParamsSchema,
  UiViewsListParamsSchema,
  UiViewsPinParamsSchema,
  UiViewsRenameParamsSchema,
  UiViewsSaveParamsSchema,
} from "@orrery/protocol";
import type { MethodTable } from "../methods.js";
import { uiCaller } from "./caller.js";
import type { UiViewService } from "./view-service.js";

export function uiViewMethods(views: UiViewService): MethodTable {
  const table: MethodTable = {
    [UI_VIEWS_LIST_METHOD]: {
      params: UiViewsListParamsSchema,
      handle: (p: z.infer<typeof UiViewsListParamsSchema>, call) => views.list(p, call.mutationActor),
    },
    [UI_VIEWS_GET_METHOD]: {
      params: UiViewsGetParamsSchema,
      handle: (p: z.infer<typeof UiViewsGetParamsSchema>, call) => views.get(p, call.mutationActor),
    },
  };
  if (!views.writable) return table;
  return {
    ...table,
    [UI_VIEWS_SAVE_METHOD]: {
      params: UiViewsSaveParamsSchema,
      handle: (p: z.infer<typeof UiViewsSaveParamsSchema>, call) =>
        views.save(p, uiCaller(call), call.coordinatorWriteCheck ? { guard: call.coordinatorWriteCheck } : {}),
    },
    [UI_VIEWS_ACTIVATE_METHOD]: {
      params: UiViewsActivateParamsSchema,
      handle: (p: z.infer<typeof UiViewsActivateParamsSchema>, call) => views.activate(p, uiCaller(call)),
    },
    [UI_VIEWS_PIN_METHOD]: {
      params: UiViewsPinParamsSchema,
      handle: (p: z.infer<typeof UiViewsPinParamsSchema>, call) => views.pin(p, uiCaller(call)),
    },
    [UI_VIEWS_UNPIN_METHOD]: {
      params: UiViewsPinParamsSchema,
      handle: (p: z.infer<typeof UiViewsPinParamsSchema>, call) => views.unpin(p, uiCaller(call)),
    },
    [UI_VIEWS_RENAME_METHOD]: {
      params: UiViewsRenameParamsSchema,
      handle: (p: z.infer<typeof UiViewsRenameParamsSchema>, call) => views.rename(p, uiCaller(call)),
    },
    [UI_VIEWS_DELETE_METHOD]: {
      params: UiViewsDeleteParamsSchema,
      handle: (p: z.infer<typeof UiViewsDeleteParamsSchema>, call) => views.delete(p, uiCaller(call)),
    },
  };
}
