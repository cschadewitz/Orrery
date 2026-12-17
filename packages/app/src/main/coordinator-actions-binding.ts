/**
 * The connection an approval card was read on, and the refusal of a decision made on another
 * (#1886, review of #2137; incubating flag `coordinator`, protocol 2.85's action gate).
 *
 * A card binds the exact arguments by `argsDigest`, but a digest and an action id say nothing
 * about which daemon or which grant showed the card: two daemons can hold an action with the same
 * id and the same digest. So `coordinator.actions.list` returns, beside the actions, the binding it
 * was read under: the target epoch, the app's grant on that daemon (#882) and the daemon's verified
 * identity. The renderer keeps it with every action it draws and sends it back with Approve and
 * with Deny. The main process compares it with the connection of the moment **before it selects a
 * client**, and refuses a decision whose target or grant has moved, so it never reaches whatever
 * daemon happens to be focused when the IPC arrives.
 *
 * Fail closed: no grant (an authentication refusal not yet answered by a new hello), a missing or
 * malformed binding, or any field that differs is a refusal, `COORDINATOR_INVALID` with reason
 * `binding-changed`, and nothing is sent. A list read whose binding moved while it was in flight is
 * refused the same way, so its actions are never drawn under the new one.
 *
 * **A read names the connection its view is on.** The renderer learns of a switch by a pushed
 * update, so for a moment the main process can be on the new connection while the renderer still
 * draws the old one. A list started in that interval would otherwise be read on the new daemon and
 * drawn under the old view. So `coordinator.actions.list` carries `expected`, the binding of the
 * view that asked, and is refused before a client is selected unless it is exactly the connection
 * of the moment; the renderer also compares the answer's binding with the one it expected.
 */
import type {
  CoordinatorActionsDecideParams,
  CoordinatorActionsDecideResult,
  CoordinatorActionsListParams,
  CoordinatorActionsListResult,
  ProtocolError,
} from "@orrery/protocol";
import type { CoordinatorActionsBinding } from "../bridge.js";

/** What the binding is read from: the connection of the moment, read at call time. */
export interface BindingSource {
  /** The target epoch (`workspace.connectionTarget.epoch`). */
  epoch(): number;
  /** The app's grant on that daemon (`connection.authority`): undefined while refused. */
  grant(): number | undefined;
  /** The daemon's verified identity, when its hello carried one. */
  identity(): { workspaceId: string; instanceId: string } | undefined;
}

/** The client calls this module makes; `client()` is read only after the binding is checked. */
export interface ActionsClient {
  coordinatorActionsList(params: Partial<CoordinatorActionsListParams>): Promise<CoordinatorActionsListResult>;
  coordinatorActionsDecide(params: CoordinatorActionsDecideParams): Promise<CoordinatorActionsDecideResult>;
}

/** A refusal the bridge answers with, as a daemon's would be (see `handle` in `index.ts`). */
export class BindingRefusal extends Error {
  readonly error: ProtocolError;
  constructor(message: string) {
    super(message);
    this.error = { code: "COORDINATOR_INVALID", message, details: { reason: "binding-changed" } };
  }
}

/** The binding of the moment, or undefined when there is no grant to bind to. */
export function currentBinding(source: BindingSource): CoordinatorActionsBinding | undefined {
  const grant = source.grant();
  if (grant === undefined) return undefined;
  const identity = source.identity();
  return {
    epoch: source.epoch(),
    grant,
    ...(identity ? { workspaceId: identity.workspaceId, instanceId: identity.instanceId } : {}),
  };
}

/** Exactly the same connection: every field present on one is present and equal on the other. */
export function sameBinding(a: CoordinatorActionsBinding, b: CoordinatorActionsBinding): boolean {
  return a.epoch === b.epoch && a.grant === b.grant && a.workspaceId === b.workspaceId && a.instanceId === b.instanceId;
}

/** A binding as the renderer sent it: anything not exactly this shape is no binding. */
export function parseBinding(value: unknown): CoordinatorActionsBinding | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined;
  const v = value as Record<string, unknown>;
  const keys = Object.keys(v);
  if (keys.some((k) => k !== "epoch" && k !== "grant" && k !== "workspaceId" && k !== "instanceId")) return undefined;
  if (!Number.isSafeInteger(v["epoch"]) || !Number.isSafeInteger(v["grant"])) return undefined;
  if ("workspaceId" in v !== "instanceId" in v) return undefined;
  if ("workspaceId" in v && (typeof v["workspaceId"] !== "string" || typeof v["instanceId"] !== "string"))
    return undefined;
  return {
    epoch: v["epoch"] as number,
    grant: v["grant"] as number,
    ...("workspaceId" in v ? { workspaceId: v["workspaceId"] as string, instanceId: v["instanceId"] as string } : {}),
  };
}

const NO_GRANT = "The app has no current grant on this daemon; read the actions again after it reconnects";
const MOVED = "This card was read from another daemon or under another grant; read the actions again";

const ELSEWHERE =
  "This view was drawn for another daemon or another grant than the app is on now; read the actions again";

/**
 * Read the pending actions, with the binding they were read under. The binding is taken before the
 * client is selected, must be exactly the `expected` binding of the view that asked (fail closed:
 * a missing or malformed one is refused too), and is checked again when the answer arrives.
 * `expected` is not sent to the daemon (its params are strict).
 */
export async function listBound(
  source: BindingSource,
  client: () => ActionsClient,
  params: Partial<CoordinatorActionsListParams> & { expected?: unknown },
): Promise<CoordinatorActionsListResult & { binding: CoordinatorActionsBinding }> {
  const binding = currentBinding(source);
  if (binding === undefined) throw new BindingRefusal(NO_GRANT);
  const expected = parseBinding(params?.expected);
  if (expected === undefined || !sameBinding(expected, binding)) throw new BindingRefusal(ELSEWHERE);
  const { expected: _expected, ...list } = params;
  const result = await client().coordinatorActionsList(list);
  const now = currentBinding(source);
  if (now === undefined || !sameBinding(binding, now)) throw new BindingRefusal(MOVED);
  return { ...result, binding };
}

/**
 * Decide one action, only on the connection the card was read on. The binding is checked before
 * `client()` is read, and is not sent to the daemon (its params are strict).
 */
export async function decideBound(
  source: BindingSource,
  client: () => ActionsClient,
  params: CoordinatorActionsDecideParams & { binding?: unknown },
): Promise<CoordinatorActionsDecideResult> {
  const sent = parseBinding(params?.binding);
  const now = currentBinding(source);
  if (sent === undefined || now === undefined || !sameBinding(sent, now)) throw new BindingRefusal(MOVED);
  const { binding: _binding, ...decision } = params;
  return client().coordinatorActionsDecide(decision);
}
