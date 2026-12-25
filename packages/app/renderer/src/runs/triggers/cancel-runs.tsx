/**
 * The confirmation a trigger's card asks before it cancels runs (#454): a cancelled run cannot be
 * continued, so the card's action row arms itself (rule 17) with **Keep** first and focused,
 * **✕ Confirm** in the danger tone and the consequence under them. `Esc`, Keep and focus leaving
 * the question all keep the runs.
 */
import { useId, useLayoutEffect, useRef, type FocusEvent, type JSX } from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import { useTransientLayer } from "../../layers-context.js";
import { Button, Text } from "../../ui/index.js";

export interface CancelRunsAskProps {
  /** Names the question. */
  label: string;
  consequence: string;
  confirm: string;
  /** `returnFocus` when the person answered Keep or `Esc`, not when they moved focus elsewhere. */
  onKeep: (returnFocus: boolean) => void;
  onConfirm: () => void;
  /** The question is leaving while it holds focus. */
  onLeaveHoldingFocus: () => void;
}

export function CancelRunsAsk({
  label,
  consequence,
  confirm,
  onKeep,
  onConfirm,
  onLeaveHoldingFocus,
}: CancelRunsAskProps): JSX.Element {
  const group = useRef<HTMLDivElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const leaving = useRef(onLeaveHoldingFocus);
  leaving.current = onLeaveHoldingFocus;
  const consequenceId = useId();
  useTransientLayer(true, { name: "trigger-cancel-confirm", close: () => onKeep(true) });

  useLayoutEffect(() => {
    const element = group.current;
    keep.current?.focus();
    return () => {
      if (element?.contains(document.activeElement)) leaving.current();
    };
  }, []);

  const onBlur = (event: FocusEvent<HTMLDivElement>): void => {
    const next = event.relatedTarget;
    if (next !== null && event.currentTarget.contains(next)) return;
    // The window lost focus, not the question: the person comes back to it.
    if (next === null && !document.hasFocus()) return;
    onKeep(false);
  };

  return (
    <div ref={group} role="group" aria-label={label} className="orrery-triggers__ask" onBlur={onBlur}>
      <div className="orrery-triggers__actions">
        <Button ref={keep} size="sm" onClick={() => onKeep(true)}>
          Keep
        </Button>
        <Button size="sm" tone="danger" aria-describedby={consequenceId} onClick={onConfirm}>
          <span className="orrery-triggers__danger-glyph" aria-hidden="true">
            {CHROME_GLYPHS.danger}
          </span>{" "}
          {confirm}
        </Button>
      </div>
      <Text style="caption" as="p" id={consequenceId}>
        {consequence}
      </Text>
    </div>
  );
}
