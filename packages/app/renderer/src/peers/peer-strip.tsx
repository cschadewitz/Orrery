/**
 * The peer strip in a step's detail (#377, experimental flag `peer-collaboration`): how this
 * step's agent takes peer messages, what is queued for it, when it last received one, and
 * "Open messages", which opens the dock's Messages tab narrowed to it.
 *
 * Absent rather than empty when the daemon does not serve the reads, when there is no
 * provider to open the tab with, or when the step joined no peer group: most steps never
 * collaborate, and a strip saying so on each of them would be noise.
 */
import type { JSX } from "react";
import { PEER_PRESENCE_PRESENTATION } from "@orrery/design";
import { useConnection } from "../chrome/use-connection.js";
import { Button, Text, Time } from "../ui/index.js";
import { useOptionalPeerPanel } from "./peer-panel-context.js";
import { modeText, participantForStep, peersServed, queueText } from "./peers-model.js";
import { usePeerParticipants } from "./use-peers.js";
import "./peers.css";

export interface PeerStripProps {
  runId: string;
  nodeId: string;
  stepRunId: string;
}

export function PeerStrip(props: PeerStripProps): JSX.Element | null {
  const connection = useConnection();
  const panel = useOptionalPeerPanel();
  const served = panel !== null && peersServed(connection.methods, window.orrery.peers);
  return served ? <Strip {...props} open={panel.openMessages} live={connection.state === "live"} /> : null;
}

function Strip({
  runId,
  nodeId,
  stepRunId,
  open,
  live,
}: PeerStripProps & {
  open: (target: { runId: string; participantId?: string }) => void;
  live: boolean;
}): JSX.Element | null {
  const { participants } = usePeerParticipants(runId, true);
  const participant = participantForStep(participants, { runId, nodeId, stepRunId });
  if (participant === undefined) return null;
  const presence = PEER_PRESENCE_PRESENTATION[participant.presence];

  return (
    <section className="orrery-peers__strip" aria-label="Peer messages">
      <Text style="eyebrow" as="div" className="orrery-inspector__group">
        Peers
      </Text>
      <div className="orrery-peers__strip-row">
        <span className="orrery-peers__glyph" aria-hidden="true">
          {presence.glyph}
        </span>
        <Text style="label">
          {[
            `${participant.label} ${presence.word}`,
            modeText(participant.deliveryMode, participant.steer),
            queueText(participant.queueDepth),
          ].join(" · ")}
        </Text>
        {participant.lastReceivedAt !== undefined && (
          <Text style="caption" className="orrery-faint">
            {"last received "}
            <Time at={new Date(participant.lastReceivedAt)} show={live ? "both" : "absolute"} />
          </Text>
        )}
        <span className="orrery-spacer" />
        <Button size="sm" onClick={() => open({ runId, participantId: participant.participantId })}>
          Open messages
        </Button>
      </div>
    </section>
  );
}
