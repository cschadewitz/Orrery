/**
 * The daemon's experiments (#2474, incubating flag `evals`; docs/adr/0017-evals.md): the answers to
 * the `evals.*` methods, and what keeps an experiment going when nobody is connected.
 *
 * The journal says how far an experiment is and the runner (#2471) takes it from there, so the
 * daemon holds only which ones it is running. When it starts, and every few seconds after, it picks
 * up those that have not ended.
 *
 * An experiment runs on the authority of the credential that started it, as any run does. It is
 * asked for again before each trial: once the credential is revoked, expired or narrowed, the trials
 * under way finish and no more start. The experiment is then held, not ended, and goes on when the
 * authority is back. The same happens when an update is waiting for the daemon to become idle.
 */
import { evalJudgeAsk } from "@orrery/agents/ask-agent";
import {
  evalSuiteRevision,
  evalTrialCount,
  ExperimentFold,
  experimentRefusal,
  isOrreryError,
  loadEvalSuites,
  newId,
  OrreryError,
  sha256,
  validateEvalSuite,
  type EvalSuite,
  type ExperimentState,
  type MutationActor,
  type ValidationResult,
  type WorkflowDefinition,
} from "@orrery/core";
import {
  cancelEvalExperiment,
  createExperiment,
  prepareExperiment,
  regradeEvalTrial,
  runEvalExperiment,
  runLeaseResource,
  type EvalEngine,
  type PreparedExperiment,
} from "@orrery/engine";
import {
  EVALS_EXPERIMENTS_LIMIT_DEFAULT,
  EVALS_PAGE_MAX_BYTES,
  EVALS_PROBLEMS_MAX,
  EVALS_SUITES_LIMIT_DEFAULT,
  EVALS_TRIALS_LIMIT_DEFAULT,
  ProtocolFault,
  type EvalExperimentSummaryView,
  type EvalHeldReason,
  type EvalsCancelResult,
  type EvalsExperimentsGetResult,
  type EvalsExperimentsListParams,
  type EvalsExperimentsListResult,
  type EvalsPlanResult,
  type EvalsRegradeParams,
  type EvalsRegradeResult,
  type EvalsStartParams,
  type EvalsStartResult,
  type EvalsSuitesListParams,
  type EvalsSuitesListResult,
  type EvalsTrialsListParams,
  type EvalsTrialsListResult,
} from "@orrery/protocol";
import { lapsed, ownsLease, type ExperimentJournal } from "@orrery/store";
import { basename } from "node:path";
import { authForbidden } from "../auth/errors.js";
import type { Principal } from "../auth/principal.js";
import {
  experimentWorkflows,
  namesItsWorkflows,
  mayReadExperiment,
  mayRunExperiment,
  suiteWorkflows,
  type EvalsCaller,
} from "./access.js";
import { canCompare, reportView, suiteView, summaryView, trialView, variantViews, verdictsOf } from "./views.js";

/** How often a held experiment is looked at again. */
const TICK_MS = 5_000;
/** How long `evals.cancel` waits for the trials under way to stop before it answers. */
const CANCEL_WAIT_MS = 10_000;
/** How long a closing daemon waits for a judge that is still answering. Its trial is graded at the next start. */
const CLOSE_WAIT_MS = 5_000;
/** Changes to one experiment within this time are told once. */
const CHANGE_MS = 500;
/** Journals one `evals.experiments.list` reads at most, for a caller who may see few of them. */
const LIST_READS = 200;

/** What `orrery serve` gives the daemon to run experiments with. */
export interface EvalsSource {
  orchestrator: EvalEngine["orchestrator"];
  generations: EvalEngine["generations"];
  journal: ExperimentJournal;
  /** The configuration's directory, whose `evals/` holds the suites. */
  configDir: string;
  /**
   * False leaves experiments that had not ended alone until somebody starts them again: for a daemon
   * whose recovery has to be asked for.
   */
  pickUp?: boolean | undefined;
  /** Test seams. */
  judge?: NonNullable<EvalEngine["judge"]>;
  tickMs?: number | undefined;
}

