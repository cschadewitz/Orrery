/**
 * The one time format of the peer contract (ADR 0013): every time in the mailbox journal, the
 * envelope, a delivery, a participant and a capability token's claims is an ISO 8601 date-time
 * with an explicit offset (`2026-12-10T21:09:22.000Z`), as `Date.prototype.toISOString` writes it.
 * A stored journal is replay input, so a time the reducer compares is checked here, not trusted.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";

export const PeerTimeSchema = z.string().datetime({ offset: true });
export type PeerTime = z.infer<typeof PeerTimeSchema>;
