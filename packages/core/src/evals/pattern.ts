/**
 * Regular expressions over text an agent wrote (#2467). One that backtracks badly can run for years,
 * and nothing on the same thread can stop it, so each test runs on a worker thread that is ended when
 * its time is up. The worker's source is inline because the desktop app ships the daemon as bundles
 * with no core files beside them.
 */
import { Worker } from "node:worker_threads";

/** How long one pattern may take over one text. */
export const EVAL_PATTERN_TIMEOUT_MS = 2_000;

/** Why a pattern gave no answer. */
export type PatternProblem = "timed-out" | "invalid" | "failed";

export class PatternError extends Error {
  constructor(readonly problem: PatternProblem) {
    super(`pattern ${problem}`);
  }
}

const SOURCE = `
const { parentPort } = require("node:worker_threads");
parentPort.on("message", ({ pattern, flags, text }) => {
  let answer;
  try {
    const compiled = new RegExp(pattern, flags);
    try { answer = compiled.test(text); } catch { answer = "failed"; }
  } catch { answer = "invalid"; }
  parentPort.postMessage(answer);
});
`;

/** Tests patterns one at a time. The thread starts with the first one; `close` ends it. */
export class PatternTester {
  private worker: Worker | undefined;

  constructor(private readonly timeoutMs = EVAL_PATTERN_TIMEOUT_MS) {}

  /** Whether `pattern` matches somewhere in `text`. Rejects with a `PatternError` when that cannot be told. */
  async test(pattern: string, text: string, flags: "" | "i" = ""): Promise<boolean> {
    let worker: Worker;
    try {
      worker = await this.started();
    } catch {
      throw new PatternError("failed");
    }
    const answer = await new Promise<unknown>((resolve) => {
      const settle = (value: unknown) => {
        clearTimeout(timer);
        worker.off("message", settle).off("error", failed).off("exit", failed);
        resolve(value);
      };
      const failed = () => settle("failed");
      const timer = setTimeout(() => settle("timed-out"), this.timeoutMs);
      worker.once("message", settle).once("error", failed).once("exit", failed);
      worker.postMessage({ pattern, flags, text });
    });
    if (typeof answer === "boolean") return answer;
    // A thread still busy, or gone, is of no use to the next pattern.
    if (answer !== "invalid") await this.close();
    throw new PatternError(answer as PatternProblem);
  }

  async close(): Promise<void> {
    const worker = this.worker;
    this.worker = undefined;
    await worker?.terminate();
  }

  /** Resolves once the thread runs, so a slow start is not counted against a pattern. */
  private async started(): Promise<Worker> {
    if (this.worker) return this.worker;
    const worker = new Worker(SOURCE, {
      eval: true,
      execArgv: [],
      resourceLimits: { maxOldGenerationSizeMb: 256 },
    });
    // Kept for the thread's life: an "error" nobody listens for would end the process.
    worker.on("error", () => {
      if (this.worker === worker) this.worker = undefined;
    });
    this.worker = worker;
    await new Promise<void>((resolve, reject) => {
      worker.once("online", resolve).once("error", reject);
    });
    return worker;
  }
}
