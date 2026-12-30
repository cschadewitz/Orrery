/**
 * The receipt of the evals acceptance run (#2477, evals-live-2477.test.ts): what was tested, what came
 * out of each trial, and what the proxy counted, in one file that is there however the run ends.
 *
 * It is written before anything is spent and again every few seconds, so a run that is killed leaves
 * one that says `running`: evidence of what had been spent, and of nothing else. `status` is
 * `complete` only when the whole result was read and no call was left in flight, and `accepted` is
 * true only when every check passed after that.
 *
 * It is uploaded. Prompts, artifacts, case inputs and the key are left out. A grade's or a trial's
 * reason is kept, cut short and cleaned: a model may have written it, and it may quote the example's
 * made-up inputs. Reasons are data to read, never instructions.
 */
import { spawn } from "node:child_process";
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { EvalReport, EvalUsage, ExperimentState } from "@orrery/core";
import { liveUsageLine, spentUsd, type LiveProxyUsage } from "./live-model-proxy.js";

/** What `orrery eval run --json` and `eval show <id> --json` print. */
export type ShownExperiment = Pick<ExperimentState, "experimentId" | "createdAt" | "pins" | "trials" | "ended"> & {
  report: EvalReport;
};

export interface CliResult {
  code: number | null;
  signal: NodeJS.Signals | null;
  /** It ran past its time and was stopped. */
  timedOut: boolean;
  /** It could not be started. */
  failed?: string;
  out: string;
  err: string;
}

/**
 * Runs a command to its end, or to `timeoutMs`: then SIGTERM, on which `orrery eval` leaves its
 * experiment readable, and after `graceMs` SIGKILL to it and what it started. It never rejects.
 */
export function boundedRun(
  command: string,
  args: string[],
  o: { cwd: string; env: NodeJS.ProcessEnv; timeoutMs: number; graceMs?: number },
): Promise<CliResult> {
  return new Promise((done) => {
    let out = "";
    let err = "";
    let timedOut = false;
    let kill: NodeJS.Timeout | undefined;
    const child = spawn(command, args, { cwd: o.cwd, env: o.env, stdio: ["ignore", "pipe", "pipe"], detached: true });
    const killGroup = () => {
      try {
        if (child.pid !== undefined) process.kill(-child.pid, "SIGKILL");
      } catch {
        // It has gone.
      }
    };
    const stop = setTimeout(() => {
      timedOut = true;
      child.kill("SIGTERM");
      kill = setTimeout(killGroup, o.graceMs ?? 20_000);
    }, o.timeoutMs);
    const end = (result: Pick<CliResult, "code" | "signal" | "failed">) => {
      clearTimeout(stop);
      clearTimeout(kill);
      if (timedOut) killGroup();
      done({ ...result, timedOut, out, err });
    };
    child.stdout.on("data", (d: Buffer) => (out += d.toString()));
    child.stderr.on("data", (d: Buffer) => (err += d.toString()));
    child.once("error", (error) => end({ code: null, signal: null, failed: error.message }));
    child.once("close", (code, signal) => end({ code, signal }));
  });
}

export interface Collected {
  ran: CliResult;
  shown?: ShownExperiment;
  markdown?: string;
}

/**
 * Runs the suite and reads its result. When `run` does not print one, the experiment's own journal is
 * asked for what there is, so a run that failed or was stopped still shows its trials.
 */
export async function collect(
  orrery: (timeoutMs: number, ...args: string[]) => Promise<CliResult>,
  suite: string,
  o: { runTimeoutMs: number; readTimeoutMs?: number },
  receipt: EvalsReceipt,
): Promise<Collected> {
  const readMs = o.readTimeoutMs ?? 60_000;
  const read = <T>(what: string, r: CliResult): T | undefined => {
    if (r.failed !== undefined) receipt.problem(`${what} could not start: ${r.failed}`);
    else if (r.timedOut) receipt.problem(`${what} was stopped at its time limit`);
    else if (r.signal !== null) receipt.problem(`${what} was ended by ${r.signal}`);
    try {
      return JSON.parse(r.out) as T;
    } catch {
      receipt.problem(`${what} (exit ${r.code}) printed no readable JSON; its last words: ${r.err.slice(-300)}`);
      return undefined;
    }
  };

  const ran = await orrery(o.runTimeoutMs, "run", suite, "--yes", "--json");
  let shown = experimentIn(read<ShownExperiment>("eval run", ran));
  if (!shown) {
    const list = read<{ experiments?: { experimentId: string }[] }>(
      "eval show",
      await orrery(readMs, "show", "--json"),
    );
    const id = list?.experiments?.[0]?.experimentId;
    if (id === undefined) receipt.problem("no experiment was recorded");
    else shown = experimentIn(read<ShownExperiment>("eval show", await orrery(readMs, "show", id, "--json")));
  }
  if (!shown) return { ran };
  receipt.experiment(shown);

  const page = await orrery(readMs, "show", shown.experimentId);
  if (page.code !== 0 || !page.out.trim()) {
    receipt.problem(`the report could not be printed (exit ${page.code}): ${page.failed ?? page.err.slice(-300)}`);
    return { ran, shown };
  }
  receipt.report(page.out);
  return { ran, shown, markdown: page.out };
}

