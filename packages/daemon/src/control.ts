/**
 * The control model: the methods that write without needing a plan, and the one function the
 * CLI and the daemon both answer a gate through.
 *
 * **One implementation of "answer a gate", not two.** `orrery answer <requestId> <option>` has
 * always been `Orchestrator.answer()` followed by `Orchestrator.resume()`, in that order,
 * with the second skipped by `--no-resume`. `inputs.answer` is the same two calls, and the
 * moment they were written twice they would drift - one of them would forget that a parent
 * parked on a child resumes from the *parent*, or would resume a run it had failed to
 * answer. So `answerAndResume` below is the whole of both, and the CLI command is now a
 * caller of it rather than a second copy.
 *
 * **The lease is the guard, and it is checked first.** A run another *live* process is
 * interpreting is refused immediately with that holder's pid and host, rather than queued
 * behind it: `Orchestrator.run()` would block on the lease until the other process let go,
 * and a client waiting on an HTTP call has no way to tell that from a hang. Refusing loudly
 * with somewhere to go is the only useful answer.
 *
 * **Every gate parks to the log.** The daemon drives runs with `PausingHumanInput`, so a
 * decision or a question is recorded as `human.requested` and the run is parked; it is not
 * held open in memory waiting for a socket. That is what makes answering survive a daemon
 * restart, and it is why `inputs.answer` is a write to a log and a re-drive rather than the
 * resolution of a promise.
 */
import type {
  AnswerGuard,
  CancelGuard,
  LiveAnswerAuthority,
  ExecutionResumeAuthority,
  LiveControlRefused,
  LiveControlRoute,
} from "@orrery/engine";
import {
  OrreryError,
  elicitationOf,
  isOrreryError,
  type HumanInputRequest,
  type RunState,
  type Clock,
  type MutationActor,
  type WorkflowDefinition,
} from "@orrery/core";
import { recordAlwaysDecision, type RecordAlwaysResult } from "@orrery/agents";
import { chosenStandingRules, standingRulePreview } from "./standing-preview.js";
import { dryRunReport, startDryRun, type Orchestrator } from "@orrery/engine";
import {
  ProtocolFault,
  type ClaimsReleaseParams,
  type ClaimsReleaseResult,
  type ClaimView,
  type ConfigDocument,
  type InputsAnswerParams,
  type InputsAnswerResult,
  type RunsCancelParams,
  type RunsControlSessionParams,
  type RunsControlSessionResult,
  type RunsLiveSessionParams,
  type RunsLiveSessionResult,
  type RunsCancelResult,
  type RunsReviewEffectParams,
  type RunsReviewEffectResult,
  type RunsRestoreFilesParams,
  type RunsRestoreFilesResult,
  type RunsResumeParams,
  type RunsResumeResult,
  type RunsStartParams,
  type RunsStartResult,
  type RunSummaryView,
  type SessionNotDeliverable,
  type WorkflowDraftDryRunParams,
  type WorkflowDraftDryRunResult,
} from "@orrery/protocol";
import { agentSessionsByStep, type ReadModel } from "./read-model.js";
import { authForbidden } from "./auth/errors.js";
import { ExecutionAuthorityNarrowed } from "./execution-runtime.js";

export interface AnswerAndResumeOptions {
  actor?: MutationActor | undefined;
  /** The `HumanInputRequest.id` being answered. */
  requestId: string;
  /** An option's `id`, or the free text for a question that offers none. */
  answer: string;
  /**
   * Free text the person wrote beside the answer, recorded on `human.answered` (#238). The
   * run does not branch on it - `answer` is the whole of the decision - but the log now
   * holds the reasoning next to the choice instead of only in whoever's terminal it was
   * typed into.
   */
  note?: string | undefined;
  /** Narrows the search to one run and its descendants; an id is unique without it. */
  runId?: string | undefined;
  /** Re-drive afterwards and return once the run is parked again or finished. Default true. */
  resume?: boolean | undefined;
  /**
   * How to continue. Defaults to `Orchestrator.resume`; `orrery answer` passes
   * `ProgramService.resume`, which additionally mirrors a finished program run onto its
   * Request *document*.
   *
   * That difference used to be a safety rule - a daemon writing documents beside a CLI was
   * exactly #196 - and is now a scope one: the document store re-reads under a lock, so the
   * write would be safe, but mirroring a program run onto a Request is `ProgramService`'s
   * job and the daemon is not running a program. It stays a caller's choice either way.
   */
  resumeWith?: ((runId: string) => Promise<RunState>) | undefined;
  /** Runs under the answer lease after durable acceptance, before any automatic resume. */
  afterAnswer?: ((request: HumanInputRequest, state: RunState) => Promise<void>) | undefined;
  /** Checks under the answer lease before the answer is appended, and its correlation (#474). */
  guard?: AnswerGuard | undefined;
}

/**
 * The exact request an operator alias answers (`operator.answer`): a durable gate or a live
 * turn's ask, by run, step and request. `guard` runs under the run's lease (#474).
 */
export interface OperatorDecisionTarget {
  runId: string;
  requestId: string;
  stepRunId: string;
  kind: "decision" | "live";
  guard?: AnswerGuard | undefined;
}

export interface AnswerAndResumeResult {
  request: HumanInputRequest;
  /** The run once it stopped again. Absent when `resume` was false. */
  state?: RunState | undefined;
}