/** What the daemon itself knows, which experiments depend on. */
export interface EvalsHost {
  /** False on a `--read-only` daemon: it answers the reads and runs nothing. */
  writable: boolean;
  /** The principal `actor`'s credential gives now, or nothing once it has ended. */
  current: (actor: MutationActor) => Principal | undefined;
  /** Record, durably, whose run `runId` is. A daemon with sign-in executes no run without an owner. */
  attributeRun(runId: string, principalId: string): Promise<void>;
  /** Whether the daemon has stopped taking new work. */
  admissionClosed(): boolean;
}

export interface EvalsChange {
  experimentId: string;
  at: string;
}

interface Loaded {
  state: ExperimentState;
  /** Who started it. Every trial is their run. */
  actor?: MutationActor | undefined;
}

/** One experiment this daemon is working on. */
interface Driver {
  cancel: AbortController;
  settled: Promise<void>;
  /** Trials left to grade again; absent while its trials are run. */
  regrading?: { left: number };
}

/** Thrown out of the runner when no further trial may start. The journal has nothing of it. */
class Held extends Error {}

const refused = (reason: string, message: string, details: Record<string, unknown> = {}): OrreryError =>
  new OrreryError("EXPERIMENT_INVALID", message, { reason, ...details });

const requireWorkflows = (state: ExperimentState): void => {
  if (!namesItsWorkflows(state))
    throw refused("workflows", "the experiment's record does not say which workflows it runs, so nothing more is run", {
      experimentId: state.experimentId,
    });
};

/** The one answer for an experiment that does not exist and for one the caller may not see. */
const missing = (experimentId: string) =>
  refused("missing", `there is no experiment ${experimentId}`, { experimentId });

const noSuite = (suiteId: string) =>
  new OrreryError("EVAL_INVALID", `there is no suite "${suiteId}" in evals/`, {
    issues: [{ path: "", message: "no such suite" }],
    reason: "missing",
  });

const bytes = (value: unknown): number => Buffer.byteLength(JSON.stringify(value), "utf8");

/** The first rows that fit one answer: at least one, so that every page gets on. */
function page<T>(rows: readonly T[], limit: number): T[] {
  let used = 0;
  const kept: T[] = [];
  for (const row of rows) {
    used += bytes(row) + 1;
    if (kept.length === limit || (kept.length && used > EVALS_PAGE_MAX_BYTES - 1024)) break;
    kept.push(row);
  }
  return kept;
}

export class EvalsService {
  /** Experiments that had not ended when last seen. */
  private readonly open = new Set<string>();
  private readonly drivers = new Map<string, Driver>();
  /** Those whose running or grading broke, until somebody asks for it again. */
  private readonly broken = new Set<string>();
  /** Those cancelled here that have not ended yet. The journal is what says so for good. */
  private readonly cancels = new Set<string>();
  private readonly regradesFailed = new Map<string, number>();
  private readonly listeners = new Set<(change: EvalsChange, loaded: Loaded) => void>();
  private readonly telling = new Map<string, NodeJS.Timeout>();
  private readonly stop = new AbortController();
  private timer: NodeJS.Timeout | undefined;
  private looking: Promise<void> | undefined;

  constructor(
    private readonly source: EvalsSource,
    private readonly host: EvalsHost,
  ) {}

  get writable(): boolean {
    return this.host.writable;
  }

  /** Pick up what had not ended, now and every few seconds. */
  start(): void {
    if (!this.host.writable || this.timer || this.stop.signal.aborted) return;
    this.looking = this.source.pickUp === false ? Promise.resolve() : this.findOpen();
    const tick = () => void (this.looking ??= this.pickUp().finally(() => (this.looking = undefined)));
    void this.looking.then(() => {
      this.looking = undefined;
      if (!this.stop.signal.aborted) tick();
    });
    this.timer = setInterval(tick, this.source.tickMs ?? TICK_MS);
    this.timer.unref();
  }

  /**
   * Start no more trials and leave those under way as they are, for the next start. Called before
   * the daemon ends their authority, which would otherwise look like something the trials did.
   */
  async close(): Promise<void> {
    this.stop.abort();
    clearInterval(this.timer);
    for (const timer of this.telling.values()) clearTimeout(timer);
    this.telling.clear();
    await this.looking;
    await within(Promise.all([...this.drivers.values()].map((d) => d.settled)), CLOSE_WAIT_MS);
  }

