/**
 * Which runs belong to an eval trial (#2465, incubating flag `evals`). A trial is a real run, and a
 * suite can start a hundred of them, so every store-wide list, count and search leaves them out
 * unless the caller asks (`evalTrials`) or names the run. The run's own `run.created` says which it
 * is, and that never changes.
 */
import { isOrreryError, type OrreryEvent } from "@orrery/core";

type FirstEvent = (runId: string) => Promise<readonly OrreryEvent[]>;

/**
 * Reads one event. `undefined` when it cannot be told: the run has no log yet, or the store refuses
 * to open it (a protected store does, for a run from before the protection).
 */
async function readMark(first: FirstEvent, runId: string): Promise<boolean | undefined> {
  try {
    const [created] = await first(runId);
    return created?.type === "run.created" ? created.payload.evalTrial !== undefined : undefined;
  } catch (e) {
    if (isOrreryError(e)) return undefined;
    throw e;
  }
}

/**
 * A run that cannot be told is not taken for a trial. One unreadable log must not fail a list of the
 * whole store, and what reads the run next gives its own answer.
 */
export async function isEvalTrial(first: FirstEvent, runId: string): Promise<boolean> {
  return (await readMark(first, runId)) ?? false;
}

/** {@link isEvalTrial}, read once per run. A run that could not be told is read again. */
export class EvalTrials {
  private readonly known = new Map<string, boolean>();

  constructor(private readonly first: FirstEvent) {}

  /** What a caller that has read the run already found, so its log is not read again for this. */
  learned(runId: string, trial: boolean): void {
    this.known.set(runId, trial);
  }

  async has(runId: string): Promise<boolean> {
    const known = this.known.get(runId);
    if (known !== undefined) return known;
    const trial = await readMark(this.first, runId);
    if (trial !== undefined) this.known.set(runId, trial);
    return trial ?? false;
  }
}

/** Whether a row passes an `evalTrials` filter. */
export function passesTrialFilter(filter: "exclude" | "include" | "only", trial: boolean): boolean {
  return filter === "include" || (filter === "only") === trial;
}