/** Continuing was refused over who may execute the run, or see it: never over the answer itself. */
function refusedForAuthority(error: unknown): boolean {
  const { code, details } = (error ?? {}) as { code?: unknown; details?: Record<string, unknown> };
  if (code === "RUN_STATE") return details?.executionResumeRequired === true;
  return code === "RUN_NOT_FOUND" || (typeof code === "string" && code.startsWith("AUTH_"));
}

/**
 * Answer an open human-input request and continue the run - the one implementation, called
 * by `orrery answer` and by the daemon's `inputs.answer`.
 *
 * The refusals are classified here rather than left as the engine's one `RUN_STATE`, because
 * a screen has to tell them apart: "somebody answered this a second before you did" hides
 * the card, "that is not an option" is a bug in the client, and "another process holds the
 * lease" is a different machine's problem. `ProtocolFault` carries the codes; a CLI caller
 * that only wants a message reads `.message`, which says the same thing in words.
 */
export async function answerAndResume(orc: Orchestrator, opts: AnswerAndResumeOptions): Promise<AnswerAndResumeResult> {
  const found = await findInput(orc, opts.requestId, opts.runId);
  if (found.request.answer !== undefined || found.request.answeredAt !== undefined)
    throw new ProtocolFault(
      "INPUT_ANSWERED",
      `'${opts.requestId}' was already answered with '${found.request.answer ?? ""}'`,
      { requestId: opts.requestId, runId: found.request.runId, answer: found.request.answer },
    );

  const ids = found.request.options.map((o) => o.id);
  if (ids.length && !ids.includes(opts.answer))
    throw new ProtocolFault("INPUT_OPTION_UNKNOWN", `'${opts.answer}' is not one of: ${ids.join(", ")}`, {
      requestId: opts.requestId,
      runId: found.request.runId,
      options: ids,
    });

  const runId = found.request.runId;
  if (found.request.kind === "permission" || elicitationOf(found.request.context)) {
    const held = (await orc.listLeases()).some((lease) => lease.runId === runId && !lease.lapsed);
    throw new OrreryError(
      "RUN_STATE",
      "answer a live permission or agent question at its owning daemon with its exact identity",
      {
        liveInputState: held ? "owner-unavailable" : "expired",
      },
    );
  }
  if (found.state.run.status !== "paused")
    throw new ProtocolFault(
      "RUN_NOT_WAITING",
      `run ${runId} is ${found.state.run.status}, not parked: it is not waiting for this answer`,
      { runId, status: found.state.run.status },
    );
  await refuseIfLeasedElsewhere(orc, runId);

  const request = await leased(runId, () =>
    orc.answer(opts.requestId, opts.answer, runId, opts.note, opts.afterAnswer, opts.actor, opts.guard),
  );
  if (opts.resume === false) return { request };
  // `resume` walks up to the topmost parked ancestor and re-attaches on the way down, so a
  // gate answered inside a child continues the tree and not just the child.
  const resume = opts.resumeWith ?? ((id: string) => orc.resume(id));
  return { request, state: await resume(runId) };
}

/**
 * The request and the state of the run holding it. Looked up over every request the run
 * knows rather than only the pending ones, so "already answered" can be told from "never
 * existed" - which is the difference between a stale card and a wrong id.
 */
async function findInput(
  orc: Orchestrator,
  requestId: string,
  runId: string | undefined,
): Promise<{ request: HumanInputRequest; state: RunState }> {
  const ids = runId ? [runId] : await orc.listRuns();
  for (const id of ids) {
    let state: RunState;
    try {
      state = await orc.getState(id);
    } catch (e) {
      // A child a parent still points at, whose own log is gone. One missing log must not
      // take down the lookup for every other run - `pendingInputs` is tolerant the same way.
      if (isOrreryError(e, "RUN_NOT_FOUND")) continue;
      throw e;
    }
    const request = state.humanInputs[requestId];
    if (request) return { request, state };
    if (runId) {
      // Scoped to a run means that run *and its descendants*, the same as `inputs.list`.
      for (const step of Object.values(state.steps)) for (const child of step.childRunIds) ids.push(child);
    }
  }
  throw new OrreryError("RUN_STATE", `no human input '${requestId}' in this store`, { requestId, runId });
}

/**
 * Refuse a write to a run some other live process is interpreting, naming that process.
 *
 * A lapsed lease is not a refusal: its holder stopped heartbeating, so the next `run()`
 * takes it over, which is the whole point of the lease having a ttl. This daemon's own
 * lease is not a refusal either - one orchestrator re-acquires its own lease rather than
 * blocking on it, which is what lets a nested `runChild` work at all.
 */
async function refuseIfLeasedElsewhere(orc: Orchestrator, runId: string): Promise<void> {
  const held = (await orc.listLeases()).find((l) => l.runId === runId);
  if (!held || held.lapsed || held.holder === orc.leaseHolder) return;
  throw new ProtocolFault(
    "RUN_LEASED_ELSEWHERE",
    `run ${runId} is being interpreted by pid ${held.pid} on ${held.host}: do it there, or take the lease with 'orrery leases break ${runId} --force'`,
    { runId, holder: held.holder, pid: held.pid, host: held.host, renewedAt: held.renewedAt },
  );
}