  // ------------------------------------------------------------------- reads

  async suites(params: EvalsSuitesListParams, caller: EvalsCaller): Promise<EvalsSuitesListResult> {
    const found = (await loadEvalSuites(this.source.configDir))
      // What a file that is no suite would run is not known, so only someone who may see it all is told.
      .filter((f) => ("suite" in f ? caller.reads(suiteWorkflows(f.suite), caller.actor.principalId) : caller.readsAll))
      .filter((f) => params.cursor === undefined || basename(f.file) > params.cursor)
      .sort((a, b) => (basename(a.file) < basename(b.file) ? -1 : 1));
    const limit = params.limit ?? EVALS_SUITES_LIMIT_DEFAULT;
    const shown = found.slice(0, limit);
    const check = await this.checker(shown.flatMap((f) => ("suite" in f ? [f.suite] : [])));
    const suites = page(
      shown.map((f) => suiteView(f, check)),
      limit,
    );
    return { suites, ...(suites.length < found.length ? { nextCursor: suites.at(-1)!.file } : {}) };
  }

  async experiments(params: EvalsExperimentsListParams, caller: EvalsCaller): Promise<EvalsExperimentsListResult> {
    const limit = params.limit ?? EVALS_EXPERIMENTS_LIMIT_DEFAULT;
    const ids = (await this.source.journal.list())
      .reverse()
      .filter((id) => params.cursor === undefined || id < params.cursor);
    const experiments: EvalExperimentSummaryView[] = [];
    const unreadable: string[] = [];
    let read = 0;
    for (const id of ids) {
      if (experiments.length === limit || read === LIST_READS) break;
      read++;
      let loaded: Loaded | undefined;
      try {
        loaded = await this.load(id);
      } catch (error) {
        if (experimentRefusal(error) !== "damaged") throw error;
        if (caller.readsAll) unreadable.push(id);
        continue;
      }
      if (!loaded || !this.visible(loaded, caller)) continue;
      if (params.suiteId !== undefined && loaded.state.suite.id !== params.suiteId) continue;
      experiments.push(await this.summary(loaded));
    }
    return { experiments, unreadable, ...(read < ids.length ? { nextCursor: ids[read - 1]! } : {}) };
  }

  async experiment(experimentId: string, caller: EvalsCaller): Promise<EvalsExperimentsGetResult> {
    const loaded = await this.require(experimentId, caller);
    const { suite, pins } = loaded.state;
    return {
      experiment: {
        ...(await this.summary(loaded)),
        target: suite.target,
        variants: variantViews(suite, pins.workflows),
        limits: suite.limits,
      },
      report: reportView(loaded.state),
    };
  }

  async trials(params: EvalsTrialsListParams, caller: EvalsCaller): Promise<EvalsTrialsListResult> {
    const { state } = await this.require(params.experimentId, caller);
    const verdictOf = verdictsOf(state);
    const start = params.cursor === undefined ? 0 : state.trials.findIndex((t) => t.plan.trialId === params.cursor) + 1;
    if (params.cursor !== undefined && start === 0)
      throw refused("trial", `experiment ${params.experimentId} has no trial ${params.cursor}`, {
        experimentId: params.experimentId,
        trialId: params.cursor,
      });
    const reasons = caller.holds("artifacts.read");
    const matching = state.trials.flatMap((trial, index) => {
      const verdict = verdictOf(trial);
      return (params.caseId === undefined || trial.plan.caseId === params.caseId) &&
        (params.variantId === undefined || trial.plan.variantId === params.variantId) &&
        (params.verdict === undefined || (verdict ?? "unfinished") === params.verdict)
        ? [{ trial, verdict, index }]
        : [];
    });
    const rest = matching.filter(({ index }) => index >= start);
    const limit = params.limit ?? EVALS_TRIALS_LIMIT_DEFAULT;
    const trials = page(
      rest.slice(0, limit).map(({ trial, verdict }) => trialView(state, trial, verdict, reasons)),
      limit,
    );
    return {
      trials,
      total: matching.length,
      ...(trials.length < rest.length ? { nextCursor: trials.at(-1)!.trialId } : {}),
    };
  }

