/**
 * The typed refusals of peer collaboration (ADR 0013). Every refusal from the reducer, the mailbox
 * service, the peer tools and the daemon's peer methods is an `OrreryError` with one of these
 * codes, so a caller branches on the code and never on the message.
 *
 * Two rules hold for every code:
 * - **Hidden equals missing.** A participant or message the caller may not see is
 *   `PEER_NOT_FOUND`, exactly as one that does not exist: same code, same message, same details.
 * - **A limit is named.** `PEER_LIMIT` carries `details.limit`, a `PeerLimitName` (limits.ts).
 *
 * The codes join `OrreryErrorCode` (errors.ts). On the wire they arrive with the peer methods'
 * protocol minor (#377); until then nothing outside the branch raises them.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";

export const PEER_ERROR_CODES = [
  /** The `peer-collaboration` flag is off, or the store cannot keep a mailbox durably (`mailbox.durable`). */
  "PEER_UNAVAILABLE",
  /** The caller has no current grant: the run owner's `peers.use`, or the node's `collaboration.can`. */
  "PEER_FORBIDDEN",
  /** No such participant or message, or one the caller may not see. Indistinguishable on purpose. */
  "PEER_NOT_FOUND",
  /** A stale generation or claim id: an old attempt may not claim, confirm, acknowledge or cancel. */
  "PEER_STALE",
  /** The participant is closed. A closed participant never reopens. */
  "PEER_CLOSED",
  /** A bound was reached. `details.limit` names it. */
  "PEER_LIMIT",
  /**
   * The idempotency key is still held. Nothing was replaced. `details.messageId` names the message
   * it admitted, and `details.sameContent` says which case this is: `false`, the key was used for
   * different content (the agent is told so); `true`, it already admitted this content, and the
   * service answers with that message as a replay rather than an error.
   */
  "PEER_IDEMPOTENCY_CONFLICT",
  /** The message is no longer in a state that allows this, such as cancel after receipt. `details.state`. */
  "PEER_STATE",
  /** A reserved kind (principal binding, workspace scope, pull delivery) or an unsupported route. */
  "PEER_UNSUPPORTED",
  /** A journal event does not apply to the state it follows, or input is malformed. Nothing was written. */
  "PEER_INVALID",
  /** A participant capability token is unknown, expired, revoked, out of its scope or of an old generation. */
  "PEER_TOKEN_INVALID",
] as const;

export const PeerErrorCodeSchema = z.enum(PEER_ERROR_CODES);
export type PeerErrorCode = (typeof PEER_ERROR_CODES)[number];

export function isPeerErrorCode(code: string): code is PeerErrorCode {
  return (PEER_ERROR_CODES as readonly string[]).includes(code);
}