/**
 * Run something that drives `runId`, translating the engine's `RUN_LEASED` into the wire's
 * `RUN_LEASED_ELSEWHERE`.
 *
 * `refuseIfLeasedElsewhere` above is a check, and every check of a lease has a race after it:
 * another process can take the lease in the window before the engine takes it, and an operator
 * can take it *away* mid-run (#267). The engine raises `RUN_LEASED` for both, and without this
 * it surfaces as an unclassified INTERNAL fault - the one refusal a client most needs to tell
 * apart, arriving as the one it cannot. `runs.cancel` had this from the start; `runs.start`
 * and `runs.resume` did not, which is the bug this closes.
 */
async function leased<T>(runId: string, drive: () => Promise<T>): Promise<T> {
  try {
    return await drive();
  } catch (e) {
    if (isOrreryError(e, "RUN_LEASED"))
      throw new ProtocolFault("RUN_LEASED_ELSEWHERE", e.message, { runId, ...(e.details ?? {}) });
    throw e;
  }
}

export interface ControlModelOptions {
  orchestrator: Orchestrator;
  /** The projection the results are rendered from; control answers in the read model's shapes. */
  reads: ReadModel;
  /**
   * The permission sidecar an "always" answer appends to
   * (`permissionPolicyPath(configDir)`). Without it, `inputs.answer` refuses `always`
   * rather than honouring the answer once and quietly recording no rule.
   */
  permissionsFile?: string | undefined;
  /**
   * Where an "always" answer's sidecar write is announced (#266). `recordAlwaysDecision`
   * knows nothing about subscriptions, so the push is made here: a config screen watching
   * the sidecar has to see Orrery's own writes and not only the operator's, or it shows a
   * policy that was true a moment ago. `ConfigModel` is what satisfies this.
   */
  config?: ConfigAnnouncer | undefined;
  /** Defaults to the orchestrator's own clock, so a test can pin every `asOf`. */
  clock?: Clock | undefined;
}

/** The half of `ConfigModel` the control model needs: "that document moved, tell the clients". */
export interface ConfigAnnouncer {
  announce(document: ConfigDocument): Promise<void>;
}

/**
 * The five writing methods that need no plan, over one orchestrator holding one lease per run.
 * Four drive a run; `claims.release` takes a work item back from one.
 */
export class ControlModel {
  get executionOrchestrator() {
    return this.orc;
  }
  private readonly orc: Orchestrator;
  /**
   * The unfinished dry-run roots this process found when it started (#183): the only runs the
   * interrupted-run sweep, and its retry, may cancel. Taken before this process creates any dry
   * run of its own - `dryRun` waits for it - so a root this process creates is never in it.
   */
  private interruptedDryRuns: Promise<string[]> | undefined;
  private readonly reads: ReadModel;
  private readonly permissionsFile: string | undefined;
  private readonly config: ConfigAnnouncer | undefined;
  private readonly clock: Clock;

  constructor(opts: ControlModelOptions) {
    this.orc = opts.orchestrator;
    this.reads = opts.reads;
    this.permissionsFile = opts.permissionsFile;
    this.config = opts.config;
    this.clock = opts.clock ?? opts.orchestrator.clock;
  }

  get supportsLiveInputs(): boolean {
    return this.orc.liveInput !== undefined;
  }

