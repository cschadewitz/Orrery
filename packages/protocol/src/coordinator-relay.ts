/**
 * The app relay (#1903, protocol 2.90; incubating flag `coordinator`): how a coordinator on another
 * daemon reaches the desktop app's bundled daemon, which no daemon can dial (it listens on loopback
 * only, on a port chosen at start, and is gone when the app quits). The app already holds an
 * authenticated connection to both daemons, so it carries the calls: they come down the app's own
 * socket to the coordinator's daemon, and the app's main process forwards them to its bundled daemon.
 * No listener is added anywhere and no credential leaves the computer.
 *
 * Three names, all on the coordinator's daemon, all under `coordinator.use`, all the socket's own
 * (like `subscribe`: a relay lives exactly as long as the connection that offered it, and `/rpc`
 * refuses them `NOT_SUPPORTED`):
 *
 * - `coordinator.relay.offer` (a request from the app): `{ target, name }` offers this connection as
 *   the relay to the bundled daemon that serves `target`; `{ withdraw: true }` takes this connection's
 *   relay back. The relay belongs to the principal whose credential made the offer, and only that
 *   person's coordinator threads may use it, as a dialled link belongs to whoever enrolled it (#1899).
 *   The answer names the relay's id, a linked-daemon id (`app-` and the first twelve hex digits of the
 *   bundled workspace id), and the principal the bundled daemon must have issued the relay's
 *   credential to (`coordinator-<this daemon's workspace id>`).
 * - `coordinator.relay.call` (a notification to the app, on the offering connection only): one call the
 *   coordinator makes on the bundled daemon: `{ relay, call, method, params }`. Only a method in
 *   `COORDINATOR_RELAY_METHODS` is ever sent; the app refuses any other method and checks its own
 *   switch, allowlist and approvals before it forwards anything.
 * - `coordinator.relay.result` (a request from the app, on the same connection): the bundled daemon's
 *   answer to one call, `{ relay, call, outcome: "ok", result }` or `{ ..., outcome: "error", error }`.
 *   Answered `{ accepted }`: false for a call this connection was not sent, already answered or no
 *   longer waited for.
 *
 * What the coordinator's daemon checks, so the relay never widens what a dialled link may do:
 *
 * - It treats the relay exactly as a linked daemon: before each call it checks the relay is still the
 *   one offered, the offering credential is still good and still holds `coordinator.use`, and the
 *   thread's owner is the person who offered it; nothing is sent otherwise. Every relayed session asks
 *   `hello` and `operator.discover` through the relay first, and both must name the offered store, the
 *   principal above, and exactly the `coordinator` preset's reads: the app carries only a coordinator
 *   credential the bundled daemon issued, never the person's own, and anything broader is refused.
 * - Fail closed and honest: a call with no answer in time, or a relay that closes, is lost (the
 *   coordinator says so, and a change sent is recorded `unknown`); a refusal is reported in this
 *   daemon's words with at most the bundled daemon's error code; what it answered is data.
 *
 * Off unless the person turns it on: the app offers a relay only for a remote whose switch is on, and
 * withdraws it (and refuses every call) when it is turned off. Quitting the app closes its connection,
 * which ends the relay: the bundled daemon is then unreachable, never "empty".
 *
 * A daemon without the relay (before 2.90, or with the flag off) lists none of the three methods in
 * `hello.methods`; a client looks there, never at the minor.
 */
import { z } from "zod";
import { ProtocolErrorSchema } from "./errors.js";
import { OperatorTargetSchema } from "./operator-reads.js";

export const COORDINATOR_RELAY_OFFER_METHOD = "coordinator.relay.offer";
export const COORDINATOR_RELAY_RESULT_METHOD = "coordinator.relay.result";
/** The notification that carries one call down the offering connection. */
export const COORDINATOR_RELAY_CALL = "coordinator.relay.call";

/**
 * The only methods a relay ever carries: the handshake (`hello`, `operator.discover`) and the read
 * methods behind the coordinator's read tools. Both ends hold this list: the coordinator's daemon never
 * sends another, and the app refuses another whatever it is sent. No method that changes anything is
 * here; the relay's credential is read-only on the bundled daemon too.
 */
