/**
 * The Runs surface's Triggers view (#1852, experimental flag `feedback-triggers`): every enrolled
 * repository, how its source is polling, what its intake has seen and where its pull requests'
 * lanes are, with pause, resume and cancel. Opening a binding shows its lanes, each recent batch, the
 * run that batch was admitted as, and each effect with its outcome, and the feedback its source saw
 * (`feedback-panel.tsx`).
 *
 * Like the board, it is a way in rather than a second detail pane: a run here opens in the tree,
 * where its steps, events and artifacts are. It reads only what the daemon sends (ids, counts,
 * reason codes, times), and a reviewer's text only when a person asks for one; nothing is estimated
 * (rule 12).
 * It scrolls at its own root, in the tree's place (AGENTS.md, "Say where your screen scrolls").
 */
import { useRef, type JSX, type ReactNode } from "react";
import type {
  TriggerBatchView,
  TriggerDetailView,
  TriggerEffectView,
  TriggerLaneView,
  TriggerSummaryView,
} from "@orrery/protocol";
import { useWritability } from "../../chrome/use-connection.js";
import { Button, Chip, ObjectId, StateView, Text, Time, counted, textClass } from "../../ui/index.js";
import {
  attentionText,
  bindingStateText,
  cancelOffer,
  dispatchText,
  effectText,
  eventCountsText,
  laneCountsText,
  laneText,
  openEffectReason,
  pauseAction,
  sourceCountsText,
  sourceText,
  stopOffer,
} from "./trigger-model.js";
import { ConfirmAsk, useConfirm } from "./confirm-ask.js";
import { FeedbackLog } from "./feedback-panel.js";
import type { Triggers } from "./use-triggers.js";
import "./triggers.css";

export interface TriggersPanelProps {
  triggers: Triggers;
  selected: string | undefined;
  onSelect: (bindingId: string | undefined) => void;
  /** Open a run in the tree. */
  onOpenRun: (runId: string) => void;
}

export function TriggersPanel({ triggers, selected, onSelect, onOpenRun }: TriggersPanelProps): JSX.Element {
  const { list } = triggers;
  if (list.phase === "off")
    return (
      <StateView
        kind="empty"
        title="Feedback triggers are off"
        body="This daemon does not offer feedback triggers. They are experimental: turn on the feedback-triggers flag where the daemon runs."
      />
    );
  if (list.phase === "loading") return <StateView kind="loading" title="Reading feedback triggers" />;
  if (list.phase === "error")
    return (
      <StateView
        kind="error"
        title="Could not read feedback triggers"
        body={list.message}
        action={{ label: "Try again", onClick: triggers.reload }}
      />
    );
  const { triggers: views, asOf, nextCursor, binding } = list.value;
  if (views.length === 0)
    return (
      <StateView
        kind="empty"
        title="No repository is enrolled"
        body="Enroll one on the daemon's machine with orrery triggers enroll."
      />
    );
  return (
    <div className="orrery-triggers">
      <Text style="caption" as="p" className="orrery-triggers__asof">
        As the daemon said <Time at={new Date(asOf)} show="relative" />
      </Text>
      <ul className="orrery-triggers__list" aria-label="Feedback triggers">
        {views.map((view) => (
          <li key={view.bindingId}>
            <BindingCard
              view={view}
              binding={binding}
              triggers={triggers}
              open={selected === view.bindingId}
              onToggle={() => onSelect(selected === view.bindingId ? undefined : view.bindingId)}
              onOpenRun={onOpenRun}
            />
          </li>
        ))}
      </ul>
      {nextCursor !== undefined && (
        <Text style="caption" as="p">
          More repositories are enrolled than are shown here. orrery triggers status lists them all.
        </Text>
      )}
    </div>
  );
}

interface BindingCardProps {
  view: TriggerSummaryView;
  /** The connection the list was read under. */
  binding: string;
  triggers: Triggers;
  open: boolean;
  onToggle: () => void;
  onOpenRun: (runId: string) => void;
}