  /**
   * `inputs.answer`: record the answer and continue the run.
   *
   * `always` additionally appends the standing rule the answer justifies to the workspace
   * permission sidecar (ADR 0009), and the result carries `recordAlwaysDecision`'s own
   * `added` / `alreadyPresent` / `refused` verbatim - a button that promises "Orrery will not
   * ask again" has to be able to check whether that is true, and `refused` is the case where
   * it is not: nothing generalised, so the answer held for this one call.
   */
  async answerInput(
    params: InputsAnswerParams,
    actor?: MutationActor,
    authority?: LiveAnswerAuthority,
    expected?: OperatorDecisionTarget,
  ): Promise<InputsAnswerResult> {
    const candidate = await findInput(this.orc, params.requestId, params.runId);
    if (
      expected &&
      (candidate.request.runId !== expected.runId ||
        candidate.request.id !== expected.requestId ||
        candidate.request.stepRunId !== expected.stepRunId ||
        // "live" is what an agent's turn holds open: a permission ask or its question (#1133).
        (expected.kind === "live"
          ? candidate.request.kind !== "permission" && !elicitationOf(candidate.request.context)
          : candidate.request.kind !== expected.kind))
    )
      throw new OrreryError("RUN_STATE", "The exact decision is no longer available");
    // The coordinator never answers a permission ask (ADR 0014): refused here, at the receiving
    // side, from this daemon's own input record, whatever the action gate checked before (#1885).
    if (actor?.via && candidate.request.kind === "permission") throw authForbidden();
    // A permission ask and an agent's question (#1133) are both answered into the live turn.
    if (candidate.request.kind === "permission" || elicitationOf(candidate.request.context)) {
      return this.answerLive(params, candidate.request, candidate.state, authority);
    }
    if (params.live) throw new OrreryError("RUN_STATE", "a durable gate has no live callback");
    let permission: RecordAlwaysResult | undefined;
    // Resolve the standing grant without writing; invalid grant prerequisites must not
    // consume even the one-time answer. The engine rechecks the exact gate under its lease.
    if (params.always) {
      const found = await findInput(this.orc, params.requestId, params.runId);
      await this.prepareAlways(params, found.request, found.state);
    }
    const { request, state } = await answerAndResume(this.orc, {
      actor,
      requestId: params.requestId,
      answer: params.optionId,
      ...(params.runId ? { runId: params.runId } : {}),
      ...(params.note ? { note: params.note } : {}),
      resume: params.resume,
      ...(expected?.guard ? { guard: expected.guard } : {}),
      resumeWith: async (runId) => {
        try {
          return this.orc.liveInput?.withResumeAuthority
            ? await this.orc.liveInput.withResumeAuthority(runId, undefined, () => this.orc.resume(runId))
            : await this.orc.resume(runId);
        } catch (error) {
          if (!refusedForAuthority(error)) throw error;
          // The answer is durable whatever refused the attachment, so the refusal always says so
          // and is never the bare denial, which reads as a refused answer (#409). Only the run's
          // own principal is told that its credential was narrowed rather than gone.
          const narrowed = error instanceof ExecutionAuthorityNarrowed && error.concerns(actor?.principalId);
          throw new OrreryError(
            "RUN_STATE",
            narrowed
              ? "answer recorded; the credential running this run no longer has the grants it needs, so resume the run explicitly with one that does"
              : "answer recorded; resume the run explicitly with current launch authority",
            {
              executionResumeRequired: true,
              ...(narrowed ? { executionDenied: "AUTH_FORBIDDEN" } : {}),
              runId,
              requestId: params.requestId,
              answerRecorded: true,
            },
          );
        }
      },
      ...(params.always
        ? {
            afterAnswer: async (request: HumanInputRequest, state: RunState) => {
              try {
                permission = await recordAlwaysDecision(await this.prepareAlways(params, request, state));
              } catch {
                throw new OrreryError(
                  "INTERNAL",
                  "the one-time answer was recorded, but its standing permission could not be saved; the run remains paused",
                  { runId: request.runId, requestId: request.id, answerRecorded: true },
                );
              }
              if (permission.added.length > 0) await this.config?.announce("permissions");
            },
          }
        : {}),
    });
    return {
      requestId: request.id,
      runId: request.runId,
      answer: request.answer ?? params.optionId,
      ...(permission ? { permission } : {}),
      ...(state ? { run: await this.runView(request.runId) } : {}),
      asOf: this.clock.isoNow(),
    };
  }

  private async answerLive(
    params: InputsAnswerParams,
    request: HumanInputRequest,
    state: RunState,
    authority?: LiveAnswerAuthority,
  ): Promise<InputsAnswerResult> {
    if (!authority) throw new OrreryError("NOT_SUPPORTED", "live answers require current server-bound authority");
    if (
      !params.live ||
      params.live.runId !== request.runId ||
      params.live.stepRunId !== request.stepRunId ||
      params.live.requestId !== request.id
    )
      throw new OrreryError("RUN_STATE", "the exact live decision identity is required");
    await authority.authorize(params.live, Boolean(params.always));
    if (!this.orc.liveInput) {
      const held = (await this.orc.listLeases()).find((lease) => lease.runId === request.runId && !lease.lapsed);
      throw new OrreryError("RUN_STATE", "live permission callback cannot be delivered here", {
        liveInputState: held ? "owner-unavailable" : "expired",
      });
    }
    if (!params.resume)
      throw new OrreryError("NOT_SUPPORTED", "a live answer delivers to the original turn; no-resume is not supported");
    const always = params.always ? await this.prepareAlways(params, request, state) : undefined;
    let permission: RecordAlwaysResult | undefined;
    await this.orc.liveInput.port.answer(
      {
        target: params.live,
        optionId: params.optionId,
        ...(params.note ? { note: params.note } : {}),
        standing: Boolean(always),
      },
      authority,
      always
        ? async () => {
            permission = await recordAlwaysDecision(always);
            if (permission.added.length) await this.config?.announce("permissions");
          }
        : undefined,
    );
    return {
      requestId: request.id,
      runId: request.runId,
      answer: params.optionId,
      ...(permission ? { permission } : {}),
      run: await this.runView(request.runId),
      asOf: this.clock.isoNow(),
    };
  }

  /**
   * `runs.resume`: re-drive a parked run here, under this daemon's lease, until it stops again.
   *
   * `refuseIfLeasedElsewhere` is the fast refusal with a pid in it; `leased()` is the one that
   * catches the race it cannot close. The lease can be taken between that check and the
   * engine's own, and it can be taken *away* while the run is being driven, and both come back
   * as an engine `RUN_LEASED` that a screen cannot branch on until it is a `ProtocolFault`.
   */
  async resumeRun(params: RunsResumeParams, authority?: ExecutionResumeAuthority): Promise<RunsResumeResult> {
    const state = await this.orc.getState(params.runId);
    if (isFinished(state))
      throw new ProtocolFault("RUN_NOT_WAITING", `run ${params.runId} is ${state.run.status}: it has finished`, {
        runId: params.runId,
        status: state.run.status,
      });
    await refuseIfLeasedElsewhere(this.orc, params.runId);
    await leased(params.runId, () =>
      this.orc.liveInput?.withResumeAuthority
        ? this.orc.liveInput.withResumeAuthority(params.runId, authority, () => this.orc.resume(params.runId))
        : this.orc.resume(params.runId),
    );
    return { run: await this.runView(params.runId), asOf: this.clock.isoNow() };
  }