  // ------------------------------------------------------------------ writes

  async plan(suiteId: string, caller: EvalsCaller): Promise<EvalsPlanResult> {
    const { prepared, shown } = await this.prepare(suiteId, caller);
    const { suite, pins, judges } = prepared;
    const { warnings } = (await this.checker([suite]))(suite);
    return {
      experimentId: newId("exp"),
      ...shown,
      ...(suite.name !== undefined ? { suiteName: suite.name } : {}),
      target: suite.target,
      cases: suite.cases.length,
      repeats: suite.repeats,
      variants: variantViews(suite, pins.workflows),
      workspace: suite.workspace,
      limits: suite.limits,
      judges: judges.map((judge) => ({ ...judge })),
      canCompare: canCompare(suite),
      warnings: warnings.slice(0, EVALS_PROBLEMS_MAX).map(({ path, message }) => ({ path, message })),
    };
  }

  async begin(params: EvalsStartParams, caller: EvalsCaller): Promise<EvalsStartResult> {
    const { experimentId } = params;
    caller.requirePerson();
    const leave = this.source.orchestrator.runtimeActivity?.enter("dispatch", true);
    try {
      const before = await this.load(experimentId);
      if (before) return await this.again(before, params, caller);
      const { prepared, shown } = await this.prepare(params.suiteId, caller);
      const changed = (["suiteRevision", "trials", "planRevision"] as const).filter((k) => params[k] !== shown[k]);
      if (changed.length)
        throw new OrreryError(
          "REVISION_STALE",
          "what this would run has changed since it was shown; look at the plan again. Nothing was started",
          { changed, ...shown },
        );
      // The last look at the caller's authority, with nothing awaited between it and the record.
      caller.requireRun(suiteWorkflows(prepared.suite));
      try {
        await createExperiment(this.source, prepared, experimentId);
      } catch (error) {
        // Another call with this id was first.
        const first = experimentRefusal(error) === "exists" ? await this.load(experimentId) : undefined;
        if (first) return await this.again(first, params, caller);
        throw error;
      }
      const made = (await this.load(experimentId))!;
      this.run(made);
      return { experiment: await this.summary(made) };
    } finally {
      leave?.();
    }
  }

  async cancel(experimentId: string, caller: EvalsCaller): Promise<EvalsCancelResult> {
    caller.requirePerson();
    const loaded = await this.require(experimentId, caller);
    const at = this.drivers.get(experimentId);
    if (loaded.state.ended) {
      at?.cancel.abort();
      await at?.settled;
      return { experiment: await this.summary(loaded) };
    }
    // Recorded before it is answered: from here no trial starts, in any process or after a restart.
    try {
      await cancelEvalExperiment(this.source, experimentId, caller.actor);
    } catch (error) {
      if (experimentRefusal(error) !== "ended") throw error;
      return { experiment: await this.summary((await this.load(experimentId))!) };
    }
    this.cancels.add(experimentId);
    this.open.add(experimentId);
    this.broken.delete(experimentId);
    this.changed(loaded);
    const driver = this.drivers.get(experimentId);
    if (driver) driver.cancel.abort();
    // The process that has it ends it; if that one stops first, the next look here does.
    else if (!(await this.elsewhere(loaded.state))) this.run(loaded);
    // One that was being held as it was cancelled has to be taken up once more to be ended.
    const ended = async () => {
      for (let d = this.drivers.get(experimentId); d; d = this.drivers.get(experimentId)) await d.settled;
    };
    await within(ended(), CANCEL_WAIT_MS);
    return { experiment: await this.summary((await this.load(experimentId))!) };
  }

