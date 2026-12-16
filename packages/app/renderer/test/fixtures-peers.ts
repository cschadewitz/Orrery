/**
 * Peer collaboration fixtures (#377): two agents in `run-parent`'s review group, `builder` on
 * the `build` step's second attempt (`s-build-2`, the step `orrery://run/run-parent/step/build.2`
 * opens) and `reviewer` on a step the run tree does not need to know about.
 */
import type {
  PeerMessageSummaryView,
  PeerMessageView,
  PeerParticipantView,
  PeersParticipantsListResult,
} from "@orrery/protocol";
import type { ConnectionSnapshot } from "../../src/bridge.js";
import { HELLO } from "./fixtures.js";

export const PEERS_AS_OF = "2026-03-01T10:20:00.000Z";
export const BUILDER = "ppt_01JBVQ0B0A000000000000BKD1";
export const REVIEWER = "ppt_01JBVQ0B0A000000000000RVW2";
export const STRANGER = "ppt_01JBVQ0B0A000000000000STR9";

export const PEER_METHODS = ["peers.participants.list", "peers.messages.list", "peers.messages.get"];

/** A live connection whose daemon serves the peer reads, or the given methods. */
export function peerConnection(
  methods: readonly string[] = PEER_METHODS,
  state: ConnectionSnapshot["state"] = "live",
): ConnectionSnapshot {
  return {
    state,
    since: PEERS_AS_OF,
    orreryVersion: HELLO.orreryVersion,
    capabilities: HELLO.capabilities,
    methods: [...(HELLO.methods ?? []), ...methods],
  };
}

export const PARTICIPANTS: PeerParticipantView[] = [
  {
    participantId: BUILDER,
    label: "builder",
    groups: ["review"],
    runId: "run-parent",
    nodeId: "build",
    stepRunId: "s-build-2",
    generation: 2,
    deliveryMode: "tools",
    presence: "listening",
    state: "registered",
    steer: true,
    queueDepth: 1,
    lastReceivedAt: "2026-03-01T10:15:00.000Z",
  },
  {
    participantId: REVIEWER,
    label: "reviewer",
    groups: ["review"],
    runId: "run-parent",
    nodeId: "review",
    stepRunId: "s-review-1",
    generation: 1,
    deliveryMode: "checkpoint",
    presence: "busy",
    state: "registered",
    steer: false,
    queueDepth: null,
  },
];

export const PARTICIPANTS_ANSWER: PeersParticipantsListResult = { participants: PARTICIPANTS, observedAt: PEERS_AS_OF };

const delivery = (
  recipient: string,
  state: PeerMessageSummaryView["deliveries"][number]["state"],
  extra: Partial<PeerMessageSummaryView["deliveries"][number]> = {},
): PeerMessageSummaryView["deliveries"][number] => ({
  recipient,
  seq: 1,
  state,
  attempts: 1,
  updatedAt: "2026-03-01T10:16:00.000Z",
  ...extra,
});

export const QUESTION: PeerMessageSummaryView = {
  messageId: "msg_01JBVQ0B0A000000000000QST1",
  sender: { participantId: BUILDER, generation: 2 },
  kind: "question",
  priority: "high",
  intent: "inbox",
  createdAt: "2026-03-01T10:14:00.000Z",
  expiresAt: "2026-03-01T11:14:00.000Z",
  bodyBytes: 27,
  artifactRefCount: 2,
  group: "review",
  deliveries: [delivery(REVIEWER, "received", { receivedVia: "checkpoint" })],
};

export const ANSWER: PeerMessageSummaryView = {
  messageId: "msg_01JBVQ0B0A000000000000ANS2",
  sender: { participantId: REVIEWER, generation: 1 },
  kind: "answer",
  priority: "normal",
  intent: "steer",
  inReplyTo: QUESTION.messageId,
  createdAt: "2026-03-01T10:15:00.000Z",
  expiresAt: "2026-03-01T11:15:00.000Z",
  bodyBytes: 12,
  artifactRefCount: 0,
  group: "review",
  deliveries: [
    delivery(BUILDER, "acknowledged", { receivedVia: "steer" }),
    delivery(STRANGER, "undeliverable", { undeliverableReason: "recipient-closed", attempts: 3 }),
  ],
};

export const MESSAGES: PeerMessageSummaryView[] = [QUESTION, ANSWER];

export const QUESTION_BODY: PeerMessageView = {
  ...QUESTION,
  body: "Is the schema change safe?\n",
  artifactRefs: [{ artifactId: "art-spec-3", runId: "run-parent" }],
};