  /**
   * `runs.cancel`: close the run and everything under it.
   *
   * `Orchestrator.cancel` takes the lease itself before it appends - cancelling a run is
   * still writing to its log - so the check here is only about refusing *fast* and with the
   * holder's pid, rather than raising the engine's `RUN_LEASED` with a message a screen
   * cannot branch on.
   */
  async cancelRun(params: RunsCancelParams, actor?: MutationActor, guard?: CancelGuard): Promise<RunsCancelResult> {
    await refuseIfLeasedElsewhere(this.orc, params.runId);
    await leased(params.runId, () => this.orc.cancel(params.runId, params.reason, actor, guard));
    return { run: await this.runView(params.runId), asOf: this.clock.isoNow() };
  }

  /**
   * `runs.liveSession` (#1144): the live session a running step holds in this process, with
   * its controls and what it reports now; `null` when it holds none here.
   */
  async liveSession(params: RunsLiveSessionParams): Promise<RunsLiveSessionResult> {
    // Refuses a run that does not exist, as every run read does.
    await this.orc.getState(params.runId);
    const session = await this.orc.liveSessions.view(params.runId, params.stepRunId);
    return { session: session ?? null, asOf: this.clock.isoNow() };
  }

  /**
   * `runs.controlSession` (#1144): apply a live control to the step's session in this process.
   * The engine records it in the run's log with the verified actor.
   */
  async controlSession(
    params: RunsControlSessionParams,
    actor?: MutationActor,
    route?: LiveControlRoute,
  ): Promise<RunsControlSessionResult> {
    const { record, delivery, refused } = await this.orc.liveSessions.control(
      params.runId,
      params.stepRunId,
      params.sessionId,
      params.control,
      actor,
      route,
    );
    // #1888: a steer the step's live delivery refused went nowhere. The operator's route answers
    // `not-deliverable` with why; a client's own call is refused, as any control the step refuses.
    if (refused) {
      if (!route)
        throw new OrreryError(
          refused.code === "RUN_STATE" ? "RUN_STATE" : "NOT_SUPPORTED",
          `the guidance was not delivered: ${refused.reason}`,
          { runId: params.runId, stepRunId: params.stepRunId },
        );
      return { record, asOf: this.clock.isoNow(), delivery: refusedDelivery(refused) };
    }
    // 2.86 (#1887): a steer says where the words went, as the route answered it.
    return { record, asOf: this.clock.isoNow(), ...(delivery ? { delivery: { outcome: delivery } } : {}) };
  }

  /**
   * Why this daemon holds no live session for the step (#1887), in the order a person can act on:
   * the run ended; another process drives it; it is parked at a gate or a wait (answer, revise or
   * continue it instead); or the step holds no session that takes live controls here. Called by
   * the operator only after `runs.liveSession` answered `null` for the same caller.
   */
  async sessionAbsence(runId: string, stepRunId: string): Promise<SessionNotDeliverable> {
    const absent = (
      reason: SessionNotDeliverable["reason"],
      message: string,
      use?: SessionNotDeliverable["use"],
    ): SessionNotDeliverable => ({ outcome: "not-deliverable", reason, message, ...(use ? { use } : {}) });
    const state = await this.orc.getState(runId);
    if (isFinished(state)) return absent("finished", `run ${runId} has finished; nothing is running to take it`);
    const held = (await this.orc.listLeases()).find((l) => l.runId === runId);
    if (held && !held.lapsed && held.holder !== this.orc.leaseHolder)
      return absent(
        "owner-unavailable",
        "owner unavailable: another process drives this run, and its sessions are not in this daemon",
      );
    const status = state.run.status;
    const step = state.steps[stepRunId];
    if (status === "waiting" || status === "paused")
      return absent(
        "parked",
        "the run is parked at a gate or a wait and no session is open: answer its gate (respond_to_approval), revise a revision-enabled gate (revise_input), or continue the run (continue_run)",
        ["respond_to_approval", "revise_input", "continue_run"],
      );
    return absent(
      "no-live-session",
      step?.status === "running"
        ? `step ${stepRunId} runs on an agent session that takes no live controls`
        : `step ${stepRunId} is not running`,
    );
  }

  /**
   * `runs.reviewEffect` (#357): record an operator's review of a step attempt that may have
   * acted outside Orrery and never finished. The engine takes the run's lease and appends one
   * `step.effect.reviewed`; `abandon` also ends the run there. It drives nothing: resuming or
   * starting a checkpoint attempt is a separate call.
   */
  async reviewEffect(params: RunsReviewEffectParams, actor?: MutationActor): Promise<RunsReviewEffectResult> {
    await refuseIfLeasedElsewhere(this.orc, params.runId);
    await leased(params.runId, () =>
      this.orc.reviewEffect(params.runId, params.stepRunId, params.decision, {
        ...(actor ? { actor } : {}),
        ...(params.note ? { note: params.note } : {}),
      }),
    );
    return { run: await this.runView(params.runId), asOf: this.clock.isoNow() };
  }

