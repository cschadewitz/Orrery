/**
 * Agent-designed views bound to the connection they were shown under (#1970, #1971, #1972,
 * incubating flag `agent-ui`): the dispatch-boundary half of the fence the renderer keeps
 * (`renderer/src/agent-ui/use-view-data.ts`, `renderer/src/views/use-views.ts`,
 * `renderer/src/views/use-view-feedback.ts`), in the pattern of the feedback-trigger acts.
 *
 * A read answers with an opaque `binding`: the connection target's epoch, the app's grant on
 * that daemon (`ConnectionMachine.authority`, #882) and the daemon's identity, as they were both
 * before the daemon was asked and after it answered. A read answered across a switch to another
 * daemon, or across a new grant on the same one, is refused here as stale: what one daemon or one
 * credential may read is never handed to a window that is now on another. Without a grant
 * nothing is read at all.
 *
 * A person's choice about a view (use a revision or keep a draft, pin, unpin, rename, delete)
 * carries the binding of the read its row, and its confirmation, were shown from. It is refused
 * here, before any daemon client is touched, unless that binding is still the current one. A
 * switch to another daemon, or a new grant on the same daemon, therefore makes a choice from an
 * older screen fail rather than land on whichever daemon is current: neither the daemon it was
 * shown under nor the one in front now is written to. A comment and a resolve are the same: a
 * comment carries the binding its draft was begun under, a resolve the binding of the read that
 * showed the comment.
 *
 * The renderer also drops late replies and hides what another scope read; this is so that a
 * stale answer or a stale act is refused even if a renderer would have drawn or sent it.
 */
import type {
  UiDataQueryParams,
  UiDataQueryResult,
  UiFeedbackAddParams,
  UiFeedbackListParams,
  UiFeedbackListResult,
  UiFeedbackResolveParams,
  UiFeedbackResult,
  UiViewResult,
  UiViewsActivateParams,
  UiViewsDeleteParams,
  UiViewsDeleteResult,
  UiViewsGetParams,
  UiViewsGetResult,
  UiViewsListParams,
  UiViewsListResult,
  UiViewsPinParams,
  UiViewsRenameParams,
} from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { UiAct, UiBound } from "../bridge.js";
import type { DaemonIdentity } from "../daemon-connection.js";

/** The error code a call from another connection or grant is refused with. App-local; never sent by a daemon. */
export const UI_BINDING_STALE = "CONNECTION_STALE";

/** What the binding is made of, read at call time. */
export interface UiConnectionFacts {
  epoch: number;
  /** Undefined after an authentication refusal, until a fresh hello grants a new one. */
  authority: number | undefined;
  identity?: DaemonIdentity;
}

export type UiClient = Pick<
  DaemonClient,
  | "uiDataQuery"
  | "uiViewsList"
  | "uiViewsGet"
  | "uiViewsActivate"
  | "uiViewsPin"
  | "uiViewsUnpin"
  | "uiViewsRename"
  | "uiViewsDelete"
  | "uiFeedbackList"
  | "uiFeedbackAdd"
  | "uiFeedbackResolve"
>;

export interface UiBindingDeps {
  connection: () => UiConnectionFacts;
  /** The client of the moment; called only once the binding has been read. */
  client: () => UiClient;
}

function stale(): DaemonClientError {
  return new DaemonClientError({
    code: UI_BINDING_STALE,
    message:
      "The connection changed since this was shown. Nothing was changed; look again and repeat it if it still applies.",
  });
}

export function uiBindingHandlers(deps: UiBindingDeps) {
  /** Opaque to the renderer: compared for equality, never parsed. Undefined without a grant. */
  const current = (): string | undefined => {
    const { epoch, authority, identity } = deps.connection();
    if (authority === undefined) return undefined;
    return JSON.stringify([epoch, authority, identity?.workspaceId ?? null, identity?.instanceId ?? null]);
  };

  /** A read, answered with the binding it ran under, or refused when the connection moved meanwhile. */
  const read = async <R extends object>(run: (client: UiClient) => Promise<R>): Promise<UiBound<R>> => {
    const binding = current();
    if (binding === undefined) throw stale();
    const result = await run(deps.client());
    // Answered across a switch or a new grant: not this connection's to show.
    if (current() !== binding) throw stale();
    return { ...result, binding };
  };

  /** Check the expected binding, then take the client in the same turn: nothing can switch between. */
  const checked = (expected: unknown): UiClient => {
    const now = current();
    if (typeof expected !== "string" || now === undefined || expected !== now) throw stale();
    return deps.client();
  };

  /**
   * A person's act: refused unless it carries the binding of the current connection. The binding
   * is stripped before the daemon sees the params: its strict schema knows nothing of it.
   */
  const act =
    <P extends object, R>(run: (client: UiClient, params: P) => Promise<R>) =>
    async (params: UiAct<P>): Promise<R> => {
      const { binding, ...rest } = params ?? ({} as UiAct<P>);
      return run(checked(binding), rest as unknown as P);
    };

  return {
    current,
    /** A stored revision's bindings, for this client's principal on this connection. */
    dataQuery: (params: UiDataQueryParams): Promise<UiBound<UiDataQueryResult>> =>
      read((client) => client.uiDataQuery(params)),
    /** The person's views, and one revision of one: each with the binding its acts send back. */
    viewsList: (params: UiViewsListParams = {}): Promise<UiBound<UiViewsListResult>> =>
      read((client) => client.uiViewsList(params)),
    viewsGet: (params: UiViewsGetParams): Promise<UiBound<UiViewsGetResult>> =>
      read((client) => client.uiViewsGet(params)),
    viewsActivate: act<UiViewsActivateParams, UiViewResult>((client, params) => client.uiViewsActivate(params)),
    viewsPin: act<UiViewsPinParams, UiViewResult>((client, params) => client.uiViewsPin(params)),
    viewsUnpin: act<UiViewsPinParams, UiViewResult>((client, params) => client.uiViewsUnpin(params)),
    viewsRename: act<UiViewsRenameParams, UiViewResult>((client, params) => client.uiViewsRename(params)),
    viewsDelete: act<UiViewsDeleteParams, UiViewsDeleteResult>((client, params) => client.uiViewsDelete(params)),
    /** The person's comments on one of their views, with the binding Resolve sends back. */
    feedbackList: (params: UiFeedbackListParams): Promise<UiBound<UiFeedbackListResult>> =>
      read((client) => client.uiFeedbackList(params)),
    feedbackAdd: act<UiFeedbackAddParams, UiFeedbackResult>((client, params) => client.uiFeedbackAdd(params)),
    feedbackResolve: act<UiFeedbackResolveParams, UiFeedbackResult>((client, params) =>
      client.uiFeedbackResolve(params),
    ),
  };
}
