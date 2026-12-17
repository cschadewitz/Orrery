/**
 * Hooks acts bound to the connection they were shown under (#1946).
 *
 * `hooks.list` answers with an opaque `binding`: the connection target's epoch, the app's grant
 * on that daemon (`ConnectionMachine.authority`, #882) and the daemon's identity, as they were
 * both before and after the read. Trust, Revoke and Retry carry the binding of the read their
 * row or review came from, and each is refused here, before any daemon client is touched, unless
 * that binding is still the current one. A switch to another daemon, or a new grant on the same
 * daemon, therefore makes an action from an older screen fail rather than land on whichever
 * daemon is current. The renderer also drops late replies (`use-hooks.ts`); this is the
 * dispatch-boundary half, so a stale act is refused even if a renderer sends one.
 */
import type {
  HooksDeliveriesRetryParams,
  HooksDeliveriesRetryResult,
  HooksListParams,
  HooksListResult,
  HooksRevokeParams,
  HooksRevokeResult,
  HooksTrustParams,
  HooksTrustResult,
} from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { HooksBound as Bound } from "../bridge.js";
import type { DaemonIdentity } from "../daemon-connection.js";

/** The error code an act from another connection or grant is refused with. App-local; never sent by a daemon. */
export const HOOKS_BINDING_STALE = "CONNECTION_STALE";

/** What the binding is made of, read at call time. */
export interface HooksConnectionFacts {
  epoch: number;
  /** Undefined after an authentication refusal, until a fresh hello grants a new one. */
  authority: number | undefined;
  identity?: DaemonIdentity;
}

export type HooksClient = Pick<DaemonClient, "hooksList" | "hooksTrust" | "hooksRevoke" | "hooksRetryDelivery">;

export interface HooksBindingDeps {
  connection: () => HooksConnectionFacts;
  /** The client of the moment; called only once the binding has been checked. */
  client: () => HooksClient;
}

function stale(): DaemonClientError {
  return new DaemonClientError({
    code: HOOKS_BINDING_STALE,
    message: "The connection changed since this was shown. Reload hooks and try again.",
  });
}

export function hooksBindingHandlers(deps: HooksBindingDeps) {
  /** Opaque to the renderer: compared for equality, never parsed. Undefined without a grant. */
  const current = (): string | undefined => {
    const { epoch, authority, identity } = deps.connection();
    if (authority === undefined) return undefined;
    return JSON.stringify([epoch, authority, identity?.workspaceId ?? null, identity?.instanceId ?? null]);
  };

  /** Check the expected binding, then take the client in the same turn: nothing can switch between. */
  const checked = (expected: unknown): HooksClient => {
    const now = current();
    if (typeof expected !== "string" || now === undefined || expected !== now) throw stale();
    return deps.client();
  };

  /** Strip the binding: the daemon's strict schemas know nothing of it. */
  const split = <P extends object>(params: Bound<P>): { binding: unknown; rest: P } => {
    const { binding, ...rest } = params ?? {};
    return { binding, rest: rest as unknown as P };
  };

  return {
    current,
    list: async (params: HooksListParams = {}): Promise<HooksListResult & { binding: string }> => {
      const binding = current();
      if (binding === undefined) throw stale();
      const result = await deps.client().hooksList(params);
      // Answered across a switch or a new grant: not this connection's to show.
      if (current() !== binding) throw stale();
      return { ...result, binding };
    },
    trust: async (params: Bound<HooksTrustParams>): Promise<HooksTrustResult> => {
      const { binding, rest } = split(params);
      return checked(binding).hooksTrust(rest);
    },
    revoke: async (params: Bound<HooksRevokeParams>): Promise<HooksRevokeResult> => {
      const { binding, rest } = split(params);
      return checked(binding).hooksRevoke(rest);
    },
    retryDelivery: async (params: Bound<HooksDeliveriesRetryParams>): Promise<HooksDeliveriesRetryResult> => {
      const { binding, rest } = split(params);
      return checked(binding).hooksRetryDelivery(rest);
    },
  };
}
