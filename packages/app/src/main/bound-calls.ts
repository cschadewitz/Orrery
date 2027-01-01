/**
 * Calls bound to the connection they were shown under: the dispatch-boundary half of the fence a
 * surface keeps with `renderer/src/chrome/use-connection-scope.ts`. `ui-binding.ts` says why each
 * half is there; this is the mechanism, shared by it, `evals-binding.ts` and `memory-binding.ts`. One
 * copy, so what "bound" means cannot differ between them.
 *
 * - `read` refuses a call whose `expected` is not the connection of the moment before any client is
 *   selected, answers with the `binding` it ran under, and refuses an answer the connection moved
 *   during, whether the daemon answered or refused: what a refusal says is the last connection's too.
 * - `act` refuses a call whose `binding` is not the current one before any client is touched.
 *
 * Neither field is sent to the daemon: its params are strict.
 */
import type { UiAct, UiBound, UiRead } from "../bridge.js";
import { DaemonClientError } from "../client/daemon-client.js";
import type { DaemonIdentity } from "../daemon-connection.js";
import { uiConnectionBinding } from "../ui-connection-binding.js";

/** The error code a call from another connection or grant is refused with. App-local; never sent by a daemon. */
export const CONNECTION_STALE = "CONNECTION_STALE";

/** What the binding is made of, read at call time. */
export interface ConnectionFacts {
  epoch: number;
  /** Undefined after an authentication refusal, until a fresh hello grants a new one. */
  authority: number | undefined;
  identity?: DaemonIdentity;
}

export interface BoundCallsDeps<C> {
  connection: () => ConnectionFacts;
  /** The client of the moment; called only once the binding has been read. */
  client: () => C;
}

function stale(): DaemonClientError {
  return new DaemonClientError({
    code: CONNECTION_STALE,
    message:
      "The connection changed since this was shown. Nothing was changed; look again and repeat it if it still applies.",
  });
}

export function boundCalls<C>(deps: BoundCallsDeps<C>) {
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

  const read =
    <P extends object, R extends object>(run: (client: C, params: P) => Promise<R>) =>
    async (params: UiRead<P>): Promise<UiBound<R>> => {
      const { expected, ...rest } = params ?? ({} as UiRead<P>);
      const binding = current();
      // The screen that asked is drawn for another daemon or grant, or named none: not read at all.
      if (binding === undefined || typeof expected !== "string" || expected !== binding) throw stale();
      // Settled across a switch or a new grant: not this connection's to show.
      const result = await settledOn(binding, stale, () => run(deps.client(), rest as unknown as P));
      return { ...result, binding };
    };

  /** Check the expected binding, then take the client in the same turn: nothing can switch between. */
  const checked = (expected: unknown): C => {
    const now = current();
    if (typeof expected !== "string" || now === undefined || expected !== now) throw stale();
    return deps.client();
  };

  const act =
    <P extends object, R>(run: (client: C, params: P) => Promise<R>) =>
    async (params: UiAct<P>): Promise<R> => {
      const { binding, ...rest } = params ?? ({} as UiAct<P>);
      return run(checked(binding), rest as unknown as P);
    };

  return { current, read, act, checked, settledOn };
}