  async regrade({ experimentId, trials }: EvalsRegradeParams, caller: EvalsCaller): Promise<EvalsRegradeResult> {
    caller.requirePerson();
    const loaded = await this.require(experimentId, caller);
    const { state } = loaded;
    // Its judges and what they are sent were shown to whoever started it, and allowed by them alone.
    if (loaded.actor?.principalId !== caller.actor.principalId) throw authForbidden();
    const busy = () => {
      if (this.drivers.has(experimentId))
        throw new OrreryError("RUN_STATE", "the experiment is busy; wait until it is done", { experimentId });
    };
    // Its end is recorded a moment before its driver lets go of it.
    const driver = this.drivers.get(experimentId);
    if (state.ended && driver && !driver.regrading) await driver.settled;
    busy();
    if (!state.ended)
      throw new OrreryError("RUN_STATE", "only an experiment that has ended can be graded again", { experimentId });
    if (await this.elsewhere(state))
      throw new ProtocolFault("RUN_LEASED_ELSEWHERE", "another Orrery process is working on this experiment", {
        experimentId,
      });
    const wanted = new Map(trials.map((t) => [t.trialId, t.round]));
    const known = new Map(state.trials.map((t) => [t.plan.trialId, t]));
    for (const [trialId, round] of wanted) {
      const trial = known.get(trialId);
      if (trial?.status !== "finished")
        throw refused("trial", `trial ${trialId} has nothing to grade: it did not finish`, { experimentId, trialId });
      if (trial.round !== round)
        throw new OrreryError("REVISION_STALE", `trial ${trialId} was graded since; nothing was graded again`, {
          experimentId,
          trialId,
          round: trial.round,
        });
    }
    requireWorkflows(state);
    caller.requireRun(experimentWorkflows(state));
    busy();
    this.gradeAgain(loaded, [...wanted.keys()], () => caller.requireRun(experimentWorkflows(state)));
    return { experiment: await this.summary(loaded) };
  }

  // ----------------------------------------------------------------- changes

  /** The changes `viewer` may hear of, asked as each lands. */
  changesFor(viewer: () => Principal | undefined): {
    onChange(listener: (change: EvalsChange) => void): () => void;
  } {
    return {
      onChange: (listener) => {
        const own = (change: EvalsChange, { state, actor }: Loaded) => {
          const principal = viewer();
          if (principal && mayReadExperiment(principal, experimentWorkflows(state), actor?.principalId))
            listener(change);
        };
        this.listeners.add(own);
        return () => void this.listeners.delete(own);
      },
    };
  }

  private changed(loaded: Loaded): void {
    const { experimentId } = loaded.state;
    if (this.stop.signal.aborted || !this.listeners.size || this.telling.has(experimentId)) return;
    const timer = setTimeout(() => {
      this.telling.delete(experimentId);
      const change = { experimentId, at: new Date().toISOString() };
      for (const listener of this.listeners) listener(change, loaded);
    }, CHANGE_MS);
    timer.unref();
    this.telling.set(experimentId, timer);
  }

  // ------------------------------------------------------------------ running

  private async findOpen(): Promise<void> {
    try {
      for (const id of await this.source.journal.list()) {
        if (this.stop.signal.aborted) return;
        // A damaged journal is left as it is; the list says so.
        const loaded = await this.load(id).catch(() => undefined);
        if (loaded && !loaded.state.ended) this.open.add(id);
      }
    } catch (error) {
      this.warn("experiments that had not ended could not be looked for", {}, error);
    }
  }

  private async pickUp(): Promise<void> {
    for (const id of this.open) {
      if (this.stop.signal.aborted) return;
      if (this.drivers.has(id) || this.broken.has(id)) continue;
      try {
        const loaded = await this.load(id);
        if (!loaded || loaded.state.ended) this.open.delete(id);
        else if (
          loaded.state.cancelling ? !(await this.elsewhere(loaded.state)) : (await this.heldBy(loaded)) === undefined
        )
          this.run(loaded);
      } catch (error) {
        this.warn("an experiment could not be picked up", { experimentId: id }, error);
        this.broken.add(id);
      }
    }
  }

  /** Whether the credential it was started with allows its runs now. */
  private starterMay({ state, actor }: Loaded): boolean {
    const principal = actor && this.host.current(actor);
    return (
      principal !== undefined && namesItsWorkflows(state) && mayRunExperiment(principal, experimentWorkflows(state))
    );
  }

