/**
 * A run's turn limit (#2443, incubating flag `one-off-workflows`): how many prompts a run and every
 * child run below it may send to agents before a person is asked whether it may go on.
 *
 * The limit is recorded in the private execution inputs of the run it was admitted with, and each
 * child run inherits it from its parent's record. The count lives in the execution store as one
 * write-once record per turn, `run-turn:<run>:<n>`, written just before the prompt is. Taking a
 * number is therefore atomic across parallel branches, child runs and processes, and a restart
 * reads the same count. A turn whose prompt then never left (a crash or an error in between) stays
 * counted: the count can be ahead of the prompts sent, never behind.
 *
 * A person's "go on" is recorded once per limit reached, `run-turn-more:<run>:<allowed>`, so
 * branches that ask at the same limit, and an answer read twice, add the stated turns once.
 *
 * A stop is recorded once for the whole tree, `run-turn-stop:<run>`, and wins over any turns left:
 * no turn is taken after it, and it is read again as each prompt is handed over, so a turn taken
 * earlier is not sent. A prompt an agent already has is not recalled.
 */
import type { AgentSession } from "@orrery/agents";
import { OrreryError, type GateOptionInput } from "@orrery/core";
import type { ExecutionInputs, ExecutionStore } from "@orrery/store";
import { askHumanInput, type HumanInputPort } from "./human-input.js";
import type { StepContext } from "./executors/types.js";

/** The most turns a run may be admitted with. */
export const RUN_TURN_LIMIT_MAX = 1000;

/** The option that lets the run go on; any other answer, or none, stops it. */
export const TURN_LIMIT_CONTINUE = "continue";
export const TURN_LIMIT_STOP = "stop";

/** The limit as a run's execution inputs record it. */
export type RecordedTurnLimit = NonNullable<ExecutionInputs["turnLimit"]>;

export interface TurnLimitState {
  /** The limit the run was admitted with, and how many turns each "go on" adds. */
  max: number;
  /** How many turns the run may take in all, with every "go on" so far. */
  allowed: number;
  used: number;
  /** A person (or an unattended run) stopped it at the limit. */
  stopped: boolean;
}

/** What an agent step asks of the limit; `StepContext.turnLimit`, absent on a run without one. */
export interface StepTurnLimit {
  /** Before the step does anything: ask, when no turn is left. */
  hold(): Promise<void>;
  /** Whether a turn may be taken now: one is left, and the tree was not stopped. */
  hasRoom(): Promise<boolean>;
  /** Count one turn, immediately before its prompt is recorded and sent; asks when none is left. */
  take(): Promise<void>;
}

const turnKey = (limit: RecordedTurnLimit, n: number) => `run-turn:${limit.countRunId}:${n}`;
const moreKey = (limit: RecordedTurnLimit, allowed: number) => `run-turn-more:${limit.countRunId}:${allowed}`;
const stopKey = (limit: RecordedTurnLimit) => `run-turn-stop:${limit.treeRunId}`;

/** Refuse a limit no run may be admitted with. */
export function assertTurnLimit(max: number): void {
  if (!Number.isInteger(max) || max < 1 || max > RUN_TURN_LIMIT_MAX)
    throw new OrreryError("RUN_STATE", `a run's turn limit must be a whole number from 1 to ${RUN_TURN_LIMIT_MAX}`);
}

/**
 * Write a write-once record; false when it was already there. The store refuses an existing record
 * and a failed write alike, so which one it was is read back.
 */
async function putOnce(store: ExecutionStore, key: string, value: unknown): Promise<boolean> {
  try {
    await store.putGeneration(key, value);
    return true;
  } catch (error) {
    if ((await store.getGeneration(key)) === undefined) throw error;
    return false;
  }
}

export async function turnLimitStopped(store: ExecutionStore, limit: RecordedTurnLimit): Promise<boolean> {
  return (await store.getGeneration(stopKey(limit))) !== undefined;
}

export async function turnLimitState(store: ExecutionStore, limit: RecordedTurnLimit): Promise<TurnLimitState> {
  let allowed = limit.max;
  while ((await store.getGeneration(moreKey(limit, allowed))) !== undefined) allowed += limit.max;
  // Turns are numbered without gaps, so the last one taken is found by halving.
  let used = 0;
  let above = allowed + 1;
  while (above - used > 1) {
    const middle = Math.floor((used + above) / 2);
    if ((await store.getGeneration(turnKey(limit, middle))) === undefined) above = middle;
    else used = middle;
  }
  return { max: limit.max, allowed, used, stopped: await turnLimitStopped(store, limit) };
}

/** Take the next turn, or answer false when none is left or the tree was stopped. */
async function takeTurn(
  store: ExecutionStore,
  limit: RecordedTurnLimit,
  by: { runId: string; stepRunId: string },
): Promise<boolean> {
  for (;;) {
    const { used, allowed, stopped } = await turnLimitState(store, limit);
    if (stopped || used >= allowed) return false;
    if (await putOnce(store, turnKey(limit, used + 1), by)) return true;
  }
}