function BindingCard({ view, binding, triggers, open, onToggle, onOpenRun }: BindingCardProps): JSX.Element {
  const writability = useWritability();
  const action = pauseAction(view);
  const attention = attentionText(view);
  const counts = sourceCountsText(view.source);
  const report = triggers.reports[view.bindingId];
  const busy = triggers.pending.has(view.bindingId);
  const cannot = !triggers.canManage
    ? "This daemon does not take pause or resume from this app"
    : !writability.can
      ? writability.reason
      : busy
        ? "Waiting for the daemon to answer"
        : undefined;
  const cancel = cancelOffer(view);
  const toggle = useRef<HTMLButtonElement>(null);
  const focusCard = () => toggle.current?.focus();
  const confirm = useConfirm(cancel && cannot === undefined ? view.bindingId : undefined, focusCard);
  return (
    <article className="orrery-triggers__card" aria-label={`${view.repositoryName}, ${bindingStateText(view)}`}>
      <div className="orrery-triggers__head">
        <ObjectId id={view.bindingId} name={view.repositoryName} className="orrery-triggers__name" />
        <span className="orrery-chips">
          <Chip>{bindingStateText(view)}</Chip>
        </span>
      </div>
      <dl className="orrery-triggers__facts">
        <Fact term="Source">
          {sourceText(view.source)}
          {view.source.lastCompleteScanAt ? (
            <>
              {" · last complete scan "}
              <Time at={new Date(view.source.lastCompleteScanAt)} show="relative" />
            </>
          ) : (
            " · no complete scan yet"
          )}
        </Fact>
        {counts && <Fact term="Dropped">{counts}</Fact>}
        <Fact term="Intake">{eventCountsText(view.events)}</Fact>
        <Fact term="Pull requests">{laneCountsText(view.lanes)}</Fact>
        <Fact term="Reviewers">
          {view.reviewers.map((reviewer) => reviewer.login).join(", ")}
          {view.omittedReviewers > 0 && ` and ${view.omittedReviewers} more`}
        </Fact>
        {attention && <Fact term="Needs you">{attention}</Fact>}
      </dl>
      <div className="orrery-triggers__actions">
        <Button ref={toggle} size="sm" tone="ghost" onClick={onToggle}>
          {open ? "Hide details" : "Show details"}
        </Button>
        {action && (
          <Button
            size="sm"
            onClick={() => triggers.setEnabled(view, action)}
            {...(cannot ? { disabled: true, disabledReason: cannot } : {})}
          >
            {action === "pause" ? "Pause" : "Resume"}
          </Button>
        )}
        {cancel && !confirm.armed && (
          <Button
            ref={confirm.buttonRef}
            size="sm"
            onClick={confirm.ask}
            {...(cannot ? { disabled: true, disabledReason: cannot } : {})}
          >
            {cancel.label}
          </Button>
        )}
      </div>
      {confirm.armed && cancel && (
        <ConfirmAsk
          label={`Confirm cancelling the runs of ${view.repositoryName}`}
          consequence={cancel.consequence}
          confirm={cancel.confirm}
          onKeep={confirm.onKeep}
          onConfirm={() => {
            confirm.close();
            triggers.setEnabled(view, "cancel");
          }}
          onLeaveHoldingFocus={confirm.onLeaveHoldingFocus}
        />
      )}
      {report && (
        <Text style="caption" as="p" role="status">
          {report.message}
        </Text>
      )}
      {open && (
        <BindingDetail
          triggers={triggers}
          onOpenRun={onOpenRun}
          stop={
            triggers.canSettle
              ? {
                  cannot,
                  focusCard,
                  onStop: (effect, reason) => triggers.settleEffect(view.bindingId, effect, reason),
                }
              : undefined
          }
        />
      )}
      {open && triggers.canInspect && <FeedbackLog bindingId={view.bindingId} binding={binding} />}
    </article>
  );
}

/** Stopping an effect left open, where the daemon takes it. */
interface StopEffects {
  /** Why it cannot be done now. */
  cannot: string | undefined;
  /** Where focus goes when an effect's control leaves. */
  focusCard: () => void;
  onStop: (effect: TriggerEffectView, reason: string) => void;
}

function BindingDetail({
  triggers,
  onOpenRun,
  stop,
}: {
  triggers: Triggers;
  onOpenRun: (runId: string) => void;
  stop: StopEffects | undefined;
}): JSX.Element {
  const { detail } = triggers;
  if (detail.phase === "off" || detail.phase === "loading")
    return (
      <Text style="caption" as="p">
        Reading this trigger's pull requests
      </Text>
    );
  if (detail.phase === "error")
    return (
      <div role="status">
        <Text style="caption" as="p">
          Could not read this trigger: {detail.message}
        </Text>
        <Button size="sm" onClick={triggers.reload}>
          Try again
        </Button>
      </div>
    );
  const view: TriggerDetailView = detail.value.trigger;
  if (view.laneViews.length === 0)
    return (
      <Text style="caption" as="p">
        No pull request has had feedback since enrollment.
      </Text>
    );
  return (
    <section className="orrery-triggers__lanes" aria-label="Pull requests">
      {view.laneViews.map((lane) => (
        <Lane key={lane.prNumber} lane={lane} view={view} onOpenRun={onOpenRun} stop={stop} />
      ))}
      {view.nextLaneCursor !== undefined && (
        <Text style="caption" as="p">
          {view.lanesTotal - view.laneViews.length} more pull requests are not shown.
        </Text>
      )}
    </section>
  );
}