  /** Why no trial of it may start now. */
  private refusal(loaded: Loaded): EvalHeldReason | undefined {
    if (!namesItsWorkflows(loaded.state)) return "stopped";
    if (!this.starterMay(loaded)) return "starter-credential";
    return this.host.admissionClosed() ? "maintenance" : undefined;
  }

  private async heldBy(loaded: Loaded): Promise<EvalHeldReason | undefined> {
    const { experimentId } = loaded.state;
    if (this.drivers.has(experimentId)) return undefined;
    if (await this.elsewhere(loaded.state)) return "another-process";
    if (!this.host.writable) return "read-only";
    const picked = this.open.has(experimentId) && !this.broken.has(experimentId);
    return (loaded.state.cancelling ? undefined : this.refusal(loaded)) ?? (picked ? undefined : "stopped");
  }

  /** Whether a live process other than this one is working on it, or still has a run of its trials. */
  private async elsewhere({ experimentId, trials }: ExperimentState): Promise<boolean> {
    if (this.drivers.has(experimentId)) return false;
    const { leaseHolder, stores } = this.source.orchestrator;
    const { leases } = stores;
    const lease = await leases.get(`experiment:${experimentId}`);
    if (lease && !lapsed(lease)) return true;
    for (const { runId, status } of trials) {
      if (!runId || status !== undefined) continue;
      const run = await leases.get(runLeaseResource(runId));
      if (run && !ownsLease(run, leaseHolder) && !lapsed(run)) return true;
    }
    return false;
  }

  /** Take an experiment as far as it goes, in the background. Every trial is its starter's run. */
  private run(loaded: Loaded): void {
    const { experimentId } = loaded.state;
    const { actor } = loaded;
    if (!actor) return;
    this.open.add(experimentId);
    this.broken.delete(experimentId);
    this.work(loaded, undefined, async (cancel) => {
      if (this.cancels.has(experimentId)) cancel.abort();
      const { journal } = this.source;
      const engine: EvalEngine = {
        ...this.source,
        onTrialRun: async (runId) => {
          await this.host.attributeRun(runId, actor.principalId);
          // A trial recorded as started may be launched only while its starter still may.
          if (!this.starterMay(loaded))
            throw new OrreryError("RUN_STATE", "whoever started the experiment may no longer run its workflows");
        },
        judge: this.judging(() => {
          if (!this.starterMay(loaded)) throw new Held();
        }),
        journal: {
          ...reading(journal),
          append: async (id, event) => {
            if (event.type === "trial.started" && this.refusal(loaded)) throw new Held();
            const appended = await journal.append(id, event);
            this.changed(loaded);
            return appended;
          },
        },
      };
      const state = await runEvalExperiment(engine, experimentId, {
        cancel: cancel.signal,
        stop: this.stop.signal,
      });
      if (!state.ended) return;
      this.open.delete(experimentId);
      this.cancels.delete(experimentId);
    });
  }

  /** Asks judges as usual, but sends one nothing unless `authorize` lets it at that moment. */
  private judging(authorize: () => void): NonNullable<EvalEngine["judge"]> {
    const { judge, orchestrator } = this.source;
    return (material) => {
      const ask =
        judge?.(material) ??
        evalJudgeAsk({
          resolveAgent: (selector) => material.agents.resolve(selector).agent,
          logger: orchestrator.logger,
        });
      return (agent, question, { signal, beforeSend }) =>
        ask(agent, question, {
          signal,
          beforeSend: async () => {
            await beforeSend?.();
            authorize();
          },
        });
    };
  }

  /** Grade finished trials again, one at a time, in the background. */
  private gradeAgain(loaded: Loaded, trialIds: readonly string[], authorize: () => void): void {
    const { experimentId } = loaded.state;
    const regrading = { left: trialIds.length };
    this.regradesFailed.delete(experimentId);
    this.work(loaded, regrading, async (cancel) => {
      const stopped = AbortSignal.any([cancel.signal, this.stop.signal]);
      const { journal } = this.source;
      const engine: EvalEngine = {
        ...this.source,
        judge: this.judging(authorize),
        journal: {
          ...reading(journal),
          append: async (id, event) => {
            const appended = await journal.append(id, event);
            this.changed(loaded);
            return appended;
          },
        },
      };
      for (const trialId of trialIds) {
        if (stopped.aborted) return;
        if (this.host.admissionClosed()) throw new Held();
        authorize();
        await regradeEvalTrial(engine, experimentId, trialId, { cancel: cancel.signal, stop: this.stop.signal });
        regrading.left--;
      }
    });
  }

