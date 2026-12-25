/** What the daemon found wrong with a suite, or warns of: where in the file, then what (#2475). */
import type { JSX } from "react";
import type { EvalProblemView } from "@orrery/protocol";
import { textClass } from "../ui/index.js";

export function ProblemList({ label, problems }: { label: string; problems: readonly EvalProblemView[] }): JSX.Element {
  return (
    <ul className="orrery-evals__problems" aria-label={label}>
      {problems.map((problem, index) => (
        <li key={index}>
          {problem.path !== "" && <span className={`orrery-evals__path ${textClass("mono-id")}`}>{problem.path}</span>}
          <span className={textClass("label")}>{problem.message}</span>
        </li>
      ))}
    </ul>
  );
}
