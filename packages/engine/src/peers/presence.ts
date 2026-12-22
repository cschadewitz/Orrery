/**
 * Live presence for `orrery serve` (#2254; experimental flag `peer-collaboration`): what an open
 * participant is doing now, derived only from state this daemon owns, never guessed from history
 * or from what an agent says. The definitions are `PeerPresenceSchema`'s
 * (packages/core/src/peers/participant.ts):
 *
 * - The run's lease decides first, read from the lease store: another live process holds it →
 *   `unknown` (that process drives the run; this one cannot see its sessions); nobody holds it, or
 *   its holder lapsed → `disconnected`.
 * - This daemon holds it: the step's session as the peer seam holds it, at the participant's
 *   current generation. A turn the step sent and that has not ended → `busy`, or `listening` while
 *   that generation's blocking `inbox_wait` waits in this process; the session held between turns
 *   → `idle`; no session held for it here (before its session opens, between attempts) →
 *   `disconnected`.
 * - A participant this daemon does not drive by its own step: a bridged one (a remote daemon's
 *   step, #376) and a principal one (a coordinator thread, which reads by pull, #1890) are
 *   `unknown`.
 *
 * `terminal` (a closed participant) is the service's, before any of this is asked.
 */
import type { PeerParticipant, PeerPresence } from "@orrery/core";
import type { PeerPresenceFacts } from "./service.js";

export interface LivePeerPresenceOptions {
  /** Who holds `runId`'s lease now (`Orchestrator.peerRunHolder`). */
  readonly holder: (runId: string) => Promise<"here" | "elsewhere" | "none">;
  /** What this process's step holds for the participant (`PeerStepSeam.heldPresence`). */
  readonly held: (participant: PeerParticipant) => "busy" | "idle" | undefined;
}

/** The presence source `createPeerRuntime` gives its service. */
export function livePeerPresence(
  options: LivePeerPresenceOptions,
): (participant: PeerParticipant, facts: PeerPresenceFacts) => Promise<PeerPresence> {
  return async (participant, facts) => {
    if (participant.state === "closed") return "terminal";
    if (participant.binding.kind !== "step" || participant.bridged) return "unknown";
    const holder = await options.holder(participant.binding.runId);
    if (holder === "elsewhere") return "unknown";
    if (holder === "none") return "disconnected";
    const held = options.held(participant);
    if (held === undefined) return "disconnected";
    if (held === "idle") return "idle";
    return facts.waiting ? "listening" : "busy";
  };
}