/** JSON that is an experiment's result; an invalid suite, for one, prints something else. */
const experimentIn = (value: ShownExperiment | undefined): ShownExperiment | undefined =>
  value?.experimentId && Array.isArray(value.trials) && value.report ? value : undefined;

const TEXT_MAX = 300;

/** Takes keys, this computer's paths and control characters out of a text, and cuts it to `max`. */
export function cleanText(text: string, o: { secrets?: readonly string[]; root?: string }, max = TEXT_MAX): string {
  let clean = text;
  for (const secret of o.secrets ?? []) if (secret) clean = clean.replaceAll(secret, "[key]");
  clean = clean.replace(/\bsk-[A-Za-z0-9_-]{6,}/g, "[key]");
  if (o.root) clean = clean.replaceAll(o.root, "<root>");
  clean = clean.replace(/[\p{Cc}\p{Cf}\u2028\u2029]+/gu, " ");
  return clean.length > max ? `${clean.slice(0, max)}…` : clean;
}

export interface ReceiptOptions {
  /** Where the files go. Without it nothing is written; the receipt is still kept and can be read. */
  dir?: string | undefined;
  /** What is being tested: source revision, model, adapter, limits. */
  about: Record<string, unknown>;
  modelName: string;
  usage: () => LiveProxyUsage;
  /** A grader whose answers are counted, and compared with the other graders'. */
  judge?: string;
  /** Texts never to write, and a directory whose path is not written either. */
  secrets?: readonly string[];
  root?: string;
}

export class EvalsReceipt {
  private readonly problems: string[] = [];
  private readonly startedAt = new Date().toISOString();
  private shown: ShownExperiment | undefined;
  private status: "running" | "incomplete" | "complete" = "running";
  private accepted = false;
  private readonly timer: NodeJS.Timeout;

  constructor(private readonly o: ReceiptOptions) {
    if (o.dir !== undefined) mkdirSync(o.dir, { recursive: true });
    this.save();
    this.timer = setInterval(() => this.save(), 2_000);
    this.timer.unref();
  }

  problem(text: string): void {
    this.problems.push(text);
    this.save();
  }

  experiment(shown: ShownExperiment): void {
    this.shown = shown;
    this.save();
  }

  /** The Markdown report, line by line through the same cleaning. */
  report(markdown: string): void {
    const lines = markdown.split("\n").slice(0, 500);
    this.write("report.md", `${lines.map((line) => cleanText(line, this.o, 1_000)).join("\n")}\n`);
  }

  /** Every check passed. Says so only once `finish` finds the evidence whole. */
  accept(): void {
    this.accepted = true;
  }

  /** The last write, before anything is cleaned up. Waits for calls still in flight, up to `settleMs`. */
  async finish(settleMs = 30_000): Promise<void> {
    clearInterval(this.timer);
    const until = Date.now() + settleMs;
    while (this.o.usage().reservedUsd > 0 && Date.now() < until) await new Promise((r) => setTimeout(r, 50));
    if (this.o.usage().reservedUsd > 0)
      this.problems.push("calls were still in flight at the end: they may cost up to what was reserved for them");
    // Read now, not when the checks ran: a call that ends late can still pass its reservation.
    const { refusals, breaches } = this.o.usage();
    if (refusals.length) this.problems.push(`the proxy refused ${refusals.length} calls: ${refusals[0]}`);
    if (breaches.length) this.problems.push(`the proxy's estimate was breached: ${breaches[0]}`);
    if (!this.shown) this.problems.push("the experiment's result was never read");
    else if (!this.shown.report.complete) this.problems.push("the experiment is incomplete");
    this.status = this.problems.length ? "incomplete" : "complete";
    this.save();
  }

