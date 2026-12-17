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
 * 1. The guard has checked `ui.data.read` (the method's row in `OPERATIONS`): the viewer's own
 *    grant, which a caller that may only read specs and propose does not hold. A call through
 *    the coordinator's gateway is refused here again whatever its principal holds: a view's data
 *    goes to the person looking and never to an agent's session.
 * 2. The rate limit, per principal, before anything is read. Over it the answer is
 *    `UI_RATE_LIMITED` with `retryAfterMs`.
 * 3. The revision, from the view service (#1967), as the caller: another principal's view, an
 *    id that names nothing and a deleted view all answer the one `missing` every view method
 *    answers, so a view's existence is not disclosed to anyone but its owner. The service
 *    validates the stored spec again before it hands it over; a spec that no longer validates
 *    is refused and nothing is read.
 * 4. Each binding through `resolveUiBindings`, as the viewer (`UiDataAccess`), with the
 *    caller's authority read again after each read.
 */
import type { z } from "zod";
import { OrreryError, type MutationActor } from "@orrery/core";
import {
  UI_DATA_LIMITS,
  UI_DATA_QUERY_METHOD,
  UiDataQueryParamsSchema,
  type UiDataQueryResult,
  type UiViewSpec,
} from "@orrery/protocol";
import { authForbidden, principalOf } from "../../auth/index.js";
import type { MethodTable } from "../../methods.js";
import type { UiDataAccess } from "./access.js";
import { resolveUiBindings } from "./query.js";
import type { UiDataRateLimiter } from "./rate-limit.js";

/**
 * Where `ui.data.query` reads a stored revision from: the view service, which is the one place
 * that decides whose a view is (`UiViewService.validated`).
 */
export interface UiDataViews {
  /**
   * One revision's spec, validated on this daemon, when the view is `actor`'s. It throws for
   * everything else: `UI_VIEW_INVALID` with reason `missing` for a view that is not the
   * caller's or does not exist, `revision-missing` for a revision the caller's view does not
   * hold, `spec` for a stored spec that does not validate.
   */
  validated(
    params: { viewId: string; revision: number },
    actor: MutationActor | undefined,
  ): Promise<{ spec: Pick<UiViewSpec, "data"> }>;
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

/** The `ui.data.query` method, for a daemon whose `agent-ui` flag is on. */
export function uiDataMethods(options: UiDataMethodsOptions): MethodTable {
  const now = options.now ?? (() => new Date());
  return {
    [UI_DATA_QUERY_METHOD]: {
      params: UiDataQueryParamsSchema,
      handle: async (params: z.infer<typeof UiDataQueryParamsSchema>, invocation): Promise<UiDataQueryResult> => {
        // The first boundary a second time, below the guard: never for the coordinator's gateway.
        if (principalOf(invocation)?.meta.transport === "coordinator") throw authForbidden();
        const viewer = options.access.viewer(invocation);
        const refused = options.limiter.take(viewer.principalId);
        if (refused)
          throw new OrreryError("UI_RATE_LIMITED", "Too many view data requests; try again shortly", {
            retryable: true,
            retryAfterMs: refused.retryAfterMs,
            limit: UI_DATA_LIMITS.callsPerMinute,
          });
        const stored = await options.views.validated(
          { viewId: params.viewId, revision: params.revision },
          viewer.actor,
        );
        viewer.recheck(UI_DATA_QUERY_METHOD);
        const at = now();
        const bindings = await resolveUiBindings({
          data: stored.spec.data,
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