  private work(loaded: Loaded, regrading: Driver["regrading"], task: (cancel: AbortController) => Promise<void>): void {
    const { experimentId } = loaded.state;
    if (this.drivers.has(experimentId) || this.stop.signal.aborted) return;
    // The daemon is not idle while an experiment runs, not even between two trials.
    const leave = this.source.orchestrator.runtimeActivity?.enter("execution");
    const cancel = new AbortController();
    // Stopped by `Held` or by ending; not by losing the experiment to another process, or by breaking.
    let held = true;
    const settled = task(cancel)
      .catch((error: unknown) => {
        const cancelled = cancel.signal.aborted;
        if (regrading && !cancelled) this.regradesFailed.set(experimentId, regrading.left);
        if (error instanceof Held) return;
        held = false;
        if (isOrreryError(error, "RUN_LEASED")) return;
        this.warn("an experiment stopped", { experimentId }, error);
        if (!regrading) this.broken.add(experimentId);
      })
      .finally(() => {
        this.drivers.delete(experimentId);
        leave?.();
        this.changed(loaded);
        // Cancelled while it was being held: the runner stopped without ending it.
        if (!regrading && held && this.cancels.has(experimentId) && !this.stop.signal.aborted) this.run(loaded);
      });
    this.drivers.set(experimentId, { cancel, settled, ...(regrading ? { regrading } : {}) });
    this.changed(loaded);
  }

  // ----------------------------------------------------------------- helpers

  private async load(experimentId: string): Promise<Loaded | undefined> {
    const events = await this.source.journal.read(experimentId);
    const [created] = events;
    if (created?.type !== "experiment.created") return undefined;
    const fold = new ExperimentFold(experimentId);
    for (const event of events) fold.apply(event);
    return { state: fold.state!, actor: created.actor };
  }

  private visible({ state, actor }: Loaded, caller: EvalsCaller): boolean {
    return caller.reads(experimentWorkflows(state), actor?.principalId);
  }

  private async require(experimentId: string, caller: EvalsCaller): Promise<Loaded> {
    const loaded = await this.load(experimentId).catch((error: unknown) => {
      // Whose it is cannot be read, so only someone who may see every one hears that it is damaged.
      if (experimentRefusal(error) === "damaged" && !caller.readsAll) return undefined;
      throw error;
    });
    if (!loaded || !this.visible(loaded, caller)) throw missing(experimentId);
    return loaded;
  }

  private async summary(loaded: Loaded): Promise<EvalExperimentSummaryView> {
    const { state, actor } = loaded;
    const { experimentId } = state;
    const regrading = this.drivers.get(experimentId)?.regrading;
    const failed = this.regradesFailed.get(experimentId);
    return summaryView(state, actor?.principalId, {
      held: state.ended ? undefined : await this.heldBy(loaded),
      cancelling: state.cancelling !== undefined,
      ...(regrading
        ? { regrading: { state: "running", left: regrading.left } }
        : failed !== undefined
          ? { regrading: { state: "failed", left: failed } }
          : {}),
    });
  }

  /** `evals.start` for an experiment there already is: the same person asking for the same thing. */
  private async again(loaded: Loaded, params: EvalsStartParams, caller: EvalsCaller): Promise<EvalsStartResult> {
    const { state, actor } = loaded;
    const same =
      actor?.principalId === caller.actor.principalId &&
      state.suite.id === params.suiteId &&
      state.pins.suiteRevision === params.suiteRevision &&
      state.trials.length === params.trials;
    if (!same)
      throw refused("exists", "another experiment has this id; look at the plan again", {
        experimentId: params.experimentId,
      });
    if (!state.ended) requireWorkflows(state);
    caller.requireRun(experimentWorkflows(state));
    if (!state.ended && !this.drivers.has(params.experimentId)) {
      this.open.add(params.experimentId);
      this.broken.delete(params.experimentId);
      if ((await this.heldBy(loaded)) === undefined) this.run(loaded);
    }
    return { experiment: await this.summary(loaded) };
  }

