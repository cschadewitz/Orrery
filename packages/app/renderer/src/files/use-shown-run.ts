/**
 * Tells the main process which run this window shows, so that run's files are fetched ahead when
 * it finishes or stops for an approval (#2546). Nothing without the `remote-files` flag.
 */
import { useEffect } from "react";

export function useShownRun(runId: string | undefined): void {
  useEffect(() => window.orrery.keptFiles?.showing(runId ?? null), [runId]);
  /* Taken back when the surface goes, not between two runs. */
  useEffect(() => () => window.orrery.keptFiles?.showing(null), []);
}