  /**
   * `runs.restoreFiles` (#1139): restore the files Claude's edit tools changed in an interrupted
   * step to its file checkpoint, under the run's lease. Nothing is written unless every file
   * still holds what Claude's last edit of it left; see the engine's `file-restore.ts`.
   */
  async restoreFiles(params: RunsRestoreFilesParams, actor?: MutationActor): Promise<RunsRestoreFilesResult> {
    await refuseIfLeasedElsewhere(this.orc, params.runId);
    const { restore } = await leased(params.runId, () =>
      this.orc.restoreFiles(params.runId, params.stepRunId, {
        ...(actor ? { actor } : {}),
        ...(params.exclusive === true ? { exclusive: true } : {}),
      }),
    );
    return {
      run: await this.runView(params.runId),
      asOf: this.clock.isoNow(),
      restore: {
        outcome: restore.outcome,
        files: restore.files,
        ...(restore.skippedLinks !== undefined ? { skippedLinks: restore.skippedLinks } : {}),
        notRestored: restore.notRestored.length,
        ...(restore.reason !== undefined ? { reason: restore.reason } : {}),
      },
    };
  }

  /**
   * `runs.start`: create a run and drive it here until it parks or finishes.
   *
   * A workflow and its vars, with optional existing Request/work-item associations checked
   * by the orchestrator before admission. It never creates a Request; requests.submit is
   * the separate application service for decomposition/program admission.
   */
  async settleAdmitted(runId: string): Promise<RunsStartResult> {
    const state = await this.orc.getState(runId);
    if (state.run.status === "created" || state.run.status === "running")
      await leased(runId, () => this.orc.run(runId));
    return { runId, run: await this.runView(runId), asOf: this.clock.isoNow() };
  }

  async startRun(
    params: RunsStartParams,
    attributeStartedRun?: (runId: string) => void | Promise<void>,
    actor?: MutationActor,
  ): Promise<RunsStartResult> {
    const release = this.orc.runtimeActivity?.enter("dispatch", true);
    try {
      const captured = await this.orc.generations?.captureLaunch({
        purpose: "workflow",
        workflowId: params.workflowId,
        ...(params.workflowVersion ? { workflowVersion: params.workflowVersion } : {}),
        ...(params.expectedWorkflowRevision ? { expectedWorkflowRevision: params.expectedWorkflowRevision } : {}),
        ...(params.expectedConfigGeneration ? { expectedConfigGeneration: params.expectedConfigGeneration } : {}),
      });
      if (params.expectedConfigGeneration && !captured)
        throw new OrreryError("NOT_SUPPORTED", "configuration generations are unavailable");
      const start = captured ? captured.startRun.bind(captured) : this.orc.startRun.bind(this.orc);
      const runId = await start({
        ...(actor ? { actor } : {}),
        workflowId: params.workflowId,
        vars: params.vars,
        ...(params.workflowVersion ? { workflowVersion: params.workflowVersion } : {}),
        ...(params.expectedWorkflowRevision ? { expectedWorkflowRevision: params.expectedWorkflowRevision } : {}),
        ...(params.requestId ? { requestId: params.requestId } : {}),
        ...(params.workItemId ? { workItemId: params.workItemId } : {}),
      });
      // Persist the exact call/run ownership before execution can emit agent or child events.
      await attributeStartedRun?.(runId);
      // A run this daemon has just created cannot be leased by anyone else *yet*, but it can be
      // by the time `run` reaches `execute`, and the lease can be taken away mid-run (#267).
      // Either way the engine raises `RUN_LEASED`, and an unmapped one reaches the client as an
      // INTERNAL fault with no run id on it.
      await leased(runId, () => this.orc.run(runId));
      return { runId, run: await this.runView(runId), asOf: this.clock.isoNow() };
    } finally {
      release?.();
    }
  }

  /**
   * `workflowDrafts.dryRun` (#183): simulate one exact draft definition with fixtures and answer
   * once the tree has stopped. Bounded by the dry run's step budget, so it waits like
   * `runs.start` does. Nothing outside Orrery is touched; see the engine's dry-run.ts.
   */
  async dryRun(
    definition: WorkflowDefinition,
    draftRevision: number,
    params: Pick<WorkflowDraftDryRunParams, "vars" | "fixtures" | "maxSteps">,
    actor?: MutationActor,
    bound: {
      /** The caller's current authority, rechecked immediately before the simulation is created. */
      authorize?: () => Promise<void>;
      /** Persist who owns the root before anything drives it, as `runs.start` does. */
      attributeStartedRun?: (runId: string) => void | Promise<void>;
      /**
       * Makes the simulation, authority check included, inside the source's own critical section
       * (the draft's lock): `bind` is asked after the authority check, synchronously, the last thing
       * before the run is made. Only the making is inside it; the simulation is driven after.
       */
      admit?: <T>(create: (bind: () => void) => Promise<T>) => Promise<T>;
    } = {},
  ): Promise<WorkflowDraftDryRunResult> {
    const release = this.orc.runtimeActivity?.enter("dispatch", true);
    try {
      // Roots this process creates must never be mistaken for ones a stopped daemon left behind:
      // wait for the startup list, or - when no sweep has started - settle it as empty, the safe side.
      this.interruptedDryRuns ??= Promise.resolve([]);
      await this.interruptedDryRuns.catch(() => undefined);
      const attribute = bound.attributeStartedRun;
      const create = async (bind?: () => void) => {
        await bound.authorize?.();
        bind?.();
        return startDryRun(this.orc, {
          ...(attribute ? { beforeDrive: async (runId: string) => void (await attribute(runId)) } : {}),
          definition,
          draftRevision,
          ...(params.vars ? { vars: params.vars } : {}),
          ...(params.fixtures ? { fixtures: params.fixtures } : {}),
          ...(params.maxSteps !== undefined ? { maxSteps: params.maxSteps } : {}),
          ...(actor ? { actor } : {}),
        });
      };
      // Made (and attributed) inside the admission; driven to the end outside it.
      const handle = bound.admit ? await bound.admit(create) : await create();
      await handle.done;
      return {
        runId: handle.runId,
        run: await this.runView(handle.runId),
        report: await dryRunReport(this.orc, handle.runId),
        // Only this caller's answer carries the rendered prompts; nothing durable does (#1380).
        simulatedPrompts: handle.simulatedPrompts(),
        asOf: this.clock.isoNow(),
      };
    } finally {
      release?.();
    }
  }

