/**
 * Vitest's blob reporter without what the tests printed, noted on themselves or failed with: ci.yml uploads a shard's blob, and
 * the merge needs only names, results and coverage. The log of the job still has the output.
 */
import { ReportersMap } from "vitest/node";

const EMPTY = { logs: undefined, meta: {}, annotations: [], artifacts: [] };
/** A test that passed on a retry keeps the errors of the attempts before. */
const quiet = ({ errors: _errors, attempts, ...result }) => ({
  ...result,
  ...(attempts && { attempts: attempts.map(({ errors: _, ...attempt }) => attempt) }),
});

export default class QuietBlobReporter extends ReportersMap.blob {
  async onTestRunEnd(modules, errors) {
    const kept = [];
    const strip = (task) => {
      const without = { ...EMPTY, ...(task.result && { result: quiet(task.result) }) };
      const names = Object.keys(without).filter((key) => key in task);
      kept.push([task, Object.fromEntries(names.map((key) => [key, task[key]]))]);
      for (const key of names) task[key] = without[key];
      for (const child of task.tasks ?? []) strip(child);
    };
    for (const { task } of modules) strip(task);
    let written;
    try {
      // The blob's text is made before the first wait in here, so the other reporters find their tasks whole.
      written = super.onTestRunEnd(modules, errors);
    } finally {
      for (const [task, values] of kept) Object.assign(task, values);
    }
    await written;
  }
}
