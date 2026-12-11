/**
 * Linked daemons (#1882, protocol 2.84): the daemons a coordinator can read and act on, as the
 * `list_daemons` tool reports them. For now that is only the daemon answering, `here`, read from
 * its own discovery; daemons linked over a pinned connection join the list with #1898.
 *
 * A projection, not a daemon method: `list_daemons` calls `operator.discover`, so a daemon that
 * answers discovery answers it, and nothing new crosses the wire.
 */
import { z } from "zod";
import { OperatorIdSchema, OperatorTargetSchema, type OperatorDiscovery } from "./operator-reads.js";

/** The id of the daemon answering, which every tool means when it names no daemon. */
export const THIS_DAEMON_ID = "here";
/** How a daemon is reached: it is this one, this one dials it, or the app relays to it. */
export const LINKED_DAEMON_LINKS = ["here", "dial", "relay"] as const;

export const LinkedDaemonViewSchema = z.object({
  id: OperatorIdSchema,
  link: z.enum(LINKED_DAEMON_LINKS),
  /** The store it serves, which an operator call names as its `target`. */
  target: OperatorTargetSchema,
  reachable: z.boolean(),
  /** When it last answered. */
  lastHeardAt: z.iso.datetime().optional(),
  protocol: z.object({ major: z.number().int(), minor: z.number().int() }),
  orreryVersion: z.string().max(100),
});
export type LinkedDaemonView = z.infer<typeof LinkedDaemonViewSchema>;

export const LinkedDaemonsResultSchema = z.object({
  daemons: z.array(LinkedDaemonViewSchema).max(64),
  asOf: z.iso.datetime(),
});
export type LinkedDaemonsResult = z.infer<typeof LinkedDaemonsResultSchema>;

/** This daemon alone, from its discovery: it answered, so it is reachable and was heard then. */
export function linkedDaemonsOf(
  discovery: Pick<OperatorDiscovery, "target" | "protocol" | "orreryVersion" | "asOf">,
): LinkedDaemonsResult {
  return {
    daemons: [
      {
        id: THIS_DAEMON_ID,
        link: "here",
        target: discovery.target,
        reachable: true,
        lastHeardAt: discovery.asOf,
        protocol: discovery.protocol,
        orreryVersion: discovery.orreryVersion,
      },
    ],
    asOf: discovery.asOf,
  };
}