  /**
   * End the dry runs a previous daemon left unfinished (#183). A dry run is driven only by the
   * process that started it, so one that outlived its process can never finish: left alone it
   * would count as unfinished work forever. Each root is cancelled, children with it; one still
   * leased by the dead process is tried again once its lease has lapsed. Best effort.
   *
   * Only the roots found unfinished on the first call are ever candidates, for this call, a later
   * one and the retry alike. The list is taken synchronously-first, before any dry run this
   * process starts (which waits for it), so a new simulation - created but not yet attributed or
   * leased - is never cancelled as if another daemon had left it.
   */
  async settleInterruptedDryRuns(retryAfterMs = 65_000, candidates?: readonly string[]): Promise<string[]> {
    this.interruptedDryRuns ??= this.unfinishedDryRunRoots();
    const roots = candidates ?? (await this.interruptedDryRuns);
    const settled: string[] = [];
    const leased: string[] = [];
    for (const runId of roots) {
      const summary = await this.orc.getSummary(runId);
      if (summary.status === "completed" || summary.status === "failed" || summary.status === "cancelled") continue;
      try {
        await this.orc.cancel(runId, "interrupted: the daemon stopped while this dry run was running");
        settled.push(runId);
      } catch (error) {
        if (error instanceof OrreryError && error.code === "RUN_LEASED") leased.push(runId);
      }
    }
    if (leased.length && retryAfterMs > 0)
      setTimeout(() => void this.settleInterruptedDryRuns(0, leased).catch(() => undefined), retryAfterMs).unref();
    return settled;
  }

  private async unfinishedDryRunRoots(): Promise<string[]> {
    const roots: string[] = [];
    for (const runId of await this.orc.listRuns()) {
      const first = (await this.orc.stores.events.readRange(runId, { limit: 1 }))[0];
      if (first?.type !== "run.created" || !first.payload.dryRun || first.payload.parentRunId) continue;
      const summary = await this.orc.getSummary(runId);
      if (summary.status !== "completed" && summary.status !== "failed" && summary.status !== "cancelled")
        roots.push(runId);
    }
    return roots;
  }

  /**
   * `claims.release`: take a work item away from the run that claimed it (#88).
   *
   * It lives with the run controls rather than with the plan writes, because `handshake.ts`
   * puts it in `CONTROL_METHODS` and because it needs nothing from `PlanService`: it is
   * `Orchestrator.releaseClaim`, a compare-and-delete against the claim store, plus the run
   * projection's `ClaimView`. A control daemon over a store with no plan in it answers it,
   * which is what advertising `runs.control` promises.
   *
   * `Orchestrator.releaseClaim` is the whole of the rule - it refuses while the owner could
   * still resume unless `force`, and it compares and deletes against the incumbent it
   * inspected, so a claim another run took in the meantime survives. What is added here is
   * the `ClaimView` the wire speaks and the note `orrery claims release` prints: the claim
   * decides who may *launch* the item, and an item left `in-progress` by a dead run's log is
   * still treated as running by the scheduler until that status changes.
   */
  async releaseClaim(params: ClaimsReleaseParams): Promise<ClaimsReleaseResult> {
    const asOf = this.clock.isoNow();
    // The claim as `claims.list` would have shown it, taken before the release, because
    // afterwards there is no claim to project.
    const before = await this.reads.claimsList({ workItemId: params.workItemId });
    const released = await this.orc.releaseClaim(params.workItemId, { force: params.force });
    const claim: ClaimView = before.claims[0] ?? {
      workItemId: released.workItemId,
      branch: released.branch,
      claimedAt: released.at,
      owner: { runId: released.runId, status: "stale", missing: true, releasable: true },
      ...(released.stepRunId ? { stepRunId: released.stepRunId } : {}),
    };
    const item = await this.orc.stores.workItems.get(params.workItemId);
    const note =
      item?.status === "in-progress"
        ? `${params.workItemId} is still in-progress${item.runId ? ` (run ${item.runId})` : ""}; the plan scheduler treats it as running until that status changes`
        : undefined;
    return { claim, ...(note ? { note } : {}), asOf };
  }

  // ------------------------------------------------------------------ pieces

  /** Results speak the read model's shapes, so a client folds one status vocabulary, not two. */
  private async runView(runId: string): Promise<RunSummaryView> {
    return (await this.reads.runsGet({ runId })).run;
  }

