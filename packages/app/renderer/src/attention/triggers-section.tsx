/**
 * Feedback triggers in Attention (#1852, experimental flag `feedback-triggers`): each binding that is
 * suspended, and each pull request whose lane is held or uncertain, or still publishing with an
 * effect left open (#2152), with the daemon's reason code (shown in words). Each waits for a
 * person; the reason says why.
 *
 * Nothing here is counted or badged: a trigger blocks no run (rule 6 keeps the loud channel for
 * waits). Pause and resume are in Runs, Triggers; a lane's run opens in the run tree.
 */
import type { JSX } from "react";
import type { TriggerLaneView } from "@orrery/protocol";
import { Button, Card, ObjectId, Text, counted } from "../ui/index.js";
import {
  activeRunId,
  attentionLanes,
  bindingStateText,
  laneText,
  OPEN_EFFECT_HINT,
  suspendedHint,
} from "../runs/triggers/trigger-model.js";
import type { TriggerAttentionItem, TriggerAttentionState } from "./use-trigger-attention.js";

export function TriggersSection({
  state,
  reload,
  onOpenRun,
}: {
  state: TriggerAttentionState;
  reload: () => void;
  onOpenRun?: ((runId: string) => void) | undefined;
}): JSX.Element | null {
  if (state.phase === "off" || state.phase === "loading") return null;
  if (state.phase === "ready" && state.items.length === 0) return null;
  return (
    <section className="orrery-attn__section" aria-label="Feedback triggers">
      <Text style="eyebrow" as="h2">
        Feedback triggers
      </Text>
      {state.phase === "error" ? (
        <div role="status">
          <Text style="caption">Could not read the feedback triggers: {state.message}</Text>
          <Button onClick={reload}>Try again</Button>
        </div>
      ) : (
        <div className="orrery-attn__cards">
          {state.items.map((item) => (
            <BindingCard key={item.summary.bindingId} item={item} onOpenRun={onOpenRun} />
          ))}
        </div>
      )}
    </section>
  );
}

function BindingCard({
  item,
  onOpenRun,
}: {
  item: TriggerAttentionItem;
  onOpenRun: ((runId: string) => void) | undefined;
}): JSX.Element {
  const { summary, detail } = item;
  const expected = (summary.lanes.held ?? 0) + (summary.lanes.uncertain ?? 0);
  const lanes = detail?.ok ? attentionLanes(detail.view) : [];
  // Held and uncertain lanes are counted; a publishing one with an open effect is known only from its detail.
  const listed = lanes.filter((lane) => lane.state !== "publishing").length;
  return (
    <Card eyebrow={bindingStateText(summary)}>
      <div className="orrery-attn__card-body">
        <Text style="body-strong">
          <ObjectId id={summary.bindingId} name={summary.repositoryName} />
        </Text>
        {summary.state === "suspended" && <Text style="caption">{suspendedHint(summary)}</Text>}
        {detail && !detail.ok && (
          <Text style="caption">
            {expected > 0
              ? `${counted(expected, "pull request")} held or uncertain; could not read which: ${detail.message}`
              : `Could not read whether a publishing pull request needs a person: ${detail.message}`}
          </Text>
        )}
        {lanes.map((lane) => (
          <LaneRow key={lane.prNumber} lane={lane} onOpenRun={onOpenRun} />
        ))}
        {detail?.ok && listed < expected && (
          <Text style="caption">{counted(expected - listed, "more pull request")} not shown.</Text>
        )}
        {detail?.ok && detail.partial && <Text style="caption">Not every pull request was read.</Text>}
      </div>
    </Card>
  );
}

function LaneRow({
  lane,
  onOpenRun,
}: {
  lane: TriggerLaneView;
  onOpenRun: ((runId: string) => void) | undefined;
}): JSX.Element {
  const runId = activeRunId(lane);
  return (
    <div className="orrery-attn__trigger-lane">
      <Text style="body">
        Pull request #{lane.prNumber}: {laneText(lane)}
      </Text>
      {lane.state === "publishing" && <Text style="caption">{OPEN_EFFECT_HINT}</Text>}
      {runId && onOpenRun && (
        <Button size="sm" tone="ghost" onClick={() => onOpenRun(runId)}>
          Open run <ObjectId id={runId} kind="run" />
        </Button>
      )}
    </div>
  );
}
