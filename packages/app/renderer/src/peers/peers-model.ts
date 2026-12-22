/**
 * The arithmetic behind the Messages tab and the step strip (#377, incubating flag
 * `peer-collaboration`): plain functions over the wire's peer views, tested on their own.
 *
 * Three rules from the design that live here rather than in markup:
 *
 * - **A delivery state is what Orrery observed.** `received` is receipt and `acknowledged` is
 *   the agent's `inbox_ack`; neither is agreement, and nothing here words them as if they were.
 * - **Unknown is not zero.** A queue the daemon cannot see (a run another process drives) is
 *   `null` on the wire and says "queue unknown", never "0 queued".
 * - **Hidden equals missing.** A run the credential may not read answers as one that does not
 *   exist, so the tab cannot tell the two apart either, and says so in one sentence.
 */
import { PEER_DELIVERY_PRESENTATION, PEER_DELIVERY_STATES, type PeerDeliveryState } from "@orrery/design";
import {
  PEERS_MESSAGES_GET_METHOD,
  PEERS_MESSAGES_LIST_METHOD,
  PEERS_PARTICIPANTS_LIST_METHOD,
  type PeerMessageSummaryView,
  type PeerParticipantView,
  type ProtocolError,
} from "@orrery/protocol";
import { counted } from "../ui/count.js";

/** Whether the daemon serves the reads this tab needs: listed in `hello.methods` and on the bridge. */
export function peersServed(methods: readonly string[], bridge: unknown): boolean {
  return (
    bridge !== undefined &&
    methods.includes(PEERS_PARTICIPANTS_LIST_METHOD) &&
    methods.includes(PEERS_MESSAGES_LIST_METHOD) &&
    methods.includes(PEERS_MESSAGES_GET_METHOD)
  );
}

/** "3 queued", "queue empty", or "queue unknown" when the daemon cannot see it. */
export function queueText(depth: number | null): string {
  if (depth === null) return "queue unknown";
  return depth === 0 ? "queue empty" : counted(depth, "queued", "queued");
}

/** How many deliveries of a message are in each state, in the design's order. */
export function stateCounts(
  deliveries: readonly { state: PeerDeliveryState }[],
): { state: PeerDeliveryState; count: number }[] {
  return PEER_DELIVERY_STATES.map((state) => ({
    state,
    count: deliveries.filter((delivery) => delivery.state === state).length,
  })).filter((entry) => entry.count > 0);
}

/** One delivery state as a chip's words: "◌ pending", or "● received 2" for several. */
export function stateLabel(state: PeerDeliveryState, count = 1): string {
  const { word } = PEER_DELIVERY_PRESENTATION[state];
  return count > 1 ? `${word} ${count}` : word;
}

/** Labels by participant id. A participant the read did not list is named by its id's tail. */
export function labeller(participants: readonly PeerParticipantView[]): (id: string) => string {
  const labels = new Map(participants.map((p) => [p.participantId, p.label]));
  return (id) => labels.get(id) ?? `peer ${id.slice(-6)}`;
}

/** "api to web", "api to web and 2 others": who sent it, and to whom. */
export function routeText(message: PeerMessageSummaryView, name: (id: string) => string): string {
  const recipients = message.deliveries.map((delivery) => name(delivery.recipient));
  const to =
    recipients.length === 1 ? recipients[0]! : `${recipients[0]!} and ${counted(recipients.length - 1, "other")}`;
  return `${name(message.sender.participantId)} to ${to}`;
}

/** The message's kind, and what sets it apart: "question", "answer · high", "note · steer". */
export function kindText(message: PeerMessageSummaryView): string {
  return [
    message.kind,
    ...(message.priority === "high" ? ["high"] : []),
    ...(message.intent === "steer" ? ["steer"] : []),
  ].join(" · ");
}

/** Why a delivery is where it is, in words, or nothing when its state says it all. */
export function deliveryReason(delivery: PeerMessageSummaryView["deliveries"][number]): string | undefined {
  const parts = [
    delivery.state === "expired" ? "its time to live passed before it was received" : undefined,
    delivery.undeliverableReason === "recipient-closed"
      ? "the recipient's step ended first"
      : delivery.undeliverableReason === "revoked"
        ? "authority was revoked"
        : delivery.undeliverableReason === "bridge-refused"
          ? "the other daemon refused it"
          : undefined,
    delivery.cancelledBy === "operator"
      ? "by an operator"
      : delivery.cancelledBy === "sender"
        ? "by its sender"
        : undefined,
    delivery.receivedVia === "tools"
      ? "through the inbox tools"
      : delivery.receivedVia === "checkpoint"
        ? "with the next prompt"
        : delivery.receivedVia === "steer"
          ? "into the running turn"
          : undefined,
    delivery.redelivery ? "possibly twice" : undefined,
    delivery.attempts > 1 ? counted(delivery.attempts, "attempt") : undefined,
  ].filter((part): part is string => part !== undefined);
  return parts.length ? parts.join(", ") : undefined;
}