/** What a person reads when the limit is reached. */
export function turnLimitQuestion(state: TurnLimitState, midStep: boolean): string {
  return (
    `This run has used all ${state.allowed} of the agent turns it may take. ` +
    `Let it go on for up to ${state.max} more, or stop it here?` +
    (midStep ? " The step that needs the next turn starts over if it goes on." : "")
  );
}

/** One step attempt's view of its run's limit. */
export class StepTurns implements StepTurnLimit {
  /** Turns taken whose prompt has not been handed to a session yet. */
  private ready = 0;

  constructor(
    private readonly options: {
      store: ExecutionStore;
      limit: RecordedTurnLimit;
      ctx: Pick<StepContext, "run" | "step" | "nodeId" | "clock"> & { humanInput: HumanInputPort };
      /** Ends every run of the tree this process drives; the stop is already recorded. */
      stop(reason: string): Promise<void>;
    },
  ) {}

  async hasRoom(): Promise<boolean> {
    const { used, allowed, stopped } = await turnLimitState(this.options.store, this.options.limit);
    return !stopped && used < allowed;
  }

  async hold(): Promise<void> {
    await this.applyRecordedAnswers();
    await this.waitForRoom(false);
  }

  async take(): Promise<void> {
    const { store, limit, ctx } = this.options;
    const by = { runId: ctx.run.id, stepRunId: ctx.step.id };
    while (!(await takeTurn(store, limit, by))) await this.waitForRoom(true);
    this.ready++;
  }

  /**
   * A prompt is being handed to a session: it uses the turn taken for it, or takes one now. The
   * recorded stop is read last, so one recorded since the turn was taken still keeps it from going.
   */
  async sending(): Promise<void> {
    if (this.ready === 0) await this.take();
    this.ready--;
    const { store, limit } = this.options;
    if (await turnLimitStopped(store, limit)) await this.stop((await turnLimitState(store, limit)).allowed);
  }

  private async waitForRoom(midStep: boolean): Promise<void> {
    const { store, limit, ctx } = this.options;
    for (;;) {
      const state = await turnLimitState(store, limit);
      if (state.stopped) return this.stop(state.allowed);
      if (state.used < state.allowed) return;
      const options: GateOptionInput[] = [
        { id: TURN_LIMIT_CONTINUE, label: `Go on for up to ${state.max} more turns` },
        { id: TURN_LIMIT_STOP, label: "Stop the run", destructive: true },
      ];
      const answer = await askHumanInput({
        port: ctx.humanInput,
        emit: (e) => ctx.run.emit(e),
        clock: ctx.clock,
        runId: ctx.run.id,
        stepRunId: ctx.step.id,
        kind: "decision",
        question: turnLimitQuestion(state, midStep),
        options,
        needsPerson: true,
        context: { turnLimit: { used: state.used, allowed: state.allowed, more: state.max } },
      });
      await this.apply(answer, state.allowed);
    }
  }

  private async apply(answer: string | undefined, allowed: number): Promise<void> {
    const { store, limit, ctx } = this.options;
    if (answer !== TURN_LIMIT_CONTINUE) return this.stop(allowed);
    await putOnce(store, moreKey(limit, allowed), { runId: ctx.run.id, stepRunId: ctx.step.id });
  }

  /**
   * The answers earlier attempts of this visit recorded: a run that parked on the question reads
   * its answer here when it resumes. Applying one again changes nothing, so every attempt is read
   * and an interruption between the answer and its effect loses neither.
   */
  private async applyRecordedAnswers(): Promise<void> {
    const { ctx } = this.options;
    const { stepOrder, steps, humanInputs } = ctx.run.state;
    const attempts = new Set<string>();
    let attempt = ctx.step.attempt - 1;
    for (let i = stepOrder.indexOf(ctx.step.id) - 1; i >= 0 && attempt >= 1; i--, attempt--) {
      const previous = steps[stepOrder[i]!];
      if (previous?.nodeId !== ctx.nodeId || previous.attempt !== attempt) break;
      attempts.add(previous.id);
    }
    for (const input of Object.values(humanInputs)) {
      const asked = input.context.turnLimit as { allowed?: unknown } | undefined;
      if (!attempts.has(input.stepRunId) || input.answer === undefined || typeof asked?.allowed !== "number") continue;
      await this.apply(input.answer, asked.allowed);
    }
  }

  private async stop(allowed: number): Promise<never> {
    const { store, limit, ctx } = this.options;
    const reason = `stopped at its limit of ${allowed} agent turns`;
    await putOnce(store, stopKey(limit), { runId: ctx.run.id, stepRunId: ctx.step.id });
    await this.options.stop(reason);
    // Nothing was sent: what the prompt carried (peer messages, guidance) is given back untouched.
    throw new OrreryError("CANCELLED", reason, { promptSent: false });
  }
}

/** `session` for a limited run: a prompt no turn was taken for takes one before it is sent. */
export function countedSession(session: AgentSession, turns: Pick<StepTurns, "sending">): AgentSession {
  const view: AgentSession = Object.create(session) as AgentSession;
  view.prompt = async (input, options) => {
    await turns.sending();
    return session.prompt(input, options);
  };
  return view;
}
