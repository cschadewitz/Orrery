/**
 * Agent-designed views bound to the connection they were shown under (#1970, #1971, #1972,
 * incubating flag `agent-ui`): the dispatch-boundary half of the fence the renderer keeps
 * (`renderer/src/agent-ui/use-view-data.ts`, `renderer/src/views/use-views.ts`,
 * `renderer/src/views/use-view-feedback.ts`), in the pattern of the feedback-trigger acts.
 *
 * A read answers with an opaque `binding` (`../ui-connection-binding.ts`): the connection
 * target's epoch, the app's grant on that daemon (`ConnectionMachine.authority`, #882) and the
 * daemon's identity, as they were both before the daemon was asked and after it answered. A read
 * answered across a switch to another daemon, or across a new grant on the same one, is refused
 * here as stale: what one daemon or one credential may read is never handed to a window that is
 * now on another. Without a grant nothing is read at all.
 *
 * **A read names the connection its view is on.** The renderer learns of a switch, or of a new
 * grant, by a pushed update, so for a moment the main process can be on the new connection while
 * the window still draws the old one. A read started in that interval would otherwise be
 * answered by the new daemon, or under the new grant, and drawn under the old view. So every
 * read carries `expected`, the binding of the view that asked, and is refused before a client is
 * selected unless it is exactly the connection of the moment (fail closed: a missing or
 * malformed one is refused too). `expected` is not sent to the daemon: its params are strict.
 * The renderer also compares the answer's `binding` with the one it asked under.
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
 * **Ask the coordinator to revise** (#1974) is the same kind of act: a person's own message to the
 * coordinator thread a view belongs to, naming the view and its open comments as they were read
 * on this connection. It carries the binding of the revision on screen and is refused here unless
 * that is still the current connection, so a message composed from one daemon's view never lands
 * in a thread on another. It is `coordinator.send`, exactly as the panel's composer sends it.
 *
 * The renderer also drops late replies and hides what another scope read; this is so that a
 * stale answer or a stale act is refused even if a renderer would have drawn or sent it.
 */
import type {
  CoordinatorSendParams,
  CoordinatorSendResult,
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
import type { UiAct, UiBound, UiRead } from "../bridge.js";
import type { DaemonIdentity } from "../daemon-connection.js";
import { uiConnectionBinding } from "../ui-connection-binding.js";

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
  | "coordinatorSend"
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

/**
 * The fence itself, for any set of daemon calls: `ui.*` here, project memory's in
 * `./memory-binding.ts`. One copy, so what "bound" means cannot differ between them.
 */
export function boundCalls<C>(deps: { connection: () => UiConnectionFacts; client: () => C }) {
  /** Opaque to the renderer: compared for equality, never parsed. Undefined without a grant. */
  const current = (): string | undefined => {
    const { epoch, authority, identity } = deps.connection();
    return uiConnectionBinding(epoch, authority, identity);
  };

  /**
   * Runs a call sent under `binding`, and lets neither its answer nor its error through when the
   * connection has moved by the time it settles: `moved` is thrown in place of either.
   */
  const settledOn = async <R>(binding: string, moved: () => DaemonClientError, run: () => Promise<R>): Promise<R> => {
    let result: R;
    try {
      result = await run();
    } catch (e) {
      if (current() !== binding) throw moved();
      throw e;
    }
    if (current() !== binding) throw moved();
    return result;
  };

  /**
   * A read for the view that asked: refused before a client is selected unless `expected` is
   * the connection of the moment, answered with the binding it ran under, and refused when the
   * connection moved while the daemon was asked, whether the daemon answered or refused: what a
   * refusal says is the last connection's too. `expected` is stripped before the daemon sees
   * the params.
   */
  const read =
    <P extends object, R extends object>(run: (client: C, params: P) => Promise<R>) =>
    async (params: UiRead<P>): Promise<UiBound<R>> => {
      const { expected, ...rest } = params ?? ({} as UiRead<P>);
      const binding = current();
      // The view that asked is drawn for another daemon or grant, or named none: not read at all.
      if (binding === undefined || typeof expected !== "string" || expected !== binding) throw stale();
      const result = await settledOn(binding, stale, () => run(deps.client(), rest as unknown as P));
      return { ...result, binding };
    };

  /** Check the expected binding, then take the client in the same turn: nothing can switch between. */
  const checked = (expected: unknown): C => {
    const now = current();
    if (typeof expected !== "string" || now === undefined || expected !== now) throw stale();
    return deps.client();
  };

  /**
   * A person's act: refused unless it carries the binding of the current connection. The binding
   * is stripped before the daemon sees the params: its strict schema knows nothing of it.
   */
  const act =
    <P extends object, R>(run: (client: C, params: P) => Promise<R>) =>
    async (params: UiAct<P>): Promise<R> => {
      const { binding, ...rest } = params ?? ({} as UiAct<P>);
      return run(checked(binding), rest as unknown as P);
    };

  return { read, act, checked, settledOn, current };
}

export function uiBindingHandlers(deps: UiBindingDeps) {
  const { current, read, act } = boundCalls<UiClient>(deps);

  return {
    current,
    /** A stored revision's bindings, for this client's principal on this connection. */
    dataQuery: read<UiDataQueryParams, UiDataQueryResult>((client, params) => client.uiDataQuery(params)),
    /** The person's views, and one revision of one: each with the binding its acts send back. */
    viewsList: read<UiViewsListParams, UiViewsListResult>((client, params) => client.uiViewsList(params)),
    viewsGet: read<UiViewsGetParams, UiViewsGetResult>((client, params) => client.uiViewsGet(params)),
    viewsActivate: act<UiViewsActivateParams, UiViewResult>((client, params) => client.uiViewsActivate(params)),
    viewsPin: act<UiViewsPinParams, UiViewResult>((client, params) => client.uiViewsPin(params)),
    viewsUnpin: act<UiViewsPinParams, UiViewResult>((client, params) => client.uiViewsUnpin(params)),
    viewsRename: act<UiViewsRenameParams, UiViewResult>((client, params) => client.uiViewsRename(params)),
    viewsDelete: act<UiViewsDeleteParams, UiViewsDeleteResult>((client, params) => client.uiViewsDelete(params)),
    /** The person's comments on one of their views, with the binding Resolve sends back. */
    feedbackList: read<UiFeedbackListParams, UiFeedbackListResult>((client, params) => client.uiFeedbackList(params)),
    feedbackAdd: act<UiFeedbackAddParams, UiFeedbackResult>((client, params) => client.uiFeedbackAdd(params)),
    feedbackResolve: act<UiFeedbackResolveParams, UiFeedbackResult>((client, params) =>
      client.uiFeedbackResolve(params),
    ),
    /** The person's message to a view's coordinator thread (#1974), under the binding of the view it names. */
    coordinatorSend: act<CoordinatorSendParams, CoordinatorSendResult>((client, params) =>
      client.coordinatorSend(params),
    ),
  };
}