function Lane({
  lane,
  view,
  onOpenRun,
  stop,
}: {
  lane: TriggerLaneView;
  view: TriggerDetailView;
  onOpenRun: (runId: string) => void;
  stop: StopEffects | undefined;
}): JSX.Element {
  return (
    <div className="orrery-triggers__lane">
      <div className="orrery-triggers__head">
        <Text style="body-strong">Pull request #{lane.prNumber}</Text>
        <span className="orrery-chips">
          <Chip>{laneText(lane)}</Chip>
        </span>
      </div>
      <Text style="caption" as="p">
        {[
          ...(lane.pending ? [`${lane.pending} pending`] : []),
          `round ${lane.rounds} of ${view.limits.rounds}`,
          `${lane.batchesToday} of ${view.limits.batchesPerPrPerDay} batches today`,
        ].join(" · ")}
      </Text>
      {lane.batches.map((batch) => (
        <Batch key={batch.batchId} batch={batch} lane={lane} onOpenRun={onOpenRun} stop={stop} />
      ))}
      {lane.olderBatches && (
        <Text style="caption" as="p">
          Older batches are not shown.
        </Text>
      )}
    </div>
  );
}

function Batch({
  batch,
  lane,
  onOpenRun,
  stop,
}: {
  batch: TriggerBatchView;
  lane: TriggerLaneView;
  onOpenRun: (runId: string) => void;
  stop: StopEffects | undefined;
}): JSX.Element {
  const runId = batch.dispatch?.runId;
  return (
    <div className="orrery-triggers__batch">
      <div className="orrery-triggers__head">
        <ObjectId id={batch.batchId} name={`Batch ${batch.sequence}`} />
        <Text style="caption">{dispatchText(batch)}</Text>
        {runId && (
          <button
            type="button"
            className={`orrery-triggers__open ${textClass("caption")}`}
            onClick={() => onOpenRun(runId)}
            title="Open in the run tree"
          >
            <ObjectId id={runId} kind="run" name="Open run" />
          </button>
        )}
      </div>
      <Text style="caption" as="p">
        {counted(batch.events.length + batch.omittedEvents, "event")} · sealed{" "}
        <Time at={new Date(batch.sealedAt)} show="relative" />
      </Text>
      {batch.effects.length > 0 && (
        <ul className="orrery-triggers__effects" aria-label="Effects">
          {batch.effects.map((effect) => (
            <li key={effect.effectId}>
              <Effect effect={effect} reason={openEffectReason(lane, batch, effect)} stop={stop} />
            </li>
          ))}
        </ul>
      )}
      {batch.omittedEffects > 0 && (
        <Text style="caption" as="p">
          {counted(batch.omittedEffects, "more effect")} not shown.
        </Text>
      )}
    </div>
  );
}

/** One effect's outcome, and for one left open for a person, the way to stop it. */
function Effect({
  effect,
  reason,
  stop,
}: {
  effect: TriggerEffectView;
  /** Why it is left open, when it is. */
  reason: string | undefined;
  stop: StopEffects | undefined;
}): JSX.Element {
  const offered = reason !== undefined && stop !== undefined;
  // For the reason shown: one that changes while the question stands takes the question with it.
  const subject = offered && stop.cannot === undefined ? `${effect.effectId} ${reason}` : undefined;
  const confirm = useConfirm(subject, () => stop?.focusCard());
  const offer = stopOffer(effect);
  return (
    <>
      <div className="orrery-triggers__head">
        <Text style="caption">{effectText(effect)}</Text>
        {offered && !confirm.armed && (
          <Button
            ref={confirm.buttonRef}
            size="sm"
            aria-label={offer.label}
            onClick={confirm.ask}
            {...(stop.cannot ? { disabled: true, disabledReason: stop.cannot } : {})}
          >
            Stop trying
          </Button>
        )}
      </div>
      {offered && confirm.armed && (
        <ConfirmAsk
          label={offer.label}
          consequence={offer.consequence}
          confirm="Confirm stop"
          onKeep={confirm.onKeep}
          onConfirm={() => {
            confirm.close();
            stop.onStop(effect, reason);
          }}
          onLeaveHoldingFocus={confirm.onLeaveHoldingFocus}
        />
      )}
    </>
  );
}

function Fact({ term, children }: { term: string; children: ReactNode }): JSX.Element {
  return (
    <div className="orrery-triggers__fact">
      <Text style="caption" as="dt">
        {term}
      </Text>
      <Text style="caption" as="dd">
        {children}
      </Text>
    </div>
  );
}
