/**
 * The three marks of the Evals surface (#2475): a trial's verdict, a comparison's answer and an
 * experiment's state. Each is the glyph `semantics.json` gives it, in its colour, before a word in
 * ink, so the colour never says anything by itself (RULES.md rule 4). They are not run statuses
 * and are never drawn as chips: a trial's run has a status of its own, and a failed trial is often
 * a run that succeeded.
 */
import type { JSX, ReactNode } from "react";
import {
  EVAL_COMPARISON_PRESENTATION,
  EVAL_EXPERIMENT_PRESENTATION,
  EVAL_VERDICT_PRESENTATION,
  type EvalComparisonMark,
  type EvalExperimentMark,
  type EvalVerdictMark,
} from "@orrery/design";

interface Presentation {
  word: string;
  glyph: string;
  fg: string;
}

function Mark({ of, children }: { of: Presentation; children?: ReactNode }): JSX.Element {
  return (
    <span className="orrery-evals__mark">
      <span className="orrery-evals__glyph" aria-hidden="true" style={{ color: of.fg }}>
        {of.glyph}
      </span>
      <span>{children ?? of.word}</span>
    </span>
  );
}

/** `children` are the words when they say more than the mark's own. */
export const VerdictMark = ({ mark, children }: { mark: EvalVerdictMark; children?: ReactNode }): JSX.Element => (
  <Mark of={EVAL_VERDICT_PRESENTATION[mark]}>{children}</Mark>
);

export const ComparisonMark = ({ mark, children }: { mark: EvalComparisonMark; children?: ReactNode }): JSX.Element => (
  <Mark of={EVAL_COMPARISON_PRESENTATION[mark]}>{children}</Mark>
);

export const ExperimentMark = ({ mark, children }: { mark: EvalExperimentMark; children?: ReactNode }): JSX.Element => (
  <Mark of={EVAL_EXPERIMENT_PRESENTATION[mark]}>{children}</Mark>
);
