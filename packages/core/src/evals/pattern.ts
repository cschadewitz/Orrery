/**
 * Regular expressions over text an agent wrote (#2467). One that backtracks badly can run for years,
 * and nothing on the same thread can stop it, so each test runs on a worker thread that is ended when
 * its time is up. The worker's source is inline because the desktop app ships the daemon as bundles
 * with no core files beside them.
 */
import { Worker } from "node:worker_threads";

/** What the patterns of one grader may use. An expression can ask for many, so each has a bound and so has the sum. */
export interface PatternLimits {
  /** One pattern over one text. */
  timeoutMs: number;
  /**
   * All of a grader's patterns, starting the thread and what the grader does between them included.
   * It is checked before each pattern: evaluating an expression is synchronous and is not interrupted.
   */
  totalMs: number;
  /** Patterns tried. */
  tests: number;
  /** Characters of text and pattern, over every test. */
  chars: number;
}
export const EVAL_PATTERN_LIMITS: Readonly<PatternLimits> = Object.freeze({
  timeoutMs: 2_000,
  totalMs: 5_000,
  tests: 100,
  chars: 32 * 1024 * 1024,
});

/** Why a pattern gave no answer. */
export type PatternProblem = "timed-out" | "too-much" | "invalid" | "failed";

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

/** Tests patterns one at a time, for one grader after another. The thread starts with the first one; `close` ends it. */
export class PatternTester {
  private worker: Worker | undefined;

  private deadline = 0;
  private tests = 0;
  private chars = 0;

  constructor(private readonly limits: Readonly<PatternLimits> = EVAL_PATTERN_LIMITS) {
    this.nextGrader();
  }

  /** Start the next grader's allowance. */
  nextGrader(): void {
    this.deadline = performance.now() + this.limits.totalMs;
    this.tests = 0;
    this.chars = 0;
  }

  /** Whether `pattern` matches somewhere in `text`. Rejects with a `PatternError` when that cannot be told. */
  async test(pattern: string, text: string, flags: "" | "i" = ""): Promise<boolean> {
    this.tests += 1;
    this.chars += pattern.length + text.length;
    if (this.tests > this.limits.tests || this.chars > this.limits.chars) throw new PatternError("too-much");
    const worker = await this.started();
    const left = Math.min(this.limits.timeoutMs, this.deadline - performance.now());
    if (left <= 0) throw new PatternError("timed-out");
    const answer = await new Promise<unknown>((resolve) => {
      const settle = (value: unknown) => {
        clearTimeout(timer);
        worker.off("message", settle).off("error", failed).off("exit", failed);
        resolve(value);
      };
      const failed = () => settle("failed");
      const timer = setTimeout(() => settle("timed-out"), left);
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

  /** Resolves once the thread runs, so a slow start counts against the grader and not the pattern. */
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
    const problem = await new Promise<PatternProblem | undefined>((resolve) => {
      const timer = setTimeout(() => resolve("timed-out"), Math.max(0, this.deadline - performance.now()));
      const settle = (value: PatternProblem | undefined) => {
        clearTimeout(timer);
        resolve(value);
      };
      worker.once("online", () => settle(undefined)).once("error", () => settle("failed"));
    });
    if (!problem) return worker;
    await this.close();
    throw new PatternError(problem);
  }
}
