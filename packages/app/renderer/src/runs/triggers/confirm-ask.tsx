/**
 * The confirmation a trigger's card asks before an act with no way back (#454): cancelling runs, or
 * stopping a push or comment left open. The act's own row arms itself (rule 17) with **Keep** first
 * and focused, **✕ Confirm** in the danger tone and the consequence under them. `Esc`, Keep and
 * focus leaving the question all change nothing.
 *
 * `useConfirm` is the row's side of it: whether it is armed, and where focus goes (rule 10). Keep
 * returns it to the control that asked; when that control or the question leaves holding focus,
 * `focusAway` takes it.
 */
import {
  useCallback,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type JSX,
  type RefCallback,
} from "react";
import { CHROME_GLYPHS } from "@orrery/design";
import { useTransientLayer } from "../../layers-context.js";
import { Button, Text } from "../../ui/index.js";

export interface Confirm {
  armed: boolean;
  /** For the control that asks. */
  buttonRef: RefCallback<HTMLButtonElement>;
  ask: () => void;
  /** The question is answered: it goes, and focus with it to `focusAway`. */
  close: () => void;
  /** For `ConfirmAsk`. */
  onKeep: (returnFocus: boolean) => void;
  onLeaveHoldingFocus: () => void;
}

/**
 * `subject`: what the act would act on as it is shown now, or nothing while it cannot be taken. A
 * confirmation is for the subject it was asked about: the question goes when that is no longer what is
 * shown, and does not come back by itself.
 */
export function useConfirm(subject: string | undefined, focusAway: () => void): Confirm {
  const [asked, setAsked] = useState<string>();
  const button = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);
  const away = useRef(focusAway);
  away.current = focusAway;
  const asking = asked !== undefined;
  const armed = asking && asked === subject;
  const buttonRef = useCallback((element: HTMLButtonElement | null) => {
    button.current = element;
    return () => {
      if (element !== null && element === document.activeElement) away.current();
      button.current = null;
    };
  }, []);
  useLayoutEffect(() => {
    if (asking && !armed) setAsked(undefined);
    if (armed || !returnFocus.current) return;
    returnFocus.current = false;
    button.current?.focus();
  }, [asking, armed]);
  return {
    armed,
    buttonRef,
    ask: () => setAsked(subject),
    close: () => setAsked(undefined),
    onKeep: (focus) => {
      returnFocus.current = focus;
      setAsked(undefined);
    },
    onLeaveHoldingFocus: () => away.current(),
  };
}

export interface ConfirmAskProps {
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

export function ConfirmAsk({
  label,
  consequence,
  confirm,
  onKeep,
  onConfirm,
  onLeaveHoldingFocus,
}: ConfirmAskProps): JSX.Element {
  const group = useRef<HTMLDivElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const leaving = useRef(onLeaveHoldingFocus);
  leaving.current = onLeaveHoldingFocus;
  const consequenceId = useId();
  useTransientLayer(true, { name: "trigger-confirm", close: () => onKeep(true) });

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
