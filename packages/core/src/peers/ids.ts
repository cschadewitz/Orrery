/**
 * Peer collaboration ids (ADR 0013, experimental flag `peer-collaboration`, #1853): the schemas
 * that tell a scope, participant, message, claim or capability token id from any other string.
 *
 * Every id is the prefix, an underscore and 26 Crockford base32 characters, as `newId` and
 * `keyedId` (ids.ts) make them. Holding an id grants nothing: every operation checks authority
 * again (ADR 0013, "Authorization").
 *
 * Node-free: re-exported by `@orrery/core/schemas`, so the protocol can build on it.
 */
import { z } from "zod";

const CROCKFORD_26 = "[0-9A-HJKMNP-TV-Z]{26}";

const prefixed = (prefix: string, what: string) =>
  z
    .string()
    .regex(new RegExp(`^${prefix}_${CROCKFORD_26}$`), `must be a ${what} id (${prefix}_ and 26 base32 characters)`);

/** A collaboration scope: for the `run` kind, one root run and every run under it. Opaque. */
export const PeerScopeIdSchema = prefixed("psc", "peer scope");
/** A participant's address: stable for one step visit across retries and replaced sessions. */
export const PeerParticipantIdSchema = prefixed("ppt", "peer participant");
/** One message, the same for every recipient and every redelivery. */
export const PeerMessageIdSchema = prefixed("msg", "peer message");
/** One claim of a batch of deliveries by one recipient generation. */
export const PeerClaimIdSchema = prefixed("pcl", "peer claim");
/** One participant capability token (the stdio shim's, #1855). Names the token, never its secret. */
export const PeerTokenIdSchema = prefixed("ptk", "peer capability token");

export type PeerScopeId = z.infer<typeof PeerScopeIdSchema>;
export type PeerParticipantId = z.infer<typeof PeerParticipantIdSchema>;
export type PeerMessageId = z.infer<typeof PeerMessageIdSchema>;
export type PeerClaimId = z.infer<typeof PeerClaimIdSchema>;
export type PeerTokenId = z.infer<typeof PeerTokenIdSchema>;

/**
 * A collaboration group's name, as the configuration declares it (`collaboration.groups`) and a
 * workflow node selects it. Lower-case words joined by hyphens, like an agent id.
 */
export const PeerGroupNameSchema = z
  .string()
  .regex(/^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/, "must be lower-case words joined by hyphens")
  .max(64);
export type PeerGroupName = z.infer<typeof PeerGroupNameSchema>;
