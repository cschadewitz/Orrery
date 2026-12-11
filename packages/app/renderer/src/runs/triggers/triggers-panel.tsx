/**
 * The Runs surface's Triggers view (#1852, incubating flag `feedback-triggers`): every enrolled
 * repository, how its source is polling, what its intake has seen and where its pull requests'
 * lanes are, with pause and resume.
 *
 * It reads only what the daemon sends (ids, counts, reason codes, times); there is no reviewer
 * text to show, and nothing is estimated (rule 12).
 * It scrolls at its own root, in the tree's place (AGENTS.md, "Say where your screen scrolls").
 */
import type { JSX, ReactNode } from "react";
import type { TriggerSummaryView } from "@orrery/protocol";
import { useWritability } from "../../chrome/use-connection.js";
import { Button, Chip, ObjectId, StateView, Text, Time } from "../../ui/index.js";
import {
  attentionText,
  bindingStateText,
  eventCountsText,
  laneCountsText,
  pauseAction,
  sourceCountsText,
  sourceText,
} from "./trigger-model.js";
import type { Triggers } from "./use-triggers.js";
import "./triggers.css";

export interface TriggersPanelProps {
  triggers: Triggers;
}

export function TriggersPanel({ triggers }: TriggersPanelProps): JSX.Element {
  const { list } = triggers;
  if (list.phase === "off")
    return (
      <StateView
        kind="empty"
        title="Feedback triggers are off"
        body="This daemon does not offer feedback triggers. They are incubating, behind the feedback-triggers flag."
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
  const { triggers: views, asOf, nextCursor } = list.value;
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
            <BindingCard view={view} triggers={triggers} />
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

function BindingCard({ view, triggers }: { view: TriggerSummaryView; triggers: Triggers }): JSX.Element {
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
      {action && (
        <div className="orrery-triggers__actions">
          <Button
            size="sm"
            onClick={() => triggers.setEnabled(view, action === "resume")}
            {...(cannot ? { disabled: true, disabledReason: cannot } : {})}
          >
            {action === "pause" ? "Pause" : "Resume"}
          </Button>
        </div>
      )}
      {report && (
        <Text style="caption" as="p" role="status">
          {report.message}
        </Text>
      )}
    </article>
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