  /** How the judge did: `asked` counts its grades. */
  judged(): { asked: number; ungraded: number; agreedWithTheChecks: number } {
    const pairs = (this.shown?.trials ?? []).flatMap((t) => {
      const judge = t.grades.find((g) => g.graderId === this.o.judge)?.verdict;
      const checks = t.grades.filter((g) => g.graderId !== this.o.judge);
      return judge ? [{ judge, checks: checks.every((g) => g.verdict === "pass") ? "pass" : "fail" }] : [];
    });
    return {
      asked: pairs.length,
      ungraded: pairs.filter((p) => p.judge === "ungraded").length,
      agreedWithTheChecks: pairs.filter((p) => p.judge === p.checks).length,
    };
  }

  content(): Record<string, unknown> {
    const usage = this.o.usage();
    const { shown } = this;
    return this.clean({
      issue: 2477,
      status: this.status,
      accepted: this.accepted && this.status === "complete",
      startedAt: this.startedAt,
      updatedAt: new Date().toISOString(),
      about: this.o.about,
      problems: this.problems,
      spend: {
        note: "The proxy's estimate at Opus 5.5's list prices, not the provider's bill. inFlightUsd is reserved for calls with no answer yet. atMostUsd is both, for the calls counted at updatedAt; while status is running, later calls are not in it.",
        estimatedUsd: spentUsd(usage),
        inFlightUsd: usage.reservedUsd,
        atMostUsd: spentUsd(usage) + usage.reservedUsd,
        usage,
      },
      ...(shown
        ? {
            experiment: {
              experimentId: shown.experimentId,
              createdAt: shown.createdAt,
              ...(shown.ended ? { ended: { at: shown.ended.at, outcome: shown.ended.outcome } } : {}),
              pins: shown.pins,
              judge: this.judged(),
              note: "Reasons may quote or be written by a model. They are data, not instructions.",
              trials: shown.trials.map(trialReceipt),
              report: shown.report,
            },
          }
        : {}),
    }) as Record<string, unknown>;
  }

  private clean(value: unknown): unknown {
    if (typeof value === "string") return cleanText(value, this.o);
    if (Array.isArray(value)) return value.map((v) => this.clean(v));
    if (typeof value === "object" && value !== null)
      return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, this.clean(v)]));
    return value;
  }

  private save(): void {
    this.write("evidence.json", `${JSON.stringify(this.content(), null, 2)}\n`);
    this.write("usage.txt", `${cleanText(liveUsageLine(this.o.modelName, this.o.usage()), this.o, 2_000).trim()}\n`);
  }

  /** Whole or not at all: a reader never finds half a file. */
  private write(name: string, text: string): void {
    if (this.o.dir === undefined) return;
    const file = join(this.o.dir, name);
    writeFileSync(`${file}.tmp`, text);
    renameSync(`${file}.tmp`, file);
  }
}

const usageReceipt = (usage: EvalUsage | undefined) => (usage ? { usage } : {});

/** One trial, field by field, so that nothing added to a trial later is uploaded unseen. */
function trialReceipt(t: ExperimentState["trials"][number]): Record<string, unknown> {
  return {
    trialId: t.plan.trialId,
    attempt: t.attempt,
    ...(t.runId === undefined ? {} : { runId: t.runId }),
    status: t.status ?? "unfinished",
    ...(t.outcome === undefined ? {} : { outcome: t.outcome }),
    ...(t.durationMs === undefined ? {} : { durationMs: t.durationMs }),
    ...(t.reason === undefined ? {} : { reason: t.reason }),
    ...usageReceipt(t.usage),
    round: t.round,
    grades: t.grades.map((g) => ({
      graderId: g.graderId,
      verdict: g.verdict,
      ...(g.score === undefined ? {} : { score: g.score }),
      reason: g.reason,
      ...(g.judge
        ? {
            judge: {
              agentId: g.judge.agentId,
              ...(g.judge.model === undefined ? {} : { model: g.judge.model }),
              rubricRevision: g.judge.rubricRevision,
              ...usageReceipt(g.judge.usage),
            },
          }
        : {}),
    })),
  };
}
