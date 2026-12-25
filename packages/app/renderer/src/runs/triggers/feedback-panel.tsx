/**
 * The feedback one trigger's source saw (#454, experimental flag `feedback-triggers`): the newest
 * observations with what the router did with each, and one's text when a person asks for it.
 *
 * Read when the person opens it and when they ask again, never on a timer; it says when the daemon
 * answered. The text is a reviewer's, so it is untrusted data: shown as plain text, with no link or
 * markup made of it, and only for the one observation asked for.
 */
import { useEffect, useId, useState, type JSX } from "react";
import type { IntakeEventView, IntakeGetResult } from "@orrery/protocol";
import type { BridgeResult } from "../../../../src/bridge.js";
import { Button, Chip, ObjectId, Text, Time, Well, counted } from "../../ui/index.js";
import {
  feedbackPlace,
  feedbackStateText,
  feedbackTitle,
  readFeedback,
  type FeedbackLog as FeedbackLogRead,
} from "./feedback-model.js";
import { unreachable } from "./use-triggers.js";

/** One read on request, again whenever `deps` move: `undefined` while it runs. */
function useRead<T>(read: (live: () => boolean) => Promise<BridgeResult<T>>, deps: readonly unknown[]) {
  const [answer, setAnswer] = useState<BridgeResult<T>>();
  useEffect(() => {
    let live = true;
    setAnswer(undefined);
    read(() => live).then(
      (result) => live && setAnswer(result),
      (error: unknown) => live && setAnswer({ ok: false, error: { code: "UNREACHABLE", message: unreachable(error) } }),
    );
    return () => {
      live = false;
    };
  }, deps);
  return answer;
}

export interface FeedbackLogProps {
  bindingId: string;
  /** The connection the trigger was read under; every read here is refused once it has moved. */
  binding: string;
}

export function FeedbackLog({ bindingId, binding }: FeedbackLogProps): JSX.Element {
  const [open, setOpen] = useState(false);
  const id = useId();
  return (
    <div className="orrery-triggers__feedback">
      <div className="orrery-triggers__actions">
        <Button size="sm" tone="ghost" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
          {open ? "Hide feedback" : "Show feedback"}
        </Button>
      </div>
      <div id={id}>{open && <FeedbackList bindingId={bindingId} binding={binding} />}</div>
    </div>
  );
}

function FeedbackList({ bindingId, binding }: FeedbackLogProps): JSX.Element {
  const [attempt, setAttempt] = useState(0);
  const answer = useRead<FeedbackLogRead>(
    (live) => readFeedback(window.orrery.triggers!, { bindingId, binding }, live),
    [bindingId, binding, attempt],
  );
  const log = answer?.ok ? answer.result : undefined;
  return (
    <section className="orrery-triggers__lanes" aria-label="Feedback">
      <div className="orrery-triggers__head">
        <Text style="caption" as="p" role="status">
          {answer === undefined ? (
            "Reading this trigger's feedback"
          ) : !answer.ok ? (
            `Could not read this trigger's feedback: ${answer.error.message}`
          ) : (
            <>
              {answer.result.events.length === 0
                ? "No feedback has been seen since enrollment"
                : `Newest ${counted(answer.result.events.length, "item")}`}
              {" · as the daemon said "}
              <Time at={new Date(answer.result.asOf)} show="relative" />
            </>
          )}
        </Text>
        <Button
          size="sm"
          tone="ghost"
          onClick={() => setAttempt(attempt + 1)}
          {...(answer === undefined ? { disabled: true, disabledReason: "Waiting for the daemon to answer" } : {})}
        >
          Read again
        </Button>
      </div>
      {log?.more && (
        <Text style="caption" as="p">
          This trigger has more feedback than the app reads. Newer items than these are not shown.
        </Text>
      )}
      {log && log.events.length > 0 && (
        <ul className="orrery-triggers__effects" aria-label="Feedback items">
          {log.events.map((event) => (
            <li key={event.observationSeq}>
              <FeedbackItem event={event} binding={binding} />
            </li>
          ))}
        </ul>
      )}
      {log !== undefined && log.older > 0 && (
        <Text style="caption" as="p">
          {counted(log.older, "older item")} not shown.
        </Text>
      )}
    </section>
  );
}

function FeedbackItem({ event, binding }: { event: IntakeEventView; binding: string }): JSX.Element {
  const [open, setOpen] = useState(false);
  const id = useId();
  const title = feedbackTitle(event);
  return (
    <article className="orrery-triggers__batch" aria-label={title}>
      <div className="orrery-triggers__head">
        <ObjectId id={event.eventId} name={title} className="orrery-triggers__name" />
        {event.hasPayload && (
          <Button size="sm" tone="ghost" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
            {open ? "Hide text" : "Show text"}
          </Button>
        )}
      </div>
      <span className="orrery-chips">
        <Chip>{feedbackStateText(event)}</Chip>
      </span>
      <Text style="caption" as="p">
        {feedbackPlace(event)} · seen <Time at={new Date(event.observedAt)} show="relative" />
      </Text>
      <div id={id}>{open && <FeedbackText event={event} binding={binding} label={`Text of ${title}`} />}</div>
    </article>
  );
}

function FeedbackText({
  event: { bindingId, eventId },
  binding,
  label,
}: {
  event: IntakeEventView;
  binding: string;
  label: string;
}): JSX.Element {
  const answer = useRead<IntakeGetResult>(
    () => window.orrery.triggers!.intakeGet({ bindingId, eventId, payload: true, binding }),
    [bindingId, eventId, binding],
  );
  const payload = answer?.ok ? answer.result.payload : undefined;
  if (payload?.state !== "present")
    return (
      <Text style="caption" as="p" role="status">
        {answer === undefined
          ? "Reading the text"
          : !answer.ok
            ? `Could not read the text: ${answer.error.message}`
            : "The daemon no longer keeps this text."}
      </Text>
    );
  return (
    <>
      {payload.path !== undefined && (
        <Text style="mono-id" as="p">
          {payload.line === undefined ? payload.path : `${payload.path}:${payload.line}`}
        </Text>
      )}
      {/* A reviewer's prose, so sans; a well, because nothing in it is Orrery's to act on. */}
      <Well style="body" label={label} className="orrery-triggers__text">
        {payload.body === "" ? "No text" : payload.body}
      </Well>
    </>
  );
}
