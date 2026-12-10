/**
 * `ui.data.query` (#1968, protocol 2.142): the bindings of one stored revision, answered for
 * the person looking.
 *
 * The params name a view, a revision and optionally some of its bindings: never a source, never
 * params of the caller's own. Only a query that sits in a stored, validated revision of a view
 * the caller owns can run, which is what keeps the surface auditable and the rate limit
 * meaningful.
 *
 * In order:
 * 1. The guard has checked `ui.read` (the method's row in `OPERATIONS`).
 * 2. The rate limit, per principal, before anything is read. Over it the answer is
 *    `UI_RATE_LIMITED` with `retryAfterMs`.
 * 3. The revision, from the caller's own views. Another principal's view, an id that names
 *    nothing, a deleted view and a revision the view no longer holds all answer the same
 *    not-found, so a view's existence is not disclosed to anyone but its owner.
 * 4. The stored spec is validated again, as a reader validates: what was valid when it was
 *    saved is not trusted to be valid now, and a spec a newer daemon saved is read for the
 *    parts this build knows.
 * 5. Each binding through `resolveUiBindings`, as the viewer (`UiDataAccess`), with the
 *    caller's authority read again after each read.
 */
import type { z } from "zod";
import { OrreryError } from "@orrery/core";
import {
  UI_DATA_LIMITS,
  UI_DATA_QUERY_METHOD,
  UiDataQueryParamsSchema,
  validateUiSpec,
  type UiDataQueryResult,
} from "@orrery/protocol";
import type { MethodTable } from "../../methods.js";
import type { UiDataAccess } from "./access.js";
import { resolveUiBindings } from "./query.js";
import type { UiDataRateLimiter } from "./rate-limit.js";

/** Where `ui.data.query` reads a stored revision from: the view service, for the caller's own views. */
export interface UiDataViews {
  /**
   * The spec stored as `revision` of the view `viewId`, as JSON text or a parsed value, when
   * `principalId` owns that view and the view still holds that revision. `undefined` for
   * everything else: another principal's view, an id that names nothing, a deleted view, a
   * revision never written or no longer kept.
   */
  revision(principalId: string, viewId: string, revision: number): Promise<{ spec: unknown } | undefined>;
}

export interface UiDataMethodsOptions {
  readonly views: UiDataViews;
  readonly access: UiDataAccess;
  readonly limiter: UiDataRateLimiter;
  /** The daemon's clock: the instant every window in a query is resolved against, and `asOf`. */
  readonly now?: (() => Date) | undefined;
  /** Told about a binding whose read failed for a reason the viewer is not shown. */
  readonly report?: ((detail: { viewId: string; binding: string; error: unknown }) => void) | undefined;
}

/** One answer for every way a caller has no such revision: nothing in it says which. */
const noSuchView = (): OrreryError =>
  new OrreryError("UI_VIEW_INVALID", "No such view or revision", { reason: "missing" });

const parsed = (spec: unknown): unknown => {
  if (typeof spec !== "string") return spec;
  try {
    return JSON.parse(spec) as unknown;
  } catch {
    return undefined;
  }
};

/** The `ui.data.query` method, for a daemon whose `agent-ui` flag is on. */
export function uiDataMethods(options: UiDataMethodsOptions): MethodTable {
  const now = options.now ?? (() => new Date());
  return {
    [UI_DATA_QUERY_METHOD]: {
      params: UiDataQueryParamsSchema,
      handle: async (params: z.infer<typeof UiDataQueryParamsSchema>, invocation): Promise<UiDataQueryResult> => {
        const viewer = options.access.viewer(invocation);
        const refused = options.limiter.take(viewer.principalId);
        if (refused)
          throw new OrreryError("UI_RATE_LIMITED", "Too many view data requests; try again shortly", {
            retryable: true,
            retryAfterMs: refused.retryAfterMs,
            limit: UI_DATA_LIMITS.callsPerMinute,
          });
        const stored = await options.views.revision(viewer.principalId, params.viewId, params.revision);
        viewer.recheck(UI_DATA_QUERY_METHOD);
        if (!stored) throw noSuchView();
        const spec = validateUiSpec(parsed(stored.spec), { newerMinor: "placeholder" });
        if (!spec.ok)
          throw new OrreryError("UI_VIEW_INVALID", "The stored revision is not a valid view spec", {
            reason: "spec",
            issues: spec.issues.length,
          });
        const at = now();
        const bindings = await resolveUiBindings({
          data: spec.spec.data,
          bindings: params.bindings,
          invoke: viewer.invoke,
          permitted: (method) => viewer.permitted(method),
          now: at,
          recheck: () => viewer.recheck(UI_DATA_QUERY_METHOD),
          report: (binding, error) => options.report?.({ viewId: params.viewId, binding, error }),
        });
        viewer.recheck(UI_DATA_QUERY_METHOD);
        return { viewId: params.viewId, revision: params.revision, bindings, asOf: at.toISOString() };
      },
    },
  };
}