  private async prepare(suiteId: string, caller: EvalsCaller): Promise<{ prepared: PreparedExperiment; shown: Shown }> {
    const files = (await loadEvalSuites(this.source.configDir)).filter((f) =>
      "suite" in f ? f.suite.id === suiteId : caller.readsAll && fileStem(f.file) === suiteId,
    );
    const [found] = files;
    if (!found) throw noSuite(suiteId);
    if (!("suite" in found)) throw found.error;
    const { suite } = found;
    const workflows = suiteWorkflows(suite);
    if (!caller.reads(workflows, caller.actor.principalId)) throw noSuite(suiteId);
    caller.requireRun(workflows);
    const prepared = await prepareExperiment(this.source, suite, caller.actor);
    const suiteRevision = evalSuiteRevision(suite);
    const trials = evalTrialCount(suite);
    // The configuration's own id, not only what is shown of it: under the same agent and model a judge
    // can move to another host or account. The commit is left out, since it moves all the time.
    const { configGeneration, workflows: versions } = prepared.pins;
    const rest = { configGeneration, workflows: versions, judges: prepared.judges };
    const planRevision = `sha256:${sha256(JSON.stringify([suiteRevision, trials, rest]))}`;
    return { prepared, shown: { suiteId, suiteRevision, trials, planRevision } };
  }

  /** What the workspace has now, which a suite is checked against. */
  material() {
    const { orchestrator } = this.source;
    const { workflows, agents, templates } = orchestrator.generations?.current ?? orchestrator;
    return { workflows, agents, templates, versions: orchestrator.stores.workflows };
  }

  /** `validateEvalSuite` against what the workspace has now, for these suites. */
  async checker(suites: readonly EvalSuite[]): Promise<(suite: EvalSuite) => ValidationResult> {
    const { agents, templates } = this.material();
    const workflow = await this.definitions(suites.flatMap(namedWorkflows));
    return (suite) =>
      validateEvalSuite(suite, {
        workflow,
        templates,
        hasAgent: (selector) => agents.canResolve(selector),
      });
  }

  /** The definitions a launch of these would run. */
  async definitions(
    named: readonly { id: string; version?: string | undefined }[],
  ): Promise<(id: string, version?: string) => WorkflowDefinition | undefined> {
    const { workflows, versions } = this.material();
    const kept = new Map<string, WorkflowDefinition>();
    for (const { id, version } of named) {
      const definition = version === undefined ? undefined : await versions.get(id, version);
      if (definition) kept.set(JSON.stringify([id, version]), definition);
    }
    return (id, version) => {
      const live = workflows.has(id) ? workflows.get(id) : undefined;
      if (version === undefined) return live;
      return kept.get(JSON.stringify([id, version])) ?? (live?.version === version ? live : undefined);
    };
  }

  private warn(message: string, details: Record<string, unknown>, error: unknown): void {
    this.source.orchestrator.logger.warn(message, {
      ...details,
      error: error instanceof Error ? error.message : String(error),
    });
  }
}

const namedWorkflows = ({ target, variants }: EvalSuite) => [
  ...("workflow" in target ? [{ id: target.workflow, version: target.version }] : []),
  ...variants.flatMap((v) => (v.workflow ? [v.workflow] : [])),
];

type Shown = Pick<EvalsPlanResult, "suiteId" | "suiteRevision" | "trials" | "planRevision">;

const fileStem = (file: string): string => basename(file).replace(/\.[^.]+$/, "");

const reading = (journal: ExperimentJournal): Pick<ExperimentJournal, "read" | "state" | "list"> => ({
  read: (id) => journal.read(id),
  state: (id) => journal.state(id),
  list: () => journal.list(),
});

/** Wait for `work`, but no longer than `ms`. */
async function within(work: Promise<unknown>, ms: number): Promise<void> {
  let timer: NodeJS.Timeout | undefined;
  await Promise.race([work, new Promise((resolve) => (timer = setTimeout(resolve, ms)))]);
  clearTimeout(timer);
}