  /** Prepare a grant without touching the sidecar; persist only after exact gate acceptance. */
  private async prepareAlways(
    params: InputsAnswerParams,
    request: HumanInputRequest,
    state: RunState,
  ): Promise<Parameters<typeof recordAlwaysDecision>[0]> {
    if (!this.permissionsFile)
      throw new OrreryError(
        "NOT_SUPPORTED",
        "this daemon serves no workspace configuration: there is nowhere to record a standing permission",
        { requestId: params.requestId },
      );
    if (request.kind !== "permission")
      throw new OrreryError("NOT_SUPPORTED", `'${params.requestId}' is a ${request.kind}, not a permission ask`, {
        requestId: params.requestId,
        kind: request.kind,
      });
    // Which way the standing rule goes is the client's to state (#160), but the one-time
    // answer has to go the same way: an "always deny" sent with an allow option would let this
    // call through while forbidding the next ones. Where the ask marks its rejections
    // (`destructive`, from ACP's option kinds), the two must agree. An ask recorded before
    // options carried the mark cannot be checked and is taken as stated.
    const chosen = request.options.find((option) => option.id === params.optionId);
    const marked = request.options.some((option) => option.destructive === true);
    const decision = params.always!.decision;
    if (decision === "allow" ? chosen?.destructive === true : marked && chosen?.destructive !== true)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `an "always ${decision}" must answer with ${decision === "deny" ? "a deny" : "an allow"} option; '${params.optionId}' goes the other way`,
        { requestId: params.requestId, optionId: params.optionId },
      );
    const toolCall = request.context["toolCall"];
    if (!toolCall || typeof toolCall !== "object")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `'${params.requestId}' recorded no tool call: there is nothing to derive a rule from`,
        { requestId: params.requestId },
      );
    // `derivePermissionRules` reads the tool call and nothing else off the request, so the
    // session id and the options it never looks at are not worth reconstructing from a log.
    const asRequest = { sessionId: "", toolCall, options: [] } as unknown as Parameters<
      typeof recordAlwaysDecision
    >[0]["request"];
    // A lifetime is a duration from now on the daemon's own clock (#702): the client's clock
    // never decides when a grant ends. Stamped here, before the answer is accepted, so the
    // rule cannot outlive what the person chose by however long acceptance took.
    // Save exactly the rule the person reviewed, or nothing (#702). The preview `inputs.list`
    // showed is derived again here, from the same recorded tool call, workspace and agent, and
    // its reference must match the one the client echoes. A different rule now - another
    // agent, another workspace, a changed derivation - is refused before anything is answered,
    // so the person reviews again. The one-time answer without `always` never comes here.
    const agentId = await this.agentForStep(request.runId, request.stepRunId);
    const preview = standingRulePreview(request, state, agentId, decision);
    if (!preview || !("rules" in preview))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `no standing rule can be saved for '${params.requestId}'${preview && "refused" in preview ? `: ${preview.refused.detail}` : ""}; answer it once instead`,
        { requestId: params.requestId },
      );
    if (params.always!.previewRef === undefined)
      throw new OrreryError(
        "NOT_SUPPORTED",
        "an always answer must name the standing rule preview it saves (protocol 2.8); review the rule and answer again",
        { requestId: params.requestId },
      );
    const saved = chosenStandingRules(preview, params.always!.previewRef);
    if (saved === undefined)
      throw new OrreryError("CONFIG_STALE", "the standing rule changed since it was shown; review it again", {
        requestId: params.requestId,
        previewRef: params.always!.previewRef,
      });
    const durationMs = params.always!.durationMs;
    const at = this.clock.now();
    return {
      file: this.permissionsFile,
      agentId,
      request: asRequest,
      decision: params.always!.decision,
      workspaceCwd: state.run.workspace.cwd,
      // A wider rule the person picked is written as shown; the exact one is derived again.
      ...(saved.broader ? { rules: saved.rules } : {}),
      ...(durationMs === undefined
        ? {}
        : {
            expiresAt: new Date(at + durationMs).toISOString(),
            // One instant stamps `addedAt` and the expiry, so the rule lasts exactly what was chosen.
            now: () => new Date(at),
          }),
    };
  }

  /**
   * Which agent asked. `agent.session.opened` is the only event that records it, and a
   * permission ask always has one: an `ask` reaches a person only through a live session.
   *
   * The scan itself is `agentSessionsByStep` in the read model, shared with `inputs.list`,
   * which needs the same answer to say who is blocked (#248). A standing rule written here
   * has to belong to the agent the card named, and one scan is how that stays true.
   */
  private async agentForStep(runId: string, stepRunId: string): Promise<string> {
    const session = (await agentSessionsByStep(this.orc, runId)).get(stepRunId);
    if (!session)
      throw new OrreryError("AGENT_NOT_FOUND", `no agent session recorded for step ${stepRunId}`, { runId, stepRunId });
    return session.agentId;
  }
}

function isFinished(state: RunState): boolean {
  const s = state.run.status;
  return s === "completed" || s === "failed" || s === "cancelled";
}

/**
 * A steer the step's live delivery refused (#1888), as `not-deliverable`: nothing was sent and
 * nothing is held. A step whose session could not take it any more holds no live session for it
 * (`no-live-session`); every other refusal (the node or route does not take it, or the step took
 * its bounded steers) is `not-supported`, with the delivery's own words saying which.
 */
export function refusedDelivery(refused: LiveControlRefused): SessionNotDeliverable {
  return {
    outcome: "not-deliverable",
    reason: refused.code === "RUN_STATE" ? "no-live-session" : "not-supported",
    message: `not delivered: ${refused.reason}`.slice(0, 400),
  };
}
