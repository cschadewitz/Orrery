/** What the daemon found wrong with a suite, or warns of: where in the file, then what (#2475). */
import type { JSX } from "react";
import type { EvalProblemView } from "@orrery/protocol";
import { MachineText, textClass } from "../ui/index.js";

/** A daemon's sentence, with what it put between backticks (a file's words) set as machine text. */
export function Sentence({ text }: { text: string }): JSX.Element {
  // A closed pair only: every odd piece of the split is what a pair held.
  return (
    <>{text.split(/`([^`]+)`/).map((piece, at) => (at % 2 === 1 ? <MachineText key={at} text={piece} /> : piece))}</>
  );
}

export function ProblemList({ label, problems }: { label: string; problems: readonly EvalProblemView[] }): JSX.Element {
  return (
    <ul className="orrery-evals__problems" aria-label={label}>
      {problems.map((problem, index) => (
        <li key={index}>
          {problem.path !== "" && <span className={`orrery-evals__path ${textClass("mono-id")}`}>{problem.path}</span>}
          <span className={textClass("label")}>
            <Sentence text={problem.message} />
          </span>
        </li>
      ))}
    </ul>
  );
}