export const COORDINATOR_RELAY_METHODS = [
  "hello",
  "operator.discover",
  "operator.page",
  "operator.artifact",
  "operator.liveSession",
  "operator.continuation",
  "runs.dryRunReport",
] as const;
export type CoordinatorRelayMethod = (typeof COORDINATOR_RELAY_METHODS)[number];

/** Whether `method` is one a relay carries. */
export function relayCarries(method: string): method is CoordinatorRelayMethod {
  return (COORDINATOR_RELAY_METHODS as readonly string[]).includes(method);
}

/** The most relays one principal may have offered at once on a daemon. */
export const COORDINATOR_RELAYS_PER_PRINCIPAL = 4;
/** The most calls one relay has waiting for a result at once. */
export const COORDINATOR_RELAY_PENDING_MAX = 16;

/** A relay's id: `app-` and the first twelve hex digits of the bundled daemon's workspace id. */
export const COORDINATOR_RELAY_ID = /^app-[0-9a-f]{12}$/;

/** The linked-daemon id of the relay to the bundled daemon serving `workspaceId`. */
export function relayIdFor(workspaceId: string): string {
  return `app-${workspaceId.replaceAll("-", "").toLowerCase().slice(0, 12)}`;
}

/**
 * What the app calls its computer, as the coordinator shows it beside the relay. Plain words only:
 * it reaches the model as a label, so nothing that could read as markup or an instruction's syntax.
 */
export const CoordinatorRelayNameSchema = z
  .string()
  .min(1)
  .max(64)
  .regex(/^[A-Za-z0-9][A-Za-z0-9 ._-]*$/);

export const CoordinatorRelayOfferParamsSchema = z.union([
  z.strictObject({
    /** The store the bundled daemon serves, from its `hello` identity on the app's own connection. */
    target: OperatorTargetSchema,
    /** This computer's name, as the app shows it. */
    name: CoordinatorRelayNameSchema,
  }),
  z.strictObject({ withdraw: z.literal(true) }),
]);
export type CoordinatorRelayOfferParams = z.infer<typeof CoordinatorRelayOfferParamsSchema>;

export const CoordinatorRelayOfferResultSchema = z.object({
  /** The relay now offered on this connection, or null after a withdrawal. */
  relay: z
    .object({
      /** Its linked-daemon id, as the coordinator's tools name it. */
      daemon: z.string().regex(COORDINATOR_RELAY_ID),
      /** The principal the relay's credential on the bundled daemon must be issued to. */
      principalId: z.string().min(1).max(200),
    })
    .nullable(),
});
export type CoordinatorRelayOfferResult = z.infer<typeof CoordinatorRelayOfferResultSchema>;

export const CoordinatorRelayCallParamsSchema = z.strictObject({
  relay: z.string().regex(COORDINATOR_RELAY_ID),
  call: z.uuid(),
  method: z.enum(COORDINATOR_RELAY_METHODS),
  params: z.unknown(),
});
export type CoordinatorRelayCallParams = z.infer<typeof CoordinatorRelayCallParamsSchema>;

export const CoordinatorRelayResultParamsSchema = z.discriminatedUnion("outcome", [
  z.strictObject({
    relay: z.string().regex(COORDINATOR_RELAY_ID),
    call: z.uuid(),
    outcome: z.literal("ok"),
    result: z.unknown(),
  }),
  z.strictObject({
    relay: z.string().regex(COORDINATOR_RELAY_ID),
    call: z.uuid(),
    outcome: z.literal("error"),
    error: ProtocolErrorSchema,
  }),
]);
export type CoordinatorRelayResultParams = z.infer<typeof CoordinatorRelayResultParamsSchema>;

export const CoordinatorRelayResultResultSchema = z.object({ accepted: z.boolean() });
export type CoordinatorRelayResultResult = z.infer<typeof CoordinatorRelayResultResultSchema>;