/**
 * The participant a step detail is about: the one whose current attempt is this step run, else
 * the latest visit of the same node in the same run. `undefined` when the step joined no group.
 */
export function participantForStep(
  participants: readonly PeerParticipantView[],
  step: { runId: string; nodeId: string; stepRunId: string },
): PeerParticipantView | undefined {
  const exact = participants.find((p) => p.stepRunId === step.stepRunId);
  if (exact) return exact;
  const visits = participants.filter((p) => p.runId === step.runId && p.nodeId === step.nodeId);
  return visits.sort((a, b) => b.generation - a.generation)[0];
}

/** What a failed read means to a person. Hidden and missing are one answer on purpose. */
export function readFailure(error: ProtocolError): { title: string; body: string } {
  switch (error.code) {
    case "RUN_NOT_FOUND":
      return {
        title: "No messages to show for this run",
        body: "The daemon has no such run, or this credential cannot read it.",
      };
    case "AUTH_FORBIDDEN":
    case "AUTH_INVALID":
    case "AUTH_REQUIRED":
      return { title: "Not allowed to read peer messages", body: "This credential cannot read this run." };
    case "PEER_NOT_FOUND":
      return { title: "That message is not there", body: "It was never sent in this run, or it is not yours to read." };
    default:
      return { title: "Could not read peer messages", body: `${error.code}: ${error.message}` };
  }
}

/** How a participant takes messages, in words: the delivery mode, said as what happens. */
export function modeText(mode: PeerParticipantView["deliveryMode"], steer = false): string {
  const base =
    mode === "tools"
      ? "reads with inbox tools"
      : mode === "checkpoint"
        ? "gets them with its next prompt"
        : mode === "pull"
          ? "asks for them"
          : "cannot receive";
  return steer && mode !== "none" ? `${base}, steerable` : base;
}

/**
 * The one state a message's row is marked with: the least settled of its deliveries, so a
 * row reads "pending" until every recipient has it, and a failure anywhere shows over receipt.
 */
export function rowState(message: PeerMessageSummaryView): PeerDeliveryState {
  const states = new Set(message.deliveries.map((delivery) => delivery.state));
  for (const bad of ["failed", "undeliverable", "expired"] as const) if (states.has(bad)) return bad;
  return PEER_DELIVERY_STATES.find((state) => states.has(state))!;
}

/** "received", "received 2 · pending 1": every state the deliveries are in, in the design's order. */
export function statesText(message: PeerMessageSummaryView): string {
  const counts = stateCounts(message.deliveries);
  if (counts.length === 1 && message.deliveries.length === 1) return stateLabel(counts[0]!.state);
  return counts.map(({ state, count }) => `${PEER_DELIVERY_PRESENTATION[state].word} ${count}`).join(" · ");
}

/** Whether an operator's cancel would change anything: some delivery is not yet received. */
export function cancellable(message: PeerMessageSummaryView): boolean {
  return message.deliveries.some((delivery) => delivery.state === "pending" || delivery.state === "claimed");
}

/** What a refused cancel means to a person, by its code (protocol 2.101, `PEER_WIRE_ERROR_CODES`). */
export function cancelFailure(error: ProtocolError): string {
  switch (error.code) {
    case "PEER_STATE":
      return "Nothing to cancel: every delivery was received or had ended first.";
    case "AGENT_TRANSPORT":
      return "No answer came back, so whether the cancel took effect is not confirmed. Each delivery below was read again; the cancel was not sent a second time.";
    case "AUTH_FORBIDDEN":
      return "Not allowed to cancel: this credential cannot control this run.";
    case "RUN_NOT_FOUND":
    case "PEER_NOT_FOUND":
      return "That message is not there any more, or it is not yours to cancel.";
    default:
      return `Could not cancel: ${error.code}: ${error.message}`;
  }
}
