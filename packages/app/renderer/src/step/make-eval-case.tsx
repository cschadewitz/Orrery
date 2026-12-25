/**
 * **Make an eval case…** on a finished run (#2476, incubating flag `evals`): the way from a run
 * somebody was pleased with, or was not, to a case that is tried again with every version. Absent
 * unless the daemon offers the whole of it; it opens the Evals surface, where the suite is chosen.
 */
import type { JSX } from "react";
import { EVALS_EDIT_METHODS, EVALS_SUITES_LIST_METHOD, type RunsGetResult } from "@orrery/protocol";
import { useConnection } from "../chrome/use-connection.js";
import { evalsEditUrl } from "../route-table.js";
import { isTerminal } from "../runs/run-rows.js";
import { Button } from "../ui/index.js";

export function MakeEvalCase({
  detail,
  onOpen,
}: {
  detail: RunsGetResult;
  onOpen?: ((url: string) => void) | undefined;
}): JSX.Element | null {
  const { methods } = useConnection();
  const { run } = detail;
  const offered = [EVALS_SUITES_LIST_METHOD, ...EVALS_EDIT_METHODS].every((method) => methods.includes(method));
  /* A dry run ran a draft nobody can name in a suite, and a child run is one step of another. */
  const whole = run.dryRun === undefined && run.parentRunId === undefined && run.origin === undefined;
  if (!offered || onOpen === undefined || !isTerminal(run.status) || !whole) return null;
  return (
    <div className="orrery-step__evals">
      <Button size="sm" onClick={() => onOpen(evalsEditUrl({ fromRun: run.id }))}>
        Make an eval case…
      </Button>
    </div>
  );
}
