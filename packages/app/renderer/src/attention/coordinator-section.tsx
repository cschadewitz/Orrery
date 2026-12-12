/**
 * The coordinator's pending actions in Attention (#1886, incubating flag `coordinator`), beside
 * the waits the way the memory section is (`memory-section.tsx`): each a card drawn from its exact
 * arguments, answered in place with Approve, Deny and an optional note.
 *
 * Unlike a memory note, an action is a decision the coordinator is waiting on, so it counts toward
 * the waiting badge (`App.tsx` adds them to the daemon's own number) and its card announces
 * assertively, as a gate's does. An action that answers a run input links to that input's own
 * card, which is in the waiting list above, rather than repeating the input's question here.
 * The thread it was proposed in, with the coordinator's own words about it, is one click away.
 *
 * When a decision takes the card away, focus goes to the next card, or to the section when none
 * is left (`use-card-focus.ts`).
 */
import { useRef, type JSX } from "react";
import { Button, Text, counted, textClass } from "../ui/index.js";
import { ActionCard } from "../coordinator/action-card.js";
import { useCardFocus } from "../coordinator/use-card-focus.js";
import type { CoordinatorActions } from "../coordinator/use-coordinator-actions.js";

export interface CoordinatorSectionProps {
  actions: CoordinatorActions;
  /** Open the input an action answers: its card in the list above. */
  onOpenInput: (inputId: string) => void;
  /** Open the thread an action was proposed in, in the docked panel. */
  onOpenThread: (threadId: string) => void;
}

export function CoordinatorSection({
  actions,
  onOpenInput,
  onOpenThread,
}: CoordinatorSectionProps): JSX.Element | null {
  const region = useRef<HTMLElement>(null);
  const { state, pending } = actions;
  const focus = useCardFocus(
    pending.map((a) => a.id),
    region,
  );
  if (state.phase === "off") return null;
  const cannot = actions.cannotDecide;
  const report = actions.report;
  const onCard = report?.failed === true && pending.some((a) => a.id === report.actionId);
  return (
    <section ref={region} tabIndex={-1} className="orrery-attn__section" aria-label="Coordinator actions">
      <Text style="eyebrow" as="h2">
        Coordinator
      </Text>
      {report && !onCard && (
        <p className={`orrery-attn__report ${textClass("caption")}`} role="status">
          {report.message}
        </p>
      )}
      {state.phase === "loading" && <Text style="caption">Reading the coordinator&apos;s actions.</Text>}
      {state.phase === "error" && (
        <div role="status">
          <Text style="caption">Could not read the coordinator&apos;s actions: {state.message}</Text>
          <Button onClick={actions.reload}>Try again</Button>
        </div>
      )}
      {state.phase === "ready" && (
        <>
          <Text style="body-strong" as="h3">
            {state.total === 0
              ? "No coordinator actions waiting for you"
              : `${counted(state.total, "action")} waiting for your decision`}
          </Text>
          <div className="orrery-attn__cards">
            {pending.map((action) => (
              <ActionCard
                key={action.id}
                action={action}
                announce
                cannotDecide={cannot}
                pending={actions.inFlight.has(action.id)}
                outcome={report?.actionId === action.id && report.failed ? report.message : undefined}
                onDecide={actions.decide}
                onOpenInput={onOpenInput}
                onOpenThread={onOpenThread}
                focus={focus}
              />
            ))}
          </div>
        </>
      )}
    </section>
  );
}
