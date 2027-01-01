/**
 * Feedback-trigger acts bound to the connection they were shown under (#1852, experimental flag
 * `feedback-triggers`), the pattern of the hooks acts (#1946).
 *
 * `triggers.list` answers with an opaque `binding`: the connection target's epoch, the app's
 * grant on that daemon (`ConnectionMachine.authority`, #882) and the daemon's identity, as they
 * were both before and after the read. `triggers.setEnabled` (pause, resume, pause-and-cancel)
 * and `triggers.settleEffect` carry the binding of the read its row came from, and is refused here, before any daemon
 * client is touched, unless that binding is still the current one. A switch to another daemon, or
 * a new grant on the same daemon, therefore makes an act from an older screen fail rather than
 * land on whichever daemon is current. The binding's `revision` protects the row's version; this
 * protects the destination and the credential it was reviewed under. The renderer also drops late
 * replies (`use-triggers.ts`); this is the dispatch-boundary half, so a stale act is refused even
 * if a renderer sends one. Detail reads (`triggers.get`, `intake.list`, `intake.get`) carry the list's binding the same way and
 * are checked again on the reply, so a detail is only ever combined with a list from the same
 * connection.
 */
import type {
  IntakeGetParams,
  IntakeGetResult,
  IntakeListParams,
  IntakeListResult,
  TriggersGetParams,
  TriggersGetResult,
  TriggersListParams,
  TriggersListResult,
  TriggersSetEnabledParams,
  TriggersSetEnabledResult,
  TriggersSettleEffectParams,
  TriggersSettleEffectResult,
} from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { TriggersBound } from "../bridge.js";
import type { DaemonIdentity } from "../daemon-connection.js";

/** The error code an act from another connection or grant is refused with. App-local; never sent by a daemon. */
export const TRIGGERS_BINDING_STALE = "CONNECTION_STALE";

/** What the binding is made of, read at call time. */
export interface TriggersConnectionFacts {
  epoch: number;
  /** Undefined after an authentication refusal, until a fresh hello grants a new one. */
  authority: number | undefined;
  identity?: DaemonIdentity;
}

export type TriggersClient = Pick<
  DaemonClient,
  "triggersList" | "triggersGet" | "triggersSetEnabled" | "triggersSettleEffect" | "intakeList" | "intakeGet"
>;

export interface TriggersBindingDeps {
  connection: () => TriggersConnectionFacts;
  /** The client of the moment; called only once the binding has been checked. */
  client: () => TriggersClient;
}

function stale(): DaemonClientError {
  return new DaemonClientError({
    code: TRIGGERS_BINDING_STALE,
    message: "The connection changed since this was shown. Reload triggers and try again.",
  });
}

export function triggersBindingHandlers(deps: TriggersBindingDeps) {
  /** Opaque to the renderer: compared for equality, never parsed. Undefined without a grant. */
  const current = (): string | undefined => {
    const { epoch, authority, identity } = deps.connection();
    if (authority === undefined) return undefined;
    return JSON.stringify([epoch, authority, identity?.workspaceId ?? null, identity?.instanceId ?? null]);
  };

  /** Check the expected binding, then take the client in the same turn: nothing can switch between. */
  const checked = (expected: unknown): TriggersClient => {
    const now = current();
    if (typeof expected !== "string" || now === undefined || expected !== now) throw stale();
    return deps.client();
  };

  /** A read beside a list: checked against the list's binding before dispatch and again on the reply. */
  const readUnder = async <P extends object, R>(
    params: TriggersBound<P>,
    read: (client: TriggersClient, params: Omit<TriggersBound<P>, "binding">) => Promise<R>,
  ): Promise<R> => {
    const { binding, ...rest } = params ?? ({} as TriggersBound<P>);
    const result = await read(checked(binding), rest);
    if (current() !== binding) throw stale();
    return result;
  };

  return {
    current,
    list: async (params: TriggersListParams = {}): Promise<TriggersListResult & { binding: string }> => {
      const binding = current();
      if (binding === undefined) throw stale();
      const result = await deps.client().triggersList(params);
      // Answered across a switch or a new grant: not this connection's to show.
      if (current() !== binding) throw stale();
      return { ...result, binding };
    },
    /**
     * A detail read beside a list: it carries the list's binding, is refused before any client is
     * chosen unless that is current, and its reply is refused if the connection moved while it ran,
     * so a detail from another daemon or grant is never shown with the old list.
     */
    get: (params: TriggersBound<TriggersGetParams>): Promise<TriggersGetResult> =>
      readUnder(params, (client, rest) => client.triggersGet(rest)),
    /** The feedback one binding's source saw, and one observation: bound as `get` is. */
    intakeList: (params: TriggersBound<IntakeListParams>): Promise<IntakeListResult> =>
      readUnder(params, (client, rest) => client.intakeList(rest)),
    intakeGet: (params: TriggersBound<IntakeGetParams>): Promise<IntakeGetResult> =>
      readUnder(params, (client, rest) => client.intakeGet(rest)),
    setEnabled: async (params: TriggersBound<TriggersSetEnabledParams>): Promise<TriggersSetEnabledResult> => {
      // Strip the binding: the daemon's strict schema knows nothing of it.
      const { binding, ...rest } = params ?? ({} as TriggersBound<TriggersSetEnabledParams>);
      return checked(binding).triggersSetEnabled(rest);
    },
    settleEffect: async (params: TriggersBound<TriggersSettleEffectParams>): Promise<TriggersSettleEffectResult> => {
      const { binding, ...rest } = params ?? ({} as TriggersBound<TriggersSettleEffectParams>);
      return checked(binding).triggersSettleEffect(rest);
    },
  };
}
